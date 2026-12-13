//! KuCoin spot. A REST call (`bullet-public`) issues the token and endpoint.

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;

pub struct Kucoin {
    syms: SymbolMap,
    ping_ms: u64,
    next_id: u64,
}

impl Kucoin {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| i.dashed()), ping_ms: 18_000, next_id: 1 }
    }
}

#[async_trait]
impl WsProtocol for Kucoin {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Kucoin
    }
    async fn url(&mut self) -> Result<String> {
        let v: Value = crate::exec::http().post("https://api.kucoin.com/api/v1/bullet-public").send().await?.json().await?;
        let token = v["data"]["token"].as_str().context("kucoin token")?;
        let srv = &v["data"]["instanceServers"][0];
        let endpoint = srv["endpoint"].as_str().context("kucoin endpoint")?;
        self.ping_ms = srv["pingInterval"].as_u64().unwrap_or(18_000);
        Ok(format!("{endpoint}?token={token}&connectId={}", uuid::Uuid::new_v4().simple()))
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let natives = self.syms.natives();
        let joined = natives.join(",");
        // level2Depth50 and match accept a symbol list; snapshot takes one symbol per topic.
        let mut topics = vec![format!("/spotMarket/level2Depth50:{joined}"), format!("/market/match:{joined}")];
        topics.extend(natives.iter().map(|s| format!("/market/snapshot:{s}")));
        topics
            .into_iter()
            .map(|t| {
                self.next_id += 1;
                json!({"id":self.next_id.to_string(),"type":"subscribe","topic":t,"privateChannel":false,"response":true}).to_string()
            })
            .collect()
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_millis(self.ping_ms), json!({"id":"hb","type":"ping"}).to_string()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        if v["type"] != "message" {
            return Ok(vec![]);
        }
        let topic = v["topic"].as_str().unwrap_or_default();
        let sym = topic.rsplit(':').next().unwrap_or_default();
        let Some(inst) = self.syms.get(sym).cloned() else { return Ok(vec![]) };
        let d = &v["data"];
        let ex = ExchangeId::Kucoin;
        if topic.starts_with("/spotMarket/level2Depth") {
            out.push(book_ev(
                ex,
                &inst,
                BookUpdateKind::Snapshot,
                levels(d.get("bids"))?,
                levels(d.get("asks"))?,
                None,
                ts_ms(d.get("timestamp")),
            ));
        } else if topic.starts_with("/market/match") {
            out.push(trade_ev(Trade {
                exchange: ex,
                instrument: inst,
                price: dec(&d["price"])?,
                qty: dec(&d["size"])?,
                side: d["side"].as_str().and_then(side_from),
                ts_ms: ts_ms(d.get("time")),
                id: d.get("tradeId").map(str_of),
            }));
        } else if topic.starts_with("/market/snapshot") {
            let s = &d["data"];
            out.push(ticker_ev(
                ex,
                &inst,
                Ticker {
                    bid: dec_opt(s.get("buy")),
                    ask: dec_opt(s.get("sell")),
                    last: dec_opt(s.get("lastTradedPrice")),
                    volume_24h: dec_opt(s.get("vol")),
                    change_24h_pct: dec_opt(s.get("changeRate")).map(|r| r * rust_decimal::Decimal::ONE_HUNDRED),
                    high_24h: dec_opt(s.get("high")),
                    low_24h: dec_opt(s.get("low")),
                    ts_ms: ts_ms(s.get("datetime")),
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
        let mut p = Kucoin::new(&[Instrument::spot("BTC", "USDT")]);
        assert!(p.subscriptions()[0].contains("/spotMarket/level2Depth50:BTC-USDT"));
        let ev = feed(
            &mut p,
            &[
                r#"{"type":"message","topic":"/spotMarket/level2Depth50:BTC-USDT","subject":"level2","data":{"asks":[["9989","8"]],"bids":[["9984","10"]],"timestamp":1586948108193}}"#,
                r#"{"type":"message","topic":"/market/match:BTC-USDT","subject":"trade.l3match","data":{"price":"9988","sequence":"1","side":"buy","size":"0.1","symbol":"BTC-USDT","time":"1729843222921000000","tradeId":"11"}}"#,
                r#"{"type":"message","topic":"/market/snapshot:BTC-USDT","subject":"trade.snapshot","data":{"sequence":"1","data":{"buy":9984,"sell":9989,"lastTradedPrice":9988,"vol":100,"changeRate":0.0123,"high":10000,"low":9000,"datetime":1586948108193}}}"#,
            ],
        );
        assert_eq!(books(&ev)[0].asks[0].price, dec!(9989));
        assert_eq!(trades(&ev)[0].ts_ms, 1729843222921);
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(1.23)));
    }
}
