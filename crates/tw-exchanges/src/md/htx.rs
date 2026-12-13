//! HTX (Huobi) spot. Frames are gzip-compressed; pings must be echoed as pongs.

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::io::Read;

pub struct Htx {
    syms: SymbolMap,
}

impl Htx {
    pub fn new(instruments: &[Instrument]) -> Self {
        Self { syms: SymbolMap::new(instruments, |i| i.lower_concat()) }
    }
}

#[async_trait]
impl WsProtocol for Htx {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Htx
    }
    async fn url(&mut self) -> Result<String> {
        Ok("wss://api.huobi.pro/ws".into())
    }
    fn subscriptions(&mut self) -> Vec<String> {
        self.syms
            .natives()
            .iter()
            .flat_map(|s| {
                [format!("market.{s}.depth.step0"), format!("market.{s}.trade.detail"), format!("market.{s}.ticker")]
                    .map(|ch| json!({"sub":ch,"id":ch}).to_string())
            })
            .collect()
    }
    fn handle_binary(&mut self, data: &[u8], out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let mut s = String::new();
        GzDecoder::new(data).read_to_string(&mut s)?;
        self.handle_text(&s, out)
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        if let Some(p) = v.get("ping") {
            return Ok(vec![json!({"pong":p}).to_string()]);
        }
        let Some(ch) = v["ch"].as_str() else { return Ok(vec![]) };
        let mut parts = ch.split('.');
        let sym = parts.nth(1).unwrap_or_default();
        let Some(inst) = self.syms.get(sym).cloned() else { return Ok(vec![]) };
        let t = &v["tick"];
        let ex = ExchangeId::Htx;
        if ch.contains(".depth.") {
            out.push(book_ev(
                ex,
                &inst,
                BookUpdateKind::Snapshot,
                levels(t.get("bids"))?,
                levels(t.get("asks"))?,
                t["version"].as_u64(),
                ts_ms(v.get("ts")),
            ));
        } else if ch.ends_with(".trade.detail") {
            for d in t["data"].as_array().into_iter().flatten() {
                out.push(trade_ev(Trade {
                    exchange: ex,
                    instrument: inst.clone(),
                    price: dec(&d["price"])?,
                    qty: dec(&d["amount"])?,
                    side: d["direction"].as_str().and_then(side_from),
                    ts_ms: ts_ms(d.get("ts")),
                    id: d.get("tradeId").map(str_of),
                }));
            }
        } else if ch.ends_with(".ticker") {
            let last = dec_opt(t.get("close"));
            let open = dec_opt(t.get("open"));
            let pct = match (last, open) {
                (Some(l), Some(o)) if !o.is_zero() => Some((l - o) / o * rust_decimal::Decimal::ONE_HUNDRED),
                _ => None,
            };
            out.push(ticker_ev(
                ex,
                &inst,
                Ticker {
                    bid: dec_opt(t.get("bid")),
                    ask: dec_opt(t.get("ask")),
                    last,
                    volume_24h: dec_opt(t.get("amount")),
                    change_24h_pct: pct,
                    high_24h: dec_opt(t.get("high")),
                    low_24h: dec_opt(t.get("low")),
                    ts_ms: ts_ms(v.get("ts")),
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
    use flate2::{write::GzEncoder, Compression};
    use rust_decimal_macros::dec;
    use std::io::Write;

    #[test]
    fn parse_gzip_and_ping() {
        let mut p = Htx::new(&[Instrument::spot("BTC", "USDT")]);
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(br#"{"ping":1492420473027}"#).unwrap();
        let mut out = vec![];
        let r = p.handle_binary(&enc.finish().unwrap(), &mut out).unwrap();
        assert_eq!(r, vec![r#"{"pong":1492420473027}"#.to_string()]);
        let ev = feed(
            &mut p,
            &[
                r#"{"ch":"market.btcusdt.depth.step0","ts":1630983549503,"tick":{"bids":[[52690.69,0.36281]],"asks":[[52690.7,2.083]],"version":137107435,"ts":1630983549500}}"#,
                r#"{"ch":"market.btcusdt.trade.detail","ts":1630994963175,"tick":{"id":137005445109,"ts":1630994963173,"data":[{"id":1.37005445109359e26,"ts":1630994963173,"tradeId":102523573486,"amount":0.006754,"price":52648.62,"direction":"buy"}]}}"#,
                r#"{"ch":"market.btcusdt.ticker","ts":1630994963175,"tick":{"open":50000,"high":53000,"low":49000,"close":52500,"amount":1000,"vol":1,"count":1,"bid":52500,"bidSize":1,"ask":52501,"askSize":2,"lastPrice":52500,"lastSize":0.1}}"#,
            ],
        );
        assert_eq!(books(&ev)[0].bids[0].price, dec!(52690.69));
        assert_eq!(trades(&ev)[0].qty, dec!(0.006754));
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(5)));
    }
}
