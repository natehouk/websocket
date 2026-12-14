//! Per-market and per-venue live state built from normalized events.

use rust_decimal::Decimal;
use std::collections::{BTreeMap, VecDeque};
use tw_core::{ConnectionStatus, ExchangeId, Instrument, MarketEvent, OrderBook, Ticker, Trade};

pub type MarketKey = (ExchangeId, Instrument);

/// Levels to keep per side. Kraken's book feed is depth-limited (25) and expects
/// clients to drop levels pushed out of range; others keep a deep book.
fn venue_depth(ex: ExchangeId) -> usize {
    match ex {
        ExchangeId::Kraken => 25,
        _ => 500,
    }
}
/// Best price and the venue showing it.
pub type VenueQuote = Option<(ExchangeId, Decimal)>;

#[derive(Debug, Clone, Default)]
pub struct MarketData {
    pub book: OrderBook,
    pub ticker: Ticker,
    pub trades: VecDeque<Trade>,
    /// (ts_ms, mid) samples for charts, one per second at most.
    pub mids: VecDeque<(i64, f64)>,
    pub last_trade: Option<Trade>,
    pub msgs: u64,
    pub last_update_ms: i64,
    /// Local receive time minus venue timestamp (ms), smoothed.
    pub latency_ms: f64,
    pub volume_session: Decimal,
}

impl MarketData {
    pub fn bid(&self) -> Option<Decimal> {
        self.book.best_bid().map(|l| l.price).or(self.ticker.bid)
    }
    pub fn ask(&self) -> Option<Decimal> {
        self.book.best_ask().map(|l| l.price).or(self.ticker.ask)
    }
    pub fn last(&self) -> Option<Decimal> {
        self.last_trade.as_ref().map(|t| t.price).or(self.ticker.last)
    }
    pub fn mid(&self) -> Option<Decimal> {
        match (self.bid(), self.ask()) {
            (Some(b), Some(a)) => Some((b + a) / Decimal::TWO),
            _ => self.last(),
        }
    }
    pub fn spread_bps(&self) -> Option<Decimal> {
        let (b, a) = (self.bid()?, self.ask()?);
        let m = (a + b) / Decimal::TWO;
        (!m.is_zero()).then(|| (a - b) / m * Decimal::from(10_000))
    }
}

#[derive(Debug, Clone)]
pub struct VenueStatus {
    pub status: ConnectionStatus,
    pub detail: String,
    pub msgs: u64,
    pub reconnects: u32,
    pub connected_since_ms: Option<i64>,
    pub last_msg_ms: i64,
    /// Messages per second, exponentially smoothed.
    pub rate: f64,
    rate_window_start: i64,
    rate_window_count: u64,
    /// Status of each connection serving this venue.
    pub conns: BTreeMap<String, ConnectionStatus>,
}

fn status_rank(s: ConnectionStatus) -> u8 {
    match s {
        ConnectionStatus::Connected => 0,
        ConnectionStatus::Connecting => 1,
        ConnectionStatus::Reconnecting => 2,
        ConnectionStatus::Disconnected => 3,
        ConnectionStatus::Error => 4,
    }
}

impl Default for VenueStatus {
    fn default() -> Self {
        Self {
            status: ConnectionStatus::Connecting,
            detail: String::new(),
            msgs: 0,
            reconnects: 0,
            connected_since_ms: None,
            last_msg_ms: 0,
            rate: 0.0,
            rate_window_start: tw_core::now_ms(),
            rate_window_count: 0,
            conns: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct MarketState {
    pub markets: BTreeMap<MarketKey, MarketData>,
    pub venues: BTreeMap<ExchangeId, VenueStatus>,
    pub trade_history: usize,
    pub chart_points: usize,
    pub total_msgs: u64,
}

impl MarketState {
    pub fn new(trade_history: usize, chart_points: usize) -> Self {
        Self { trade_history, chart_points, ..Default::default() }
    }

    pub fn register(&mut self, ex: ExchangeId, inst: &Instrument) {
        self.markets.entry((ex, inst.clone())).or_default();
        self.venues.entry(ex).or_default();
    }

    pub fn get(&self, ex: ExchangeId, inst: &Instrument) -> Option<&MarketData> {
        self.markets.get(&(ex, inst.clone()))
    }

    pub fn apply(&mut self, ev: &MarketEvent) {
        let now = tw_core::now_ms();
        self.total_msgs += 1;
        let ex = ev.exchange();
        let v = self.venues.entry(ex).or_default();
        if let MarketEvent::Status { status, detail, conn, scope, .. } = ev {
            if *status == ConnectionStatus::Reconnecting {
                v.reconnects += 1;
            }
            // A venue is only as healthy as its least healthy connection.
            v.conns.insert(conn.clone(), *status);
            let worst = v.conns.values().copied().max_by_key(|s| status_rank(*s)).unwrap_or(*status);
            if worst == ConnectionStatus::Connected {
                v.connected_since_ms.get_or_insert(now);
            } else {
                v.connected_since_ms = None;
            }
            v.status = worst;
            v.detail = detail.clone();
            if matches!(status, ConnectionStatus::Reconnecting | ConnectionStatus::Disconnected | ConnectionStatus::Error) {
                // Stale quotes must not be traded against: drop this connection's books and
                // quotes until fresh data arrives (other connections' books stay intact).
                for ((e, i), md) in self.markets.iter_mut() {
                    if *e == ex && (scope.is_empty() || scope.contains(i)) {
                        md.book.clear();
                        md.ticker.bid = None;
                        md.ticker.ask = None;
                    }
                }
            }
            return;
        }
        v.msgs += 1;
        v.last_msg_ms = now;
        v.rate_window_count += 1;
        let el = now - v.rate_window_start;
        if el >= 1000 {
            let inst = v.rate_window_count as f64 * 1000.0 / el as f64;
            v.rate = if v.rate == 0.0 { inst } else { v.rate * 0.7 + inst * 0.3 };
            v.rate_window_start = now;
            v.rate_window_count = 0;
        }
        // Feeds that report per-connection status are governed by it; otherwise data implies up.
        if v.conns.is_empty() && v.status != ConnectionStatus::Connected {
            v.status = ConnectionStatus::Connected;
            v.connected_since_ms.get_or_insert(now);
        }
        let (th, cp) = (self.trade_history, self.chart_points);
        let (inst, venue_ts) = match ev {
            MarketEvent::Book { instrument, update, .. } => (instrument, update.ts_ms),
            MarketEvent::Trade(t) => (&t.instrument, t.ts_ms),
            MarketEvent::Ticker { instrument, ticker, .. } => (instrument, ticker.ts_ms),
            MarketEvent::Status { .. } => unreachable!(),
        };
        let md = self.markets.entry((ex, inst.clone())).or_default();
        md.msgs += 1;
        md.last_update_ms = now;
        if venue_ts > 0 && (now - venue_ts).abs() < 60_000 {
            let lat = (now - venue_ts) as f64;
            md.latency_ms = if md.latency_ms == 0.0 { lat } else { md.latency_ms * 0.9 + lat * 0.1 };
        }
        match ev {
            MarketEvent::Book { update, .. } => {
                md.book.apply(update);
                md.book.truncate(venue_depth(ex));
            }
            MarketEvent::Trade(t) => {
                md.volume_session += t.qty;
                md.trades.push_front(t.clone());
                md.trades.truncate(th.max(1));
                md.last_trade = Some(t.clone());
            }
            MarketEvent::Ticker { ticker, .. } => {
                let old = std::mem::take(&mut md.ticker);
                md.ticker = Ticker {
                    bid: ticker.bid.or(old.bid),
                    ask: ticker.ask.or(old.ask),
                    last: ticker.last.or(old.last),
                    volume_24h: ticker.volume_24h.or(old.volume_24h),
                    change_24h_pct: ticker.change_24h_pct.or(old.change_24h_pct),
                    high_24h: ticker.high_24h.or(old.high_24h),
                    low_24h: ticker.low_24h.or(old.low_24h),
                    ts_ms: ticker.ts_ms,
                };
            }
            MarketEvent::Status { .. } => {}
        }
        if let Some(m) = md.mid() {
            let sec = now / 1000 * 1000;
            let f = rust_decimal::prelude::ToPrimitive::to_f64(&m).unwrap_or(0.0);
            match md.mids.back_mut() {
                Some((t, v)) if *t == sec => *v = f,
                _ => {
                    md.mids.push_back((sec, f));
                    while md.mids.len() > cp.max(2) {
                        md.mids.pop_front();
                    }
                }
            }
        }
    }

    /// All venues quoting the same base/quote, regardless of kind.
    pub fn venues_for(&self, inst: &Instrument) -> Vec<(ExchangeId, &MarketData)> {
        self.markets.iter().filter(|((_, i), _)| i == inst).map(|((e, _), m)| (*e, m)).collect()
    }

    /// Distinct instruments across all venues.
    pub fn instruments(&self) -> Vec<Instrument> {
        let mut v: Vec<Instrument> = self.markets.keys().map(|(_, i)| i.clone()).collect();
        v.sort();
        v.dedup();
        v
    }

    /// Consolidated best bid/ask for an instrument across venues.
    pub fn nbbo(&self, inst: &Instrument) -> (VenueQuote, VenueQuote) {
        let mut bb: VenueQuote = None;
        let mut ba: VenueQuote = None;
        for (ex, m) in self.venues_for(inst) {
            if let Some(b) = m.bid() {
                if bb.map(|(_, p)| b > p).unwrap_or(true) {
                    bb = Some((ex, b));
                }
            }
            if let Some(a) = m.ask() {
                if ba.map(|(_, p)| a < p).unwrap_or(true) {
                    ba = Some((ex, a));
                }
            }
        }
        (bb, ba)
    }
}

/// A cross-venue price dislocation: buy on `buy_ex` at its ask, sell on `sell_ex` at its bid.
#[derive(Debug, Clone, PartialEq)]
pub struct ArbOpportunity {
    pub instrument: Instrument,
    pub buy_ex: ExchangeId,
    pub buy_px: Decimal,
    pub sell_ex: ExchangeId,
    pub sell_px: Decimal,
    pub gross_bps: Decimal,
    pub net_bps: Decimal,
    /// Executable base size at top of book on both legs.
    pub size: Decimal,
}

impl MarketState {
    /// Every pairwise opportunity with positive gross edge, best first.
    pub fn arbs(&self, taker_fee_bps: Decimal) -> Vec<ArbOpportunity> {
        let mut out = vec![];
        for inst in self.instruments() {
            let vs = self.venues_for(&inst);
            for (bx, bm) in &vs {
                for (sx, sm) in &vs {
                    if bx == sx {
                        continue;
                    }
                    let (Some(ask), Some(bid)) = (bm.book.best_ask(), sm.book.best_bid()) else { continue };
                    if bid.price <= ask.price {
                        continue;
                    }
                    let gross = (bid.price - ask.price) / ask.price * Decimal::from(10_000);
                    out.push(ArbOpportunity {
                        instrument: inst.clone(),
                        buy_ex: *bx,
                        buy_px: ask.price,
                        sell_ex: *sx,
                        sell_px: bid.price,
                        gross_bps: gross.round_dp(2),
                        net_bps: (gross - taker_fee_bps * Decimal::TWO).round_dp(2),
                        size: ask.qty.min(bid.qty),
                    });
                }
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.net_bps));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use tw_core::{BookUpdate, BookUpdateKind, Level};

    fn book(ex: ExchangeId, bid: Decimal, ask: Decimal) -> MarketEvent {
        MarketEvent::Book {
            exchange: ex,
            instrument: Instrument::spot("BTC", "USDT"),
            update: BookUpdate {
                kind: BookUpdateKind::Snapshot,
                bids: vec![Level::new(bid, dec!(1))],
                asks: vec![Level::new(ask, dec!(2))],
                seq: None,
                ts_ms: tw_core::now_ms(),
            },
        }
    }

    #[test]
    fn nbbo_and_arbs() {
        let mut s = MarketState::new(10, 10);
        s.apply(&book(ExchangeId::Binance, dec!(100), dec!(101)));
        s.apply(&book(ExchangeId::Okx, dec!(102), dec!(103)));
        let i = Instrument::spot("BTC", "USDT");
        let (bb, ba) = s.nbbo(&i);
        assert_eq!(bb, Some((ExchangeId::Okx, dec!(102))));
        assert_eq!(ba, Some((ExchangeId::Binance, dec!(101))));
        let arbs = s.arbs(dec!(5));
        assert_eq!(arbs.len(), 1);
        assert_eq!(arbs[0].buy_ex, ExchangeId::Binance);
        assert_eq!(arbs[0].size, dec!(1));
        assert!(arbs[0].net_bps < arbs[0].gross_bps);
        assert_eq!(s.venues[&ExchangeId::Binance].status, ConnectionStatus::Connected);
        assert_eq!(s.get(ExchangeId::Okx, &i).unwrap().mids.len(), 1);
        // disconnect invalidates executable quotes
        let st = |status, conn: &str, scope: Vec<Instrument>| MarketEvent::Status {
            exchange: ExchangeId::Okx,
            status,
            detail: String::new(),
            conn: conn.into(),
            scope,
        };
        s.apply(&st(ConnectionStatus::Connected, "a", vec![i.clone()]));
        s.apply(&st(ConnectionStatus::Connected, "b", vec![Instrument::spot("ETH", "USDT")]));
        // only connection b drops: BTC book (owned by a) survives, venue shows not-connected
        s.apply(&st(ConnectionStatus::Reconnecting, "b", vec![Instrument::spot("ETH", "USDT")]));
        assert!(s.get(ExchangeId::Okx, &i).unwrap().bid().is_some());
        assert_eq!(s.venues[&ExchangeId::Okx].status, ConnectionStatus::Reconnecting);
        // data on a healthy connection doesn't mask the down one
        s.apply(&book(ExchangeId::Okx, dec!(102), dec!(103)));
        assert_eq!(s.venues[&ExchangeId::Okx].status, ConnectionStatus::Reconnecting);
        s.apply(&st(ConnectionStatus::Reconnecting, "a", vec![i.clone()]));
        assert!(s.get(ExchangeId::Okx, &i).unwrap().bid().is_none());
        assert!(s.arbs(dec!(0)).is_empty());
    }
}
