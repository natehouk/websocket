//! Hyperliquid perps (l2Book, trades, activeAssetCtx). Coins are keyed by base; quote is USD(C).

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;

pub struct Hyperliquid {
    syms: SymbolMap,
}

impl Hyperliquid {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| i.base.clone()) }
    }
}

#[async_trait]
impl WsProtocol for Hyperliquid {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Hyperliquid
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://api.hyperliquid.xyz/ws".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        self.syms
            .natives()
            .iter()
            .flat_map(|c| {
                ["l2Book", "trades", "activeAssetCtx"].map(|t| json!({"method":"subscribe","subscription":{"type":t,"coin":c}}).to_string())
            })
            .collect()
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(30), r#"{"method":"ping"}"#.into()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        let d = &v["data"];
        let ex = ExchangeId::Hyperliquid;
        match v["channel"].as_str().unwrap_or_default() {
            "l2Book" => {
                let Some(inst) = d["coin"].as_str().and_then(|c| self.syms.get(c)).cloned() else { return Ok(vec![]) };
                let lv = &d["levels"];
                out.push(book_ev(
                    ex,
                    &inst,
                    BookUpdateKind::Snapshot,
                    levels_obj(lv.get(0), "px", "sz")?,
                    levels_obj(lv.get(1), "px", "sz")?,
                    None,
                    ts_ms(d.get("time")),
                ));
            }
            "trades" => {
                for t in d.as_array().into_iter().flatten() {
                    let Some(inst) = t["coin"].as_str().and_then(|c| self.syms.get(c)).cloned() else { continue };
                    out.push(trade_ev(Trade {
                        exchange: ex,
                        instrument: inst,
                        price: dec(&t["px"])?,
                        qty: dec(&t["sz"])?,
                        side: t["side"].as_str().and_then(side_from),
                        ts_ms: ts_ms(t.get("time")),
                        id: t.get("tid").map(str_of),
                    }));
                }
            }
            "activeAssetCtx" => {
                let Some(inst) = d["coin"].as_str().and_then(|c| self.syms.get(c)).cloned() else { return Ok(vec![]) };
                let c = &d["ctx"];
                let last = dec_opt(c.get("midPx")).or(dec_opt(c.get("markPx")));
                let prev = dec_opt(c.get("prevDayPx"));
                let pct = match (last, prev) {
                    (Some(l), Some(p)) if !p.is_zero() => Some((l - p) / p * rust_decimal::Decimal::ONE_HUNDRED),
                    _ => None,
                };
                out.push(ticker_ev(
                    ex,
                    &inst,
                    Ticker {
                        last,
                        volume_24h: dec_opt(c.get("dayBaseVlm")),
                        change_24h_pct: pct,
                        ts_ms: tw_core::now_ms(),
                        ..Default::default()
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
        let mut p = Hyperliquid::new(&[Instrument::perp("BTC", "USD")]);
        let ev = feed(
            &mut p,
            &[
                r#"{"channel":"l2Book","data":{"coin":"BTC","time":1700000000000,"levels":[[{"px":"36000.0","sz":"1.5","n":3}],[{"px":"36001.0","sz":"0.5","n":1}]]}}"#,
                r#"{"channel":"trades","data":[{"coin":"BTC","side":"A","px":"36000.5","sz":"0.01","hash":"0x","time":1700000000001,"tid":42}]}"#,
                r#"{"channel":"activeAssetCtx","data":{"coin":"BTC","ctx":{"dayNtlVlm":"1","prevDayPx":"35000","markPx":"36000","midPx":"36000.5","funding":"0.0001","openInterest":"1","oraclePx":"36000","dayBaseVlm":"123"}}}"#,
            ],
        );
        assert_eq!(books(&ev)[0].asks[0].price, dec!(36001));
        assert_eq!(trades(&ev)[0].side, Some(tw_core::Side::Sell));
        assert_eq!(tickers(&ev)[0].volume_24h, Some(dec!(123)));
    }
}
