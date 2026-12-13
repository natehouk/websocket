//! BitMEX realtime (orderBook10, trade, instrument). BTC is XBT; sizes are contracts.

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::time::Duration;

pub struct Bitmex {
    syms: SymbolMap,
}

impl Bitmex {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| format!("{}{}", xbt(&i.base), i.quote)) }
    }
}

#[async_trait]
impl WsProtocol for Bitmex {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Bitmex
    }
    async fn url(&mut self) -> Result<String> {
        let subs: Vec<String> = self
            .syms
            .natives()
            .iter()
            .flat_map(|s| [format!("orderBook10:{s}"), format!("trade:{s}"), format!("instrument:{s}")])
            .collect();
        Ok(format!("wss://ws.bitmex.com/realtime?subscribe={}", subs.join(",")))
    }
    fn subscriptions(&mut self) -> Vec<String> {
        vec![]
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(5), "ping".into()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        if text == "pong" {
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(text)?;
        let ex = ExchangeId::Bitmex;
        let table = v["table"].as_str().unwrap_or_default();
        for d in v["data"].as_array().into_iter().flatten() {
            let Some(inst) = d["symbol"].as_str().and_then(|s| self.syms.get(s)).cloned() else { continue };
            match table {
                "orderBook10" => out.push(book_ev(
                    ex,
                    &inst,
                    BookUpdateKind::Snapshot,
                    levels(d.get("bids"))?,
                    levels(d.get("asks"))?,
                    None,
                    ts_ms(d.get("timestamp")),
                )),
                "trade" => out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst,
                    price: dec(&d["price"])?,
                    qty: dec(&d["size"])?,
                    side: d["side"].as_str().and_then(side_from),
                    ts_ms: ts_ms(d.get("timestamp")),
                    id: d.get("trdMatchID").map(str_of),
                })),
                "instrument"
                    // Partial updates: emit only when a price field is present.
                    if (d.get("lastPrice").is_some() || d.get("bidPrice").is_some() || d.get("askPrice").is_some()) => {
                        out.push(ticker_ev(
                            ex,
                            &inst,
                            Ticker {
                                bid: dec_opt(d.get("bidPrice")),
                                ask: dec_opt(d.get("askPrice")),
                                last: dec_opt(d.get("lastPrice")),
                                volume_24h: dec_opt(d.get("volume24h")),
                                change_24h_pct: dec_opt(d.get("lastChangePcnt")).map(|r| r * rust_decimal::Decimal::ONE_HUNDRED),
                                high_24h: dec_opt(d.get("highPrice")),
                                low_24h: dec_opt(d.get("lowPrice")),
                                ts_ms: ts_ms(d.get("timestamp")),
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

    #[tokio::test]
    async fn parse() {
        let mut p = Bitmex::new(&[Instrument::perp("BTC", "USD")]);
        assert!(p.url().await.unwrap().contains("orderBook10:XBTUSD"));
        let ev = feed(
            &mut p,
            &[
                r#"{"table":"orderBook10","action":"partial","data":[{"symbol":"XBTUSD","bids":[[42000.5,1000]],"asks":[[42001,500]],"timestamp":"2024-01-01T00:00:00.000Z"}]}"#,
                r#"{"table":"trade","action":"insert","data":[{"timestamp":"2024-01-01T00:00:00.100Z","symbol":"XBTUSD","side":"Buy","size":100,"price":42001,"trdMatchID":"abc"}]}"#,
                r#"{"table":"instrument","action":"update","data":[{"symbol":"XBTUSD","lastPrice":42001,"lastChangePcnt":0.0123,"timestamp":"2024-01-01T00:00:00.200Z"}]}"#,
                r#"{"table":"instrument","action":"update","data":[{"symbol":"XBTUSD","openInterest":5,"timestamp":"2024-01-01T00:00:00.300Z"}]}"#,
            ],
        );
        assert_eq!(books(&ev)[0].bids[0].qty, dec!(1000));
        assert_eq!(trades(&ev)[0].side, Some(tw_core::Side::Buy));
        assert_eq!(tickers(&ev).len(), 1);
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(1.23)));
    }
}
