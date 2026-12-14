//! Binance spot and USD-M futures. Uses 20-level partial-book streams (full
//! snapshots every 100 ms), so no REST snapshot sync is needed.

use super::*;
use crate::common::*;
use crate::ws::WsProtocol;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use tw_core::Side;

/// USD-M futures streams are split across routed paths: depth on `/public`,
/// aggTrades and tickers on `/market` (unrouted connections only get `/public`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsdmRoute {
    Public,
    Market,
}

pub struct Binance {
    futures: bool,
    route: Option<UsdmRoute>,
    syms: SymbolMap,
}

impl Binance {
    pub fn spot(instruments: &[Instrument]) -> Self {
        Self { futures: false, route: None, syms: SymbolMap::new(instruments, |i| i.lower_concat()) }
    }
    pub fn usdm(instruments: &[Instrument], route: UsdmRoute) -> Self {
        Self { futures: true, route: Some(route), syms: SymbolMap::new(instruments, |i| i.lower_concat()) }
    }
    fn ex(&self) -> ExchangeId {
        if self.futures {
            ExchangeId::BinanceUsdm
        } else {
            ExchangeId::Binance
        }
    }
}

#[async_trait]
impl WsProtocol for Binance {
    fn exchange(&self) -> ExchangeId {
        self.ex()
    }
    fn label(&self) -> String {
        match self.route {
            None => "binance spot".into(),
            Some(UsdmRoute::Public) => "binance usd-m public".into(),
            Some(UsdmRoute::Market) => "binance usd-m market".into(),
        }
    }
    async fn url(&mut self) -> Result<String> {
        let streams: Vec<String> = self
            .syms
            .natives()
            .iter()
            .flat_map(|s| match self.route {
                None => vec![format!("{s}@depth20@100ms"), format!("{s}@trade"), format!("{s}@ticker")],
                Some(UsdmRoute::Public) => vec![format!("{s}@depth20@100ms")],
                Some(UsdmRoute::Market) => vec![format!("{s}@aggTrade"), format!("{s}@ticker")],
            })
            .collect();
        let host = match self.route {
            None => "wss://stream.binance.com:9443",
            Some(UsdmRoute::Public) => "wss://fstream.binance.com/public",
            Some(UsdmRoute::Market) => "wss://fstream.binance.com/market",
        };
        Ok(format!("{host}/stream?streams={}", streams.join("/")))
    }
    fn subscriptions(&mut self) -> Vec<String> {
        vec![]
    }
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let v: Value = serde_json::from_str(text)?;
        let Some(stream) = v["stream"].as_str() else { return Ok(vec![]) };
        let d = &v["data"];
        let sym = stream.split('@').next().unwrap_or_default();
        let Some(inst) = self.syms.get(sym).cloned() else { return Ok(vec![]) };
        let ex = self.ex();
        if stream.contains("@depth") {
            let (b, a) = if self.futures { ("b", "a") } else { ("bids", "asks") };
            let seq = d["lastUpdateId"].as_u64().or(d["u"].as_u64());
            out.push(book_ev(ex, &inst, BookUpdateKind::Snapshot, levels(d.get(b))?, levels(d.get(a))?, seq, ts_ms(d.get("E"))));
        } else if stream.ends_with("trade") || stream.ends_with("aggTrade") {
            // m = buyer is maker → aggressor sold.
            let side = if d["m"].as_bool().unwrap_or(false) { Side::Sell } else { Side::Buy };
            out.push(trade_ev(Trade {
                exchange: ex,
                instrument: inst,
                price: dec(&d["p"])?,
                qty: dec(&d["q"])?,
                side: Some(side),
                ts_ms: ts_ms(d.get("T")),
                id: d.get("t").or(d.get("a")).map(str_of),
            }));
        } else if stream.ends_with("@ticker") {
            out.push(ticker_ev(
                ex,
                &inst,
                Ticker {
                    bid: dec_opt(d.get("b")),
                    ask: dec_opt(d.get("a")),
                    last: dec_opt(d.get("c")),
                    volume_24h: dec_opt(d.get("v")),
                    change_24h_pct: dec_opt(d.get("P")),
                    high_24h: dec_opt(d.get("h")),
                    low_24h: dec_opt(d.get("l")),
                    ts_ms: ts_ms(d.get("E")),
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

    #[tokio::test]
    async fn spot_streams() {
        let mut p = Binance::spot(&[Instrument::spot("BTC", "USDT")]);
        assert!(p.url().await.unwrap().contains("btcusdt@depth20@100ms/btcusdt@trade/btcusdt@ticker"));
        let ev = feed(
            &mut p,
            &[
                r#"{"stream":"btcusdt@depth20@100ms","data":{"lastUpdateId":160,"bids":[["0.0024","10"]],"asks":[["0.0026","100"]]}}"#,
                r#"{"stream":"btcusdt@trade","data":{"e":"trade","E":1672515782136,"s":"BTCUSDT","t":12345,"p":"0.001","q":"100","T":1672515782136,"m":true,"M":true}}"#,
                r#"{"stream":"btcusdt@ticker","data":{"e":"24hrTicker","E":1672515782136,"s":"BTCUSDT","P":"1.5","c":"0.0025","b":"0.0024","a":"0.0026","h":"0.003","l":"0.002","v":"1000"}}"#,
            ],
        );
        assert_eq!(books(&ev)[0].bids[0].price, dec!(0.0024));
        assert_eq!(books(&ev)[0].seq, Some(160));
        assert_eq!(trades(&ev)[0].side, Some(Side::Sell));
        assert_eq!(tickers(&ev)[0].change_24h_pct, Some(dec!(1.5)));
    }

    #[tokio::test]
    async fn futures_routes() {
        let i = [Instrument::perp("ETH", "USDT")];
        let public = Binance::usdm(&i, UsdmRoute::Public).url().await.unwrap();
        assert_eq!(public, "wss://fstream.binance.com/public/stream?streams=ethusdt@depth20@100ms");
        let market = Binance::usdm(&i, UsdmRoute::Market).url().await.unwrap();
        assert_eq!(market, "wss://fstream.binance.com/market/stream?streams=ethusdt@aggTrade/ethusdt@ticker");
    }

    #[test]
    fn futures_depth() {
        let mut p = Binance::usdm(&[Instrument::perp("ETH", "USDT")], UsdmRoute::Public);
        let ev = feed(
            &mut p,
            &[
                r#"{"stream":"ethusdt@depth20@100ms","data":{"e":"depthUpdate","E":1,"T":1,"s":"ETHUSDT","U":1,"u":9,"pu":0,"b":[["2000.1","3"]],"a":[["2000.2","1"]]}}"#,
                r#"{"stream":"ethusdt@aggTrade","data":{"e":"aggTrade","E":1,"s":"ETHUSDT","a":5,"p":"2000.15","q":"0.5","T":2,"m":false}}"#,
            ],
        );
        assert_eq!(books(&ev)[0].asks[0].price, dec!(2000.2));
        assert_eq!(trades(&ev)[0].side, Some(Side::Buy));
        assert_eq!(trades(&ev)[0].instrument, Instrument::perp("ETH", "USDT"));
    }
}
