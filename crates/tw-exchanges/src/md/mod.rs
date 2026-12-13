//! Public market-data protocols, one module per venue.

pub mod binance;
pub mod bitfinex;
pub mod bitget;
pub mod bitmex;
pub mod bitstamp;
pub mod bybit;
pub mod coinbase;
pub mod cryptocom;
pub mod deribit;
pub mod gateio;
pub mod gemini;
pub mod htx;
pub mod hyperliquid;
pub mod kraken;
pub mod kucoin;
pub mod okx;

use std::collections::HashMap;
use tw_core::{BookUpdate, BookUpdateKind, ExchangeId, Instrument, Level, MarketEvent, Ticker, Trade};

/// Bidirectional map between canonical instruments and a venue's native symbols.
#[derive(Debug, Clone, Default)]
pub struct SymbolMap {
    pub instruments: Vec<Instrument>,
    to_native: HashMap<Instrument, String>,
    from_native: HashMap<String, Instrument>,
}

impl SymbolMap {
    pub fn new(instruments: &[Instrument], f: impl Fn(&Instrument) -> String) -> Self {
        let mut m = SymbolMap { instruments: instruments.to_vec(), ..Default::default() };
        for i in instruments {
            let n = f(i);
            m.from_native.insert(n.clone(), i.clone());
            m.from_native.insert(n.to_ascii_uppercase(), i.clone());
            m.to_native.insert(i.clone(), n);
        }
        m
    }
    pub fn native(&self, i: &Instrument) -> &str {
        &self.to_native[i]
    }
    pub fn natives(&self) -> Vec<String> {
        self.instruments.iter().map(|i| self.to_native[i].clone()).collect()
    }
    pub fn get(&self, native: &str) -> Option<&Instrument> {
        self.from_native.get(native).or_else(|| self.from_native.get(&native.to_ascii_uppercase()))
    }
}

pub(crate) fn book_ev(
    ex: ExchangeId,
    inst: &Instrument,
    kind: BookUpdateKind,
    bids: Vec<Level>,
    asks: Vec<Level>,
    seq: Option<u64>,
    ts_ms: i64,
) -> MarketEvent {
    MarketEvent::Book { exchange: ex, instrument: inst.clone(), update: BookUpdate { kind, bids, asks, seq, ts_ms } }
}

pub(crate) fn ticker_ev(ex: ExchangeId, inst: &Instrument, ticker: Ticker) -> MarketEvent {
    MarketEvent::Ticker { exchange: ex, instrument: inst.clone(), ticker }
}

pub(crate) fn trade_ev(t: Trade) -> MarketEvent {
    MarketEvent::Trade(t)
}

/// Venues that call bitcoin "XBT".
pub(crate) fn xbt(a: &str) -> String {
    if a == "BTC" {
        "XBT".into()
    } else {
        a.to_string()
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use crate::ws::WsProtocol;

    pub fn feed<P: WsProtocol>(p: &mut P, msgs: &[&str]) -> Vec<MarketEvent> {
        let mut out = vec![];
        p.on_connect();
        for m in msgs {
            p.handle_text(m, &mut out).unwrap();
        }
        out
    }

    pub fn books(ev: &[MarketEvent]) -> Vec<&BookUpdate> {
        ev.iter().filter_map(|e| if let MarketEvent::Book { update, .. } = e { Some(update) } else { None }).collect()
    }
    pub fn trades(ev: &[MarketEvent]) -> Vec<&Trade> {
        ev.iter().filter_map(|e| if let MarketEvent::Trade(t) = e { Some(t) } else { None }).collect()
    }
    pub fn tickers(ev: &[MarketEvent]) -> Vec<&Ticker> {
        ev.iter().filter_map(|e| if let MarketEvent::Ticker { ticker, .. } = e { Some(ticker) } else { None }).collect()
    }
}
