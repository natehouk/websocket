//! Bybit v5 public streams (spot and linear perpetuals).

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;
use tw_core::InstrumentKind;

pub struct Bybit {
    kind: InstrumentKind,
    syms: SymbolMap,
}

impl Bybit {
    pub fn new(kind: InstrumentKind, instruments: &[Instrument]) -> Self {
        Self { kind, syms: SymbolMap::new(instruments, |i| i.concat()) }
    }
}

#[async_trait]
impl WsProtocol for Bybit {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Bybit
    }
    fn label(&self) -> String {
        format!("bybit {:?}", self.kind).to_lowercase()
    }
    async fn url(&mut self) -> Result<String> {
        Ok(match self.kind {
            InstrumentKind::Spot => "wss://stream.bybit.com/v5/public/spot",
            InstrumentKind::Perp => "wss://stream.bybit.com/v5/public/linear",
        }
        .into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let args: Vec<String> = self
            .syms
            .natives()
            .iter()
            .flat_map(|s| [format!("orderbook.50.{s}"), format!("publicTrade.{s}"), format!("tickers.{s}")])
            .collect();
        // Spot accepts at most 10 args per request.
        args.chunks(10).map(|c| json!({"op":"subscribe","args":c}).to_string()).collect()
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(20), r#"{"op":"ping"}"#.into()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        let Some(topic) = v["topic"].as_str() else { return Ok(vec![]) };
        let sym = topic.rsplit('.').next().unwrap_or_default();
        let Some(inst) = self.syms.get(sym).cloned() else { return Ok(vec![]) };
        let ex = ExchangeId::Bybit;
        let d = &v["data"];
        if topic.starts_with("orderbook.") {
            let kind = if v["type"] == "snapshot" { BookUpdateKind::Snapshot } else { BookUpdateKind::Delta };
            out.push(book_ev(ex, &inst, kind, levels(d.get("b"))?, levels(d.get("a"))?, d["u"].as_u64(), ts_ms(v.get("ts"))));
        } else if topic.starts_with("publicTrade.") {
            for t in d.as_array().into_iter().flatten() {
                out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst.clone(),
                    price: dec(&t["p"])?,
                    qty: dec(&t["v"])?,
                    side: t["S"].as_str().and_then(side_from),
                    ts_ms: ts_ms(t.get("T")),
                    id: t.get("i").map(str_of),
                }));
            }
        } else if topic.starts_with("tickers.") {
            let pct = dec_opt(d.get("price24hPcnt")).map(|p| p * rust_decimal::Decimal::ONE_HUNDRED);
            out.push(ticker_ev(
                ex,
                &inst,
                Ticker {
                    bid: dec_opt(d.get("bid1Price")),
                    ask: dec_opt(d.get("ask1Price")),
                    last: dec_opt(d.get("lastPrice")),
                    volume_24h: dec_opt(d.get("volume24h")),
                    change_24h_pct: pct,
                    high_24h: dec_opt(d.get("highPrice24h")),
                    low_24h: dec_opt(d.get("lowPrice24h")),
                    ts_ms: ts_ms(v.get("ts")),
                },
            ));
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
        let mut p = Bybit::new(InstrumentKind::Spot, &[Instrument::spot("BTC", "USDT")]);
        let ev = feed(
            &mut p,
            &[
                r#"{"topic":"orderbook.50.BTCUSDT","type":"snapshot","ts":1672304484978,"data":{"s":"BTCUSDT","b":[["16493.50","0.006"]],"a":[["16611.00","0.029"]],"u":18521288,"seq":7961638724},"cts":1672304484976}"#,
                r#"{"topic":"orderbook.50.BTCUSDT","type":"delta","ts":1672304484980,"data":{"s":"BTCUSDT","b":[["16493.50","0"]],"a":[],"u":18521289,"seq":7961638725}}"#,
                r#"{"topic":"publicTrade.BTCUSDT","type":"snapshot","ts":1672304486868,"data":[{"T":1672304486865,"s":"BTCUSDT","S":"Buy","v":"0.001","p":"16578.50","L":"PlusTick","i":"20f43950","BT":false}]}"#,
                r#"{"topic":"tickers.BTCUSDT","ts":1673853746003,"type":"snapshot","cs":2588407389,"data":{"symbol":"BTCUSDT","lastPrice":"21109.77","highPrice24h":"21426.99","lowPrice24h":"20575","prevPrice24h":"20704.93","volume24h":"6780.866843","turnover24h":"1","price24hPcnt":"0.0196","usdIndexPrice":"21120.2"}}"#,
            ],
        );
        assert_eq!(books(&ev)[1].kind, BookUpdateKind::Delta);
        assert_eq!(trades(&ev)[0].price, dec!(16578.5));
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(1.96)));
    }
}
