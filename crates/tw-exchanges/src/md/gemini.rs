//! Gemini v2 market data (l2 with embedded trades).

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashSet;

pub struct Gemini {
    syms: SymbolMap,
    snapped: HashSet<String>,
}

impl Gemini {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| i.concat()), snapped: HashSet::new() }
    }
}

#[async_trait]
impl WsProtocol for Gemini {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Gemini
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://api.gemini.com/v2/marketdata".into())
    }
    fn on_connect(&mut self) {
        self.snapped.clear();
    }
    fn subscriptions(&mut self) -> Vec<String> {
        vec![json!({"type":"subscribe","subscriptions":[{"name":"l2","symbols":self.syms.natives()}]}).to_string()]
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        let Some(sym) = v["symbol"].as_str() else { return Ok(vec![]) };
        let Some(inst) = self.syms.get(sym).cloned() else { return Ok(vec![]) };
        let ex = ExchangeId::Gemini;
        let push_trade = |t: &Value, out: &mut Vec<MarketEvent>| -> Result<()> {
            out.push(trade_ev(Trade {
                exchange: ex,
                instrument: inst.clone(),
                price: dec(&t["price"])?,
                qty: dec(&t["quantity"])?,
                side: t["side"].as_str().and_then(side_from),
                ts_ms: ts_ms(t.get("timestamp")),
                id: t.get("event_id").map(str_of),
            }));
            Ok(())
        };
        match v["type"].as_str() {
            Some("l2_updates") => {
                let kind = if self.snapped.insert(sym.to_string()) { BookUpdateKind::Snapshot } else { BookUpdateKind::Delta };
                let (mut bids, mut asks) = (vec![], vec![]);
                for c in v["changes"].as_array().into_iter().flatten() {
                    let l = Level::new(dec(&c[1])?, dec(&c[2])?);
                    if c[0] == "buy" {
                        bids.push(l)
                    } else {
                        asks.push(l)
                    }
                }
                out.push(book_ev(ex, &inst, kind, bids, asks, None, tw_core::now_ms()));
                for t in v["trades"].as_array().into_iter().flatten() {
                    push_trade(t, out)?;
                }
            }
            Some("trade") => push_trade(&v, out)?,
            _ => {}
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
        let mut p = Gemini::new(&[Instrument::spot("BTC", "USD")]);
        let ev = feed(
            &mut p,
            &[
                r#"{"type":"l2_updates","symbol":"BTCUSD","changes":[["buy","9122.04","0.00121425"],["sell","9122.07","0.98942292"]],"trades":[{"type":"trade","symbol":"BTCUSD","event_id":169841458,"timestamp":1560976400428,"price":"9122.04","quantity":"0.0073173","side":"sell"}]}"#,
                r#"{"type":"l2_updates","symbol":"BTCUSD","changes":[["sell","9122.07","0"]]}"#,
                r#"{"type":"trade","symbol":"BTCUSD","event_id":169841459,"timestamp":1560976400429,"price":"9122.07","quantity":"1","side":"buy"}"#,
            ],
        );
        let b = books(&ev);
        assert_eq!(b[0].kind, BookUpdateKind::Snapshot);
        assert_eq!(b[1].kind, BookUpdateKind::Delta);
        assert_eq!(trades(&ev).len(), 2);
        assert_eq!(trades(&ev)[1].price, dec!(9122.07));
    }
}
