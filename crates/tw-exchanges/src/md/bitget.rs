//! Bitget v2 public (books15, trade, ticker) for spot and USDT futures.

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;
use tw_core::InstrumentKind;

pub struct Bitget {
    syms: SymbolMap,
}

fn inst_type(i: &Instrument) -> &'static str {
    match i.kind {
        InstrumentKind::Spot => "SPOT",
        InstrumentKind::Perp => "USDT-FUTURES",
    }
}

impl Bitget {
    pub fn new(instruments: &[Instrument]) -> Self {
        // Spot and futures share symbol names; key the map by "TYPE:SYMBOL".
        Self { syms: SymbolMap::new(instruments, |i| format!("{}:{}", inst_type(i), i.concat())) }
    }
}

#[async_trait]
impl WsProtocol for Bitget {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Bitget
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://ws.bitget.com/v2/ws/public".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let args: Vec<Value> = self
            .syms
            .instruments
            .iter()
            .flat_map(|i| ["books15", "trade", "ticker"].map(|c| json!({"instType":inst_type(i),"channel":c,"instId":i.concat()})))
            .collect();
        args.chunks(30).map(|c| json!({"op":"subscribe","args":c}).to_string()).collect()
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(25), "ping".into()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        if text == "pong" {
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(text)?;
        let arg = &v["arg"];
        let key = format!("{}:{}", arg["instType"].as_str().unwrap_or_default(), arg["instId"].as_str().unwrap_or_default());
        let Some(inst) = self.syms.get(&key).cloned() else { return Ok(vec![]) };
        let ex = ExchangeId::Bitget;
        for d in v["data"].as_array().into_iter().flatten() {
            match arg["channel"].as_str().unwrap_or_default() {
                c if c.starts_with("books") => {
                    let kind = if v["action"] == "update" { BookUpdateKind::Delta } else { BookUpdateKind::Snapshot };
                    out.push(book_ev(
                        ex,
                        &inst,
                        kind,
                        levels(d.get("bids"))?,
                        levels(d.get("asks"))?,
                        d["seq"].as_u64(),
                        ts_ms(d.get("ts")),
                    ));
                }
                "trade" => out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst.clone(),
                    price: dec(&d["price"])?,
                    qty: dec(&d["size"])?,
                    side: d["side"].as_str().and_then(side_from),
                    ts_ms: ts_ms(d.get("ts")),
                    id: d.get("tradeId").map(str_of),
                })),
                "ticker" => out.push(ticker_ev(
                    ex,
                    &inst,
                    Ticker {
                        bid: dec_opt(d.get("bidPr")),
                        ask: dec_opt(d.get("askPr")),
                        last: dec_opt(d.get("lastPr")),
                        volume_24h: dec_opt(d.get("baseVolume")),
                        change_24h_pct: dec_opt(d.get("change24h")).map(|r| r * rust_decimal::Decimal::ONE_HUNDRED),
                        high_24h: dec_opt(d.get("high24h")),
                        low_24h: dec_opt(d.get("low24h")),
                        ts_ms: ts_ms(d.get("ts")),
                    },
                )),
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
        let mut p = Bitget::new(&[Instrument::spot("BTC", "USDT"), Instrument::perp("BTC", "USDT")]);
        let ev = feed(
            &mut p,
            &[
                r#"{"action":"snapshot","arg":{"instType":"USDT-FUTURES","channel":"books15","instId":"BTCUSDT"},"data":[{"asks":[["27000.5","8.760"]],"bids":[["27000.0","2.710"]],"checksum":0,"seq":123,"ts":"1695716059516"}],"ts":1695716059516}"#,
                r#"{"action":"update","arg":{"instType":"SPOT","channel":"trade","instId":"BTCUSDT"},"data":[{"ts":"1695709835822","price":"26293.4","size":"0.0013","side":"buy","tradeId":"1"}],"ts":1695709835822}"#,
                r#"{"action":"snapshot","arg":{"instType":"SPOT","channel":"ticker","instId":"BTCUSDT"},"data":[{"instId":"BTCUSDT","lastPr":"27000.5","open24h":"27000","high24h":"30668.5","low24h":"26999.0","change24h":"0.00002","bidPr":"27000","askPr":"27000.5","bidSz":"2","askSz":"3","baseVolume":"1","quoteVolume":"1","ts":"1695702438018"}],"ts":1695702438029}"#,
            ],
        );
        assert_eq!(books(&ev)[0].bids[0].price, dec!(27000));
        match &ev[0] {
            MarketEvent::Book { instrument, .. } => assert_eq!(instrument.kind, InstrumentKind::Perp),
            _ => panic!(),
        }
        assert_eq!(trades(&ev)[0].instrument.kind, InstrumentKind::Spot);
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(0.002)));
    }
}
