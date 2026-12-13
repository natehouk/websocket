//! Coinbase Advanced Trade market data (level2, market_trades, ticker, heartbeats).

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};

pub struct Coinbase {
    syms: SymbolMap,
}

impl Coinbase {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| i.dashed()) }
    }
}

#[async_trait]
impl WsProtocol for Coinbase {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Coinbase
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://advanced-trade-ws.coinbase.com".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let ids = self.syms.natives();
        ["level2", "market_trades", "ticker", "heartbeats"]
            .iter()
            .map(|c| json!({"type":"subscribe","product_ids":ids,"channel":c}).to_string())
            .collect()
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        let ch = v["channel"].as_str().unwrap_or_default();
        let ts = ts_ms(v.get("timestamp"));
        let ex = ExchangeId::Coinbase;
        for e in v["events"].as_array().into_iter().flatten() {
            match ch {
                "l2_data" => {
                    let Some(inst) = e["product_id"].as_str().and_then(|p| self.syms.get(p)).cloned() else { continue };
                    let kind = if e["type"] == "snapshot" { BookUpdateKind::Snapshot } else { BookUpdateKind::Delta };
                    let (mut bids, mut asks) = (vec![], vec![]);
                    for u in e["updates"].as_array().into_iter().flatten() {
                        let l = Level::new(dec(&u["price_level"])?, dec(&u["new_quantity"])?);
                        if u["side"] == "bid" {
                            bids.push(l)
                        } else {
                            asks.push(l)
                        }
                    }
                    out.push(book_ev(ex, &inst, kind, bids, asks, v["sequence_num"].as_u64(), ts));
                }
                "market_trades" => {
                    for t in e["trades"].as_array().into_iter().flatten() {
                        let Some(inst) = t["product_id"].as_str().and_then(|p| self.syms.get(p)).cloned() else { continue };
                        out.push(trade_ev(Trade {
                            exchange: ex,
                            instrument: inst,
                            price: dec(&t["price"])?,
                            qty: dec(&t["size"])?,
                            // Coinbase reports the maker side; we store the aggressor.
                            side: t["side"].as_str().and_then(side_from).map(|s| s.opposite()),
                            ts_ms: ts_ms(t.get("time")),
                            id: t.get("trade_id").map(str_of),
                        }));
                    }
                }
                "ticker" | "ticker_batch" => {
                    for t in e["tickers"].as_array().into_iter().flatten() {
                        let Some(inst) = t["product_id"].as_str().and_then(|p| self.syms.get(p)).cloned() else { continue };
                        out.push(ticker_ev(
                            ex,
                            &inst,
                            Ticker {
                                bid: dec_opt(t.get("best_bid")),
                                ask: dec_opt(t.get("best_ask")),
                                last: dec_opt(t.get("price")),
                                volume_24h: dec_opt(t.get("volume_24_h")),
                                change_24h_pct: dec_opt(t.get("price_percent_chg_24_h")),
                                high_24h: dec_opt(t.get("high_24_h")),
                                low_24h: dec_opt(t.get("low_24_h")),
                                ts_ms: ts,
                            },
                        ));
                    }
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
        let mut p = Coinbase::new(&[Instrument::spot("BTC", "USD")]);
        assert_eq!(p.subscriptions().len(), 4);
        let ev = feed(
            &mut p,
            &[
                r#"{"channel":"l2_data","client_id":"","timestamp":"2023-02-09T20:32:50.714964855Z","sequence_num":0,"events":[{"type":"snapshot","product_id":"BTC-USD","updates":[{"side":"bid","event_time":"1970-01-01T00:00:00Z","price_level":"21921.73","new_quantity":"0.06317902"},{"side":"offer","event_time":"1970-01-01T00:00:00Z","price_level":"21921.74","new_quantity":"1.2"}]}]}"#,
                r#"{"channel":"market_trades","timestamp":"2023-02-09T20:19:35.39625135Z","sequence_num":1,"events":[{"type":"snapshot","trades":[{"trade_id":"000000000","product_id":"BTC-USD","price":"1260.01","size":"0.3","side":"BUY","time":"2019-08-14T20:42:27.265Z"}]}]}"#,
                r#"{"channel":"ticker","timestamp":"2023-02-09T20:30:37.167359596Z","sequence_num":2,"events":[{"type":"update","tickers":[{"type":"ticker","product_id":"BTC-USD","price":"21932.98","volume_24_h":"16038.28770938","low_24_h":"21835.29","high_24_h":"23011.18","price_percent_chg_24_h":"-4.26","best_bid":"21932.97","best_ask":"21932.99"}]}]}"#,
            ],
        );
        let b = books(&ev)[0];
        assert_eq!(b.kind, BookUpdateKind::Snapshot);
        assert_eq!(b.asks[0].price, dec!(21921.74));
        assert_eq!(trades(&ev)[0].qty, dec!(0.3));
        assert_eq!(trades(&ev)[0].side, Some(tw_core::Side::Sell)); // maker BUY -> aggressor sold
        assert_eq!(tickers(&ev)[0].ask, Some(dec!(21932.99)));
    }
}
