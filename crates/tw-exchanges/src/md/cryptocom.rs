//! Crypto.com Exchange v1 market data.

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;
use tw_core::InstrumentKind;

pub struct CryptoCom {
    syms: SymbolMap,
}

pub fn cdc_symbol(i: &Instrument) -> String {
    match i.kind {
        InstrumentKind::Spot => i.underscored(),
        InstrumentKind::Perp => format!("{}{}-PERP", i.base, i.quote),
    }
}

impl CryptoCom {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, cdc_symbol) }
    }
}

#[async_trait]
impl WsProtocol for CryptoCom {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::CryptoCom
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://stream.crypto.com/exchange/v1/market".into())
    }
    fn subscribe_delay(&self) -> Duration {
        Duration::from_millis(1000)
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let channels: Vec<String> =
            self.syms.natives().iter().flat_map(|s| [format!("book.{s}.10"), format!("trade.{s}"), format!("ticker.{s}")]).collect();
        vec![json!({"id":1,"method":"subscribe","params":{"channels":channels},"nonce":tw_core::now_ms()}).to_string()]
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        if v["method"] == "public/heartbeat" {
            return Ok(vec![json!({"id":v["id"],"method":"public/respond-heartbeat"}).to_string()]);
        }
        let r = &v["result"];
        let Some(inst) = r["instrument_name"].as_str().and_then(|s| self.syms.get(s)).cloned() else { return Ok(vec![]) };
        let ex = ExchangeId::CryptoCom;
        for d in r["data"].as_array().into_iter().flatten() {
            match r["channel"].as_str().unwrap_or_default() {
                "book" | "book.update" => {
                    let (src, kind) =
                        if d.get("update").is_some() { (&d["update"], BookUpdateKind::Delta) } else { (d, BookUpdateKind::Snapshot) };
                    out.push(book_ev(
                        ex,
                        &inst,
                        kind,
                        levels(src.get("bids"))?,
                        levels(src.get("asks"))?,
                        d["u"].as_u64(),
                        ts_ms(d.get("t")),
                    ));
                }
                "trade" => out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst.clone(),
                    price: dec(&d["p"])?,
                    qty: dec(&d["q"])?,
                    side: d["s"].as_str().and_then(side_from),
                    ts_ms: ts_ms(d.get("t")),
                    id: d.get("d").map(str_of),
                })),
                "ticker" => out.push(ticker_ev(
                    ex,
                    &inst,
                    Ticker {
                        bid: dec_opt(d.get("b")),
                        ask: dec_opt(d.get("k")),
                        last: dec_opt(d.get("a")),
                        volume_24h: dec_opt(d.get("v")),
                        change_24h_pct: dec_opt(d.get("c")).map(|r| r * rust_decimal::Decimal::ONE_HUNDRED),
                        high_24h: dec_opt(d.get("h")),
                        low_24h: dec_opt(d.get("l")),
                        ts_ms: ts_ms(d.get("t")),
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
        let mut p = CryptoCom::new(&[Instrument::spot("BTC", "USD")]);
        let mut out = vec![];
        let r = p.handle_text(r#"{"id":1587523073344,"method":"public/heartbeat","code":0}"#, &mut out).unwrap();
        assert!(r[0].contains("respond-heartbeat"));
        let ev = feed(
            &mut p,
            &[
                r#"{"id":-1,"method":"subscribe","code":0,"result":{"instrument_name":"BTC_USD","subscription":"book.BTC_USD.10","channel":"book","depth":10,"data":[{"asks":[["30082.5","0.1","1"]],"bids":[["30077.3","0.2","2"]],"t":1654780033786,"tt":1654780033755,"u":542048017824}]}}"#,
                r#"{"id":-1,"method":"subscribe","code":0,"result":{"instrument_name":"BTC_USD","subscription":"trade.BTC_USD","channel":"trade","data":[{"d":"2030407068","t":1613581138462,"p":"51327.500000","q":"0.000100","s":"SELL","i":"BTC_USD"}]}}"#,
                r#"{"id":-1,"method":"subscribe","code":0,"result":{"instrument_name":"BTC_USD","subscription":"ticker.BTC_USD","channel":"ticker","data":[{"h":"51790.00","l":"47895.50","a":"51174.500000","i":"BTC_USD","v":"879.5024","vv":"1","oi":"0","c":"0.03955106","b":"51170.000000","k":"51180.000000","t":1613633590839}]}}"#,
            ],
        );
        assert_eq!(books(&ev)[0].asks[0].price, dec!(30082.5));
        assert_eq!(trades(&ev)[0].side, Some(tw_core::Side::Sell));
        assert_eq!(tickers(&ev)[0].ask, Some(dec!(51180)));
    }
}
