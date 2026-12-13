//! Gate v4 spot (order_book 20 levels @100ms, trades, tickers).

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;

pub struct Gateio {
    syms: SymbolMap,
}

impl Gateio {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| i.underscored()) }
    }
}

fn now_s() -> i64 {
    tw_core::now_ms() / 1000
}

#[async_trait]
impl WsProtocol for Gateio {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Gateio
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://api.gateio.ws/ws/v4/".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let syms = self.syms.natives();
        let mut subs: Vec<String> = syms
            .iter()
            .map(|s| json!({"time":now_s(),"channel":"spot.order_book","event":"subscribe","payload":[s,"20","100ms"]}).to_string())
            .collect();
        subs.push(json!({"time":now_s(),"channel":"spot.trades","event":"subscribe","payload":syms}).to_string());
        subs.push(json!({"time":now_s(),"channel":"spot.tickers","event":"subscribe","payload":syms}).to_string());
        subs
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(15), json!({"time":now_s(),"channel":"spot.ping"}).to_string()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        if v["event"] != "update" && v["event"] != "all" {
            return Ok(vec![]);
        }
        let r = &v["result"];
        let ex = ExchangeId::Gateio;
        match v["channel"].as_str().unwrap_or_default() {
            "spot.order_book" => {
                let Some(inst) = r["s"].as_str().and_then(|s| self.syms.get(s)).cloned() else { return Ok(vec![]) };
                out.push(book_ev(
                    ex,
                    &inst,
                    BookUpdateKind::Snapshot,
                    levels(r.get("bids"))?,
                    levels(r.get("asks"))?,
                    r["lastUpdateId"].as_u64(),
                    ts_ms(r.get("t")),
                ));
            }
            "spot.trades" => {
                let Some(inst) = r["currency_pair"].as_str().and_then(|s| self.syms.get(s)).cloned() else { return Ok(vec![]) };
                out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst,
                    price: dec(&r["price"])?,
                    qty: dec(&r["amount"])?,
                    side: r["side"].as_str().and_then(side_from),
                    ts_ms: ts_ms(r.get("create_time_ms")),
                    id: r.get("id").map(str_of),
                }));
            }
            "spot.tickers" => {
                let Some(inst) = r["currency_pair"].as_str().and_then(|s| self.syms.get(s)).cloned() else { return Ok(vec![]) };
                out.push(ticker_ev(
                    ex,
                    &inst,
                    Ticker {
                        bid: dec_opt(r.get("highest_bid")),
                        ask: dec_opt(r.get("lowest_ask")),
                        last: dec_opt(r.get("last")),
                        volume_24h: dec_opt(r.get("base_volume")),
                        change_24h_pct: dec_opt(r.get("change_percentage")),
                        high_24h: dec_opt(r.get("high_24h")),
                        low_24h: dec_opt(r.get("low_24h")),
                        ts_ms: ts_ms(v.get("time_ms")),
                    },
                ));
            }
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
        let mut p = Gateio::new(&[Instrument::spot("BTC", "USDT")]);
        assert_eq!(p.subscriptions().len(), 3);
        let ev = feed(
            &mut p,
            &[
                r#"{"time":1606295412,"time_ms":1606295412213,"channel":"spot.order_book","event":"update","result":{"t":1606295412123,"lastUpdateId":48791820,"s":"BTC_USDT","bids":[["19079.55","0.0195"]],"asks":[["19080.24","0.1638"]]}}"#,
                r#"{"time":1606292218,"time_ms":1606292218231,"channel":"spot.trades","event":"update","result":{"id":309143071,"create_time":1606292218,"create_time_ms":"1606292218213.4578","side":"sell","currency_pair":"BTC_USDT","amount":"16.4700000000","price":"0.4705000000"}}"#,
                r#"{"time":1669107766,"time_ms":1669107766406,"channel":"spot.tickers","event":"update","result":{"currency_pair":"BTC_USDT","last":"19106.55","lowest_ask":"19108.71","highest_bid":"19106.55","change_percentage":"3.66","base_volume":"47236.4","quote_volume":"201040933.6","high_24h":"19200","low_24h":"18400"}}"#,
            ],
        );
        assert_eq!(books(&ev)[0].seq, Some(48791820));
        assert_eq!(trades(&ev)[0].ts_ms, 1606292218213);
        assert_eq!(tickers(&ev)[0].bid, Some(dec!(19106.55)));
    }
}
