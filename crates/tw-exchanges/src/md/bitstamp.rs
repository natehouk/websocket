//! Bitstamp v2 (order_book top-100 snapshots and live_trades).

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use tw_core::Side;

pub struct Bitstamp {
    syms: SymbolMap,
}

impl Bitstamp {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| i.lower_concat()) }
    }
}

#[async_trait]
impl WsProtocol for Bitstamp {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Bitstamp
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://ws.bitstamp.net".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        self.syms
            .natives()
            .iter()
            .flat_map(|s| {
                [format!("order_book_{s}"), format!("live_trades_{s}")]
                    .map(|c| json!({"event":"bts:subscribe","data":{"channel":c}}).to_string())
            })
            .collect()
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        let ev = v["event"].as_str().unwrap_or_default();
        if ev == "bts:request_reconnect" {
            return Err(crate::ws::ReconnectRequested("bitstamp bts:request_reconnect".into()).into());
        }
        let ch = v["channel"].as_str().unwrap_or_default();
        let d = &v["data"];
        let ex = ExchangeId::Bitstamp;
        if let Some(sym) = ch.strip_prefix("order_book_") {
            let Some(inst) = self.syms.get(sym).cloned() else { return Ok(vec![]) };
            if ev == "data" {
                out.push(book_ev(
                    ex,
                    &inst,
                    BookUpdateKind::Snapshot,
                    levels(d.get("bids"))?,
                    levels(d.get("asks"))?,
                    None,
                    ts_ms(d.get("microtimestamp")),
                ));
            }
        } else if let Some(sym) = ch.strip_prefix("live_trades_") {
            let Some(inst) = self.syms.get(sym).cloned() else { return Ok(vec![]) };
            if ev == "trade" {
                out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst,
                    price: dec(d.get("price_str").unwrap_or(&d["price"]))?,
                    qty: dec(d.get("amount_str").unwrap_or(&d["amount"]))?,
                    side: Some(if d["type"].as_u64() == Some(1) { Side::Sell } else { Side::Buy }),
                    ts_ms: ts_ms(d.get("microtimestamp")),
                    id: d.get("id").map(str_of),
                }));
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
        let mut p = Bitstamp::new(&[Instrument::spot("BTC", "USD")]);
        assert_eq!(p.subscriptions().len(), 2);
        let ev = feed(
            &mut p,
            &[
                r#"{"data":{"timestamp":"1644371000","microtimestamp":"1644371000123456","bids":[["42969.98","0.14540874"]],"asks":[["42985.93","0.11634953"]]},"channel":"order_book_btcusd","event":"data"}"#,
                r#"{"data":{"id":220000000,"timestamp":"1644371000","amount":0.01,"amount_str":"0.01000000","price":42970,"price_str":"42970","type":1,"microtimestamp":"1644371000123456","buy_order_id":1,"sell_order_id":2},"channel":"live_trades_btcusd","event":"trade"}"#,
            ],
        );
        assert_eq!(books(&ev)[0].bids[0].price, dec!(42969.98));
        assert_eq!(books(&ev)[0].ts_ms, 1644371000123);
        assert_eq!(trades(&ev)[0].side, Some(Side::Sell));
    }
}
