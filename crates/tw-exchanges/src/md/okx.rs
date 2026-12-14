//! OKX v5 public (books, trades, tickers) for spot and USDT swaps.

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;
use tw_core::InstrumentKind;

pub struct Okx {
    syms: SymbolMap,
    /// instId → contract value in base units (swaps only).
    ct_val: std::collections::HashMap<String, rust_decimal::Decimal>,
}

pub fn okx_inst_id(i: &Instrument) -> String {
    match i.kind {
        InstrumentKind::Spot => i.dashed(),
        InstrumentKind::Perp => format!("{}-SWAP", i.dashed()),
    }
}

impl Okx {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, okx_inst_id), ct_val: Default::default() }
    }
}

#[async_trait]
impl WsProtocol for Okx {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Okx
    }
    async fn url(&mut self) -> Result<String> {
        let swaps: Vec<String> = self.syms.instruments.iter().filter(|i| i.kind == InstrumentKind::Perp).map(okx_inst_id).collect();
        if !swaps.is_empty() && self.ct_val.is_empty() {
            let v: Value =
                crate::exec::http().get("https://www.okx.com/api/v5/public/instruments?instType=SWAP").send().await?.json().await?;
            for i in v["data"].as_array().into_iter().flatten() {
                if let (Some(id), Ok(cv)) = (i["instId"].as_str(), dec(&i["ctVal"])) {
                    if swaps.iter().any(|s| s == id) {
                        self.ct_val.insert(id.to_string(), cv);
                    }
                }
            }
            if let Some(missing) = swaps.iter().find(|s| !self.ct_val.contains_key(*s)) {
                anyhow::bail!("okx: no contract value for {missing}");
            }
        }
        Ok("wss://ws.okx.com:8443/ws/v5/public".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let args: Vec<Value> =
            self.syms.natives().iter().flat_map(|s| ["books", "trades", "tickers"].map(|c| json!({"channel":c,"instId":s}))).collect();
        vec![json!({"op":"subscribe","args":args}).to_string()]
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(20), "ping".into()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        if text == "pong" {
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(text)?;
        let Some(inst) = v["arg"]["instId"].as_str().and_then(|s| self.syms.get(s)).cloned() else { return Ok(vec![]) };
        let ch = v["arg"]["channel"].as_str().unwrap_or_default();
        let ex = ExchangeId::Okx;
        let mult = v["arg"]["instId"].as_str().and_then(|id| self.ct_val.get(id)).copied().unwrap_or(rust_decimal::Decimal::ONE);
        let scale = |lv: Vec<Level>| lv.into_iter().map(|l| Level::new(l.price, l.qty * mult)).collect::<Vec<_>>();
        for d in v["data"].as_array().into_iter().flatten() {
            match ch {
                "books" | "books5" | "bbo-tbt" => {
                    let kind = if v["action"] == "update" { BookUpdateKind::Delta } else { BookUpdateKind::Snapshot };
                    out.push(book_ev(
                        ex,
                        &inst,
                        kind,
                        scale(levels(d.get("bids"))?),
                        scale(levels(d.get("asks"))?),
                        d["seqId"].as_u64(),
                        ts_ms(d.get("ts")),
                    ));
                }
                "trades" => out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst.clone(),
                    price: dec(&d["px"])?,
                    qty: dec(&d["sz"])? * mult,
                    side: d["side"].as_str().and_then(side_from),
                    ts_ms: ts_ms(d.get("ts")),
                    id: d.get("tradeId").map(str_of),
                })),
                "tickers" => {
                    let last = dec_opt(d.get("last"));
                    let open = dec_opt(d.get("open24h"));
                    let pct = match (last, open) {
                        (Some(l), Some(o)) if !o.is_zero() => Some((l - o) / o * rust_decimal::Decimal::ONE_HUNDRED),
                        _ => None,
                    };
                    out.push(ticker_ev(
                        ex,
                        &inst,
                        Ticker {
                            bid: dec_opt(d.get("bidPx")),
                            ask: dec_opt(d.get("askPx")),
                            last,
                            volume_24h: dec_opt(d.get("vol24h")),
                            change_24h_pct: pct,
                            high_24h: dec_opt(d.get("high24h")),
                            low_24h: dec_opt(d.get("low24h")),
                            ts_ms: ts_ms(d.get("ts")),
                        },
                    ));
                }
                _ => {}
            }
        }
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::md::testutil::*;
    use rust_decimal_macros::dec;

    #[test]
    fn parse() {
        let mut p = Okx::new(&[Instrument::spot("BTC", "USDT"), Instrument::perp("BTC", "USDT")]);
        p.ct_val.insert("BTC-USDT-SWAP".into(), dec!(0.01));
        let ev = feed(
            &mut p,
            &[
                r#"{"arg":{"channel":"books","instId":"BTC-USDT-SWAP"},"action":"snapshot","data":[{"asks":[["8476.98","415","0","13"]],"bids":[["8476.97","256","0","12"]],"ts":"1597026383085","checksum":-855196043,"prevSeqId":-1,"seqId":123456}]}"#,
                r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[{"instId":"BTC-USDT","tradeId":"130639474","px":"42219.9","sz":"0.12060306","side":"buy","ts":"1630048897897","count":"3"}]}"#,
                r#"{"arg":{"channel":"tickers","instId":"BTC-USDT"},"data":[{"instType":"SPOT","instId":"BTC-USDT","last":"110","askPx":"111","bidPx":"109","open24h":"100","high24h":"120","low24h":"90","vol24h":"5","ts":"1597026383085"}]}"#,
            ],
        );
        assert_eq!(books(&ev)[0].seq, Some(123456));
        assert_eq!(books(&ev)[0].asks[0].qty, dec!(4.15)); // 415 contracts × 0.01 BTC
        assert_eq!(trades(&ev)[0].instrument.kind, InstrumentKind::Spot);
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(10)));
    }
}
