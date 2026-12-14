//! Bitfinex v2 public channels (book P0/25, trades, ticker). Channel ids are
//! assigned per connection in `subscribed` events.

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tw_core::Side;

#[derive(Clone, Copy, PartialEq)]
enum Chan {
    Book,
    Trades,
    Ticker,
}

pub struct Bitfinex {
    syms: SymbolMap,
    chans: HashMap<u64, (Chan, Instrument)>,
}

fn bfx_ccy(c: &str) -> String {
    match c {
        "USDT" => "UST".into(),
        other => other.into(),
    }
}

pub fn bfx_symbol(i: &Instrument) -> String {
    let (b, q) = (bfx_ccy(&i.base), bfx_ccy(&i.quote));
    if b.len() > 3 || q.len() > 3 {
        format!("t{b}:{q}")
    } else {
        format!("t{b}{q}")
    }
}

impl Bitfinex {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, bfx_symbol), chans: HashMap::new() }
    }
}

#[async_trait]
impl WsProtocol for Bitfinex {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Bitfinex
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://api-pub.bitfinex.com/ws/2".into())
    }
    fn on_connect(&mut self) {
        self.chans.clear();
    }
    fn subscriptions(&mut self) -> Vec<String> {
        self.syms
            .natives()
            .iter()
            .flat_map(|s| {
                [
                    json!({"event":"subscribe","channel":"book","symbol":s,"prec":"P0","len":"25"}),
                    json!({"event":"subscribe","channel":"trades","symbol":s}),
                    json!({"event":"subscribe","channel":"ticker","symbol":s}),
                ]
                .map(|v| v.to_string())
            })
            .collect()
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(20), r#"{"event":"ping"}"#.into()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        if let Some(ev) = v["event"].as_str() {
            if ev == "subscribed" {
                let chan = match v["channel"].as_str() {
                    Some("book") => Chan::Book,
                    Some("trades") => Chan::Trades,
                    _ => Chan::Ticker,
                };
                if let (Some(id), Some(inst)) = (v["chanId"].as_u64(), v["symbol"].as_str().and_then(|s| self.syms.get(s))) {
                    self.chans.insert(id, (chan, inst.clone()));
                }
            } else if ev == "info" && v["code"].as_u64() == Some(20051) {
                return Err(crate::ws::ReconnectRequested("bitfinex info 20051".into()).into());
            }
            return Ok(vec![]);
        }
        let Some(arr) = v.as_array() else { return Ok(vec![]) };
        let Some((chan, inst)) = arr.first().and_then(|c| c.as_u64()).and_then(|id| self.chans.get(&id)).cloned() else {
            return Ok(vec![]);
        };
        let ex = ExchangeId::Bitfinex;
        let Some(payload) = arr.get(1) else { return Ok(vec![]) };
        if payload == "hb" {
            return Ok(vec![]);
        }
        match chan {
            Chan::Book => {
                let rows: Vec<&Value> = match payload.as_array() {
                    Some(a) if a.first().map(|x| x.is_array()).unwrap_or(false) => a.iter().collect(),
                    Some(_) => vec![payload],
                    None => vec![],
                };
                let snapshot = payload.as_array().map(|a| a.first().map(|x| x.is_array()).unwrap_or(false)).unwrap_or(false);
                let (mut bids, mut asks) = (vec![], vec![]);
                for r in rows {
                    let price = dec(&r[0])?;
                    let count = r[1].as_i64().unwrap_or(0);
                    let amount = dec(&r[2])?;
                    let qty = if count == 0 { Decimal::ZERO } else { amount.abs() };
                    if amount.is_sign_positive() {
                        bids.push(Level::new(price, qty))
                    } else {
                        asks.push(Level::new(price, qty))
                    }
                }
                let kind = if snapshot { BookUpdateKind::Snapshot } else { BookUpdateKind::Delta };
                out.push(book_ev(ex, &inst, kind, bids, asks, None, tw_core::now_ms()));
            }
            Chan::Trades => {
                let rows: Vec<&Value> = if payload.is_array() {
                    // initial snapshot: newest first
                    payload.as_array().unwrap().iter().rev().collect()
                } else if payload == "te" {
                    arr.get(2).into_iter().collect()
                } else {
                    vec![] // "tu" duplicates "te"
                };
                for r in rows {
                    let amount = dec(&r[2])?;
                    out.push(trade_ev(Trade {
                        exchange: ex,
                        instrument: inst.clone(),
                        price: dec(&r[3])?,
                        qty: amount.abs(),
                        side: Some(if amount.is_sign_negative() { Side::Sell } else { Side::Buy }),
                        ts_ms: ts_ms(r.get(1)),
                        id: r.get(0).map(str_of),
                    }));
                }
            }
            Chan::Ticker => {
                let t = payload;
                out.push(ticker_ev(
                    ex,
                    &inst,
                    Ticker {
                        bid: dec_opt(t.get(0)),
                        ask: dec_opt(t.get(2)),
                        last: dec_opt(t.get(6)),
                        volume_24h: dec_opt(t.get(7)),
                        change_24h_pct: dec_opt(t.get(5)).map(|r| r * Decimal::ONE_HUNDRED),
                        high_24h: dec_opt(t.get(8)),
                        low_24h: dec_opt(t.get(9)),
                        ts_ms: tw_core::now_ms(),
                    },
                ));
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
        let mut p = Bitfinex::new(&[Instrument::spot("BTC", "USDT")]);
        assert!(p.subscriptions()[0].contains("tBTCUST"));
        let ev = feed(
            &mut p,
            &[
                r#"{"event":"subscribed","channel":"book","chanId":10,"symbol":"tBTCUST","prec":"P0","freq":"F0","len":"25","pair":"BTCUST"}"#,
                r#"{"event":"subscribed","channel":"trades","chanId":11,"symbol":"tBTCUST","pair":"BTCUST"}"#,
                r#"{"event":"subscribed","channel":"ticker","chanId":12,"symbol":"tBTCUST","pair":"BTCUST"}"#,
                r#"[10,[[8869.2,2,0.5],[8870.1,1,-1.25]]]"#,
                r#"[10,[8869.2,0,1]]"#,
                r#"[10,"hb"]"#,
                r#"[11,"te",[401597395,1574694478808,-0.005,7245.3]]"#,
                r#"[12,[7616.5,31.89,7617.5,43.35,-550.8,-0.0674,7617.1,8314.71,8257.8,7500]]"#,
                r#"[10]"#,
                r#"[11,"te"]"#,
            ],
        );
        let b = books(&ev);
        assert_eq!(b[0].kind, BookUpdateKind::Snapshot);
        assert_eq!(b[0].asks[0].qty, dec!(1.25));
        assert!(b[1].bids[0].qty.is_zero());
        assert_eq!(trades(&ev)[0].side, Some(Side::Sell));
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(-6.74)));
        let mut out = vec![];
        let e = p.handle_text(r#"{"event":"info","code":20051,"msg":"Stopping"}"#, &mut out).unwrap_err();
        assert!(e.is::<crate::ws::ReconnectRequested>());
    }
}
