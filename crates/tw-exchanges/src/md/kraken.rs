//! Kraken WebSocket v2 (book, trade, ticker).

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;

pub struct Kraken {
    syms: SymbolMap,
}

impl Kraken {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| format!("{}/{}", i.base, i.quote)) }
    }
}

#[async_trait]
impl WsProtocol for Kraken {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Kraken
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://ws.kraken.com/v2".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let s = self.syms.natives();
        vec![
            json!({"method":"subscribe","params":{"channel":"book","symbol":s,"depth":25}}).to_string(),
            json!({"method":"subscribe","params":{"channel":"trade","symbol":s}}).to_string(),
            json!({"method":"subscribe","params":{"channel":"ticker","symbol":s}}).to_string(),
        ]
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(20), r#"{"method":"ping"}"#.into()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        let ex = ExchangeId::Kraken;
        let ch = v["channel"].as_str().unwrap_or_default();
        for d in v["data"].as_array().into_iter().flatten() {
            let Some(inst) = d["symbol"].as_str().and_then(|s| self.syms.get(s)).cloned() else { continue };
            match ch {
                "book" => {
                    let kind = if v["type"] == "snapshot" { BookUpdateKind::Snapshot } else { BookUpdateKind::Delta };
                    out.push(book_ev(
                        ex,
                        &inst,
                        kind,
                        levels_obj(d.get("bids"), "price", "qty")?,
                        levels_obj(d.get("asks"), "price", "qty")?,
                        None,
                        ts_ms(d.get("timestamp")),
                    ));
                }
                "trade" => out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst,
                    price: dec(&d["price"])?,
                    qty: dec(&d["qty"])?,
                    side: d["side"].as_str().and_then(side_from),
                    ts_ms: ts_ms(d.get("timestamp")),
                    id: d.get("trade_id").map(str_of),
                })),
                "ticker" => out.push(ticker_ev(
                    ex,
                    &inst,
                    Ticker {
                        bid: dec_opt(d.get("bid")),
                        ask: dec_opt(d.get("ask")),
                        last: dec_opt(d.get("last")),
                        volume_24h: dec_opt(d.get("volume")),
                        change_24h_pct: dec_opt(d.get("change_pct")),
                        high_24h: dec_opt(d.get("high")),
                        low_24h: dec_opt(d.get("low")),
                        ts_ms: tw_core::now_ms(),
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
        let mut p = Kraken::new(&[Instrument::spot("BTC", "USD")]);
        let ev = feed(
            &mut p,
            &[
                r#"{"channel":"book","type":"snapshot","data":[{"symbol":"BTC/USD","bids":[{"price":45283.5,"qty":0.10000000}],"asks":[{"price":45285.2,"qty":0.00100000}],"checksum":2439117997}]}"#,
                r#"{"channel":"book","type":"update","data":[{"symbol":"BTC/USD","bids":[{"price":45283.5,"qty":0.0}],"asks":[],"checksum":1,"timestamp":"2023-10-06T17:35:55.440295Z"}]}"#,
                r#"{"channel":"trade","type":"update","data":[{"symbol":"BTC/USD","side":"sell","price":45284.0,"qty":0.01,"ord_type":"market","trade_id":4665906,"timestamp":"2023-09-25T07:49:37.708706Z"}]}"#,
                r#"{"channel":"ticker","type":"snapshot","data":[{"symbol":"BTC/USD","bid":45283.5,"bid_qty":1.0,"ask":45285.2,"ask_qty":1.0,"last":45284.0,"volume":100.0,"vwap":1.0,"low":44000.0,"high":46000.0,"change":10.0,"change_pct":0.02}]}"#,
                r#"{"channel":"heartbeat"}"#,
            ],
        );
        let b = books(&ev);
        assert_eq!(b[0].bids[0].price, dec!(45283.5));
        assert_eq!(b[1].kind, BookUpdateKind::Delta);
        assert!(b[1].bids[0].qty.is_zero());
        assert_eq!(trades(&ev)[0].side, Some(tw_core::Side::Sell));
        assert_eq!(tickers(&ev)[0].last, Some(dec!(45284)));
    }
}
