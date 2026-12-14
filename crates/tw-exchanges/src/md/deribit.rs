//! Deribit v2 JSON-RPC (book snapshots, trades, ticker). Perps only.
//! `BTC/USD:PERP` → `BTC-PERPETUAL` (inverse), `BTC/USDC:PERP` → `BTC_USDC-PERPETUAL` (linear).

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::Duration;

pub struct Deribit {
    syms: SymbolMap,
}

pub fn deribit_name(i: &Instrument) -> String {
    match (i.kind, i.quote.as_str()) {
        (tw_core::InstrumentKind::Perp, "USD") => format!("{}-PERPETUAL", i.base),
        (tw_core::InstrumentKind::Perp, q) => format!("{}_{q}-PERPETUAL", i.base),
        (tw_core::InstrumentKind::Spot, q) => format!("{}_{q}", i.base),
    }
}

impl Deribit {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, deribit_name) }
    }
}

#[async_trait]
impl WsProtocol for Deribit {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Deribit
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://www.deribit.com/ws/api/v2".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        let ch: Vec<String> = self
            .syms
            .natives()
            .iter()
            .flat_map(|s| [format!("book.{s}.none.20.100ms"), format!("trades.{s}.100ms"), format!("ticker.{s}.100ms")])
            .collect();
        vec![json!({"jsonrpc":"2.0","id":1,"method":"public/subscribe","params":{"channels":ch}}).to_string()]
    }
    fn heartbeat(&self) -> Option<(Duration, String)> {
        Some((Duration::from_secs(20), json!({"jsonrpc":"2.0","id":9,"method":"public/test","params":{}}).to_string()))
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        if v["method"] != "subscription" {
            return Ok(vec![]);
        }
        let ch = v["params"]["channel"].as_str().unwrap_or_default();
        let d = &v["params"]["data"];
        let name = ch.split('.').nth(1).unwrap_or_default();
        let Some(inst) = self.syms.get(name).cloned() else { return Ok(vec![]) };
        let ex = ExchangeId::Deribit;
        // Inverse contracts (BTC-PERPETUAL) are sized in USD; the engine works in base units.
        let inverse = inst.kind == tw_core::InstrumentKind::Perp && inst.quote == "USD";
        let base = |px: rust_decimal::Decimal, amt: rust_decimal::Decimal| {
            if inverse && !px.is_zero() {
                (amt / px).round_dp(8)
            } else {
                amt
            }
        };
        let to_base = |lv: Vec<Level>| lv.into_iter().map(|l| Level::new(l.price, base(l.price, l.qty))).collect::<Vec<_>>();
        if ch.starts_with("book.") {
            out.push(book_ev(
                ex,
                &inst,
                BookUpdateKind::Snapshot,
                to_base(levels(d.get("bids"))?),
                to_base(levels(d.get("asks"))?),
                d["change_id"].as_u64(),
                ts_ms(d.get("timestamp")),
            ));
        } else if ch.starts_with("trades.") {
            for t in d.as_array().into_iter().flatten() {
                out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst.clone(),
                    price: dec(&t["price"])?,
                    qty: base(dec(&t["price"])?, dec(&t["amount"])?),
                    side: t["direction"].as_str().and_then(side_from),
                    ts_ms: ts_ms(t.get("timestamp")),
                    id: t.get("trade_id").map(str_of),
                }));
            }
        } else if ch.starts_with("ticker.") {
            let s = &d["stats"];
            out.push(ticker_ev(
                ex,
                &inst,
                Ticker {
                    bid: dec_opt(d.get("best_bid_price")),
                    ask: dec_opt(d.get("best_ask_price")),
                    last: dec_opt(d.get("last_price")),
                    volume_24h: dec_opt(s.get("volume")),
                    change_24h_pct: dec_opt(s.get("price_change")),
                    high_24h: dec_opt(s.get("high")),
                    low_24h: dec_opt(s.get("low")),
                    ts_ms: ts_ms(d.get("timestamp")),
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
        let mut p = Deribit::new(&[Instrument::perp("BTC", "USD"), Instrument::perp("ETH", "USDC")]);
        assert!(p.subscriptions()[0].contains("ETH_USDC-PERPETUAL"));
        let ev = feed(
            &mut p,
            &[
                r#"{"jsonrpc":"2.0","method":"subscription","params":{"channel":"book.BTC-PERPETUAL.none.20.100ms","data":{"timestamp":1554375447971,"instrument_name":"BTC-PERPETUAL","change_id":109615,"bids":[[160,40]],"asks":[[161,20]]}}}"#,
                r#"{"jsonrpc":"2.0","method":"subscription","params":{"channel":"trades.BTC-PERPETUAL.100ms","data":[{"trade_seq":30289432,"trade_id":"48079254","timestamp":1590484156350,"price":8950.0,"instrument_name":"BTC-PERPETUAL","direction":"sell","amount":10.0}]}}"#,
                r#"{"jsonrpc":"2.0","method":"subscription","params":{"channel":"ticker.BTC-PERPETUAL.100ms","data":{"timestamp":1623060194301,"stats":{"volume_usd":1,"volume":12.3,"price_change":-1.5,"low":35000,"high":37000},"last_price":36000,"best_bid_price":35999.5,"best_ask_price":36000.0}}}"#,
            ],
        );
        assert_eq!(books(&ev)[0].seq, Some(109615));
        // 10 USD at 8950 → base BTC
        assert_eq!(trades(&ev)[0].qty, dec!(0.00111732));
        assert_eq!(books(&ev)[0].bids[0].qty, dec!(0.25)); // 40 USD at 160
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(-1.5)));
    }
}
