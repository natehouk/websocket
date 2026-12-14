//! Exact-decimal L2 order book.

use crate::event::{BookUpdate, BookUpdateKind};
use crate::order::Side;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Level {
    pub price: Decimal,
    pub qty: Decimal,
}

impl Level {
    pub fn new(price: Decimal, qty: Decimal) -> Self {
        Self { price, qty }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookSide {
    Bid,
    Ask,
}

/// Price-level book. Bids and asks are kept in `BTreeMap`s keyed by price.
#[derive(Debug, Clone, Default)]
pub struct OrderBook {
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
    pub seq: Option<u64>,
    pub ts_ms: i64,
    pub updates: u64,
}

impl OrderBook {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.bids.clear();
        self.asks.clear();
        self.seq = None;
    }

    /// Set one level; a zero quantity removes it.
    pub fn set(&mut self, side: BookSide, price: Decimal, qty: Decimal) {
        let map = match side {
            BookSide::Bid => &mut self.bids,
            BookSide::Ask => &mut self.asks,
        };
        if qty.is_zero() {
            map.remove(&price);
        } else {
            map.insert(price, qty);
        }
    }

    pub fn apply(&mut self, u: &BookUpdate) {
        if u.kind == BookUpdateKind::Snapshot {
            self.bids.clear();
            self.asks.clear();
        }
        for l in &u.bids {
            self.set(BookSide::Bid, l.price, l.qty);
        }
        for l in &u.asks {
            self.set(BookSide::Ask, l.price, l.qty);
        }
        if u.seq.is_some() {
            self.seq = u.seq;
        }
        self.ts_ms = u.ts_ms;
        self.updates += 1;
        // Some venues send diffs that leave stale crossed levels behind; drop them
        // against the side that moved most recently is unknowable, so trim both
        // toward the newest best prices conservatively.
        self.uncross();
    }

    fn uncross(&mut self) {
        while let (Some(b), Some(a)) = (self.best_bid(), self.best_ask()) {
            if b.price < a.price {
                break;
            }
            // Remove the smaller of the two crossing levels (stale residue).
            if b.qty <= a.qty {
                self.bids.remove(&b.price);
            } else {
                self.asks.remove(&a.price);
            }
        }
    }

    /// Keep only the best `n` levels per side.
    pub fn truncate(&mut self, n: usize) {
        while self.bids.len() > n {
            let k = *self.bids.keys().next().unwrap();
            self.bids.remove(&k);
        }
        while self.asks.len() > n {
            let k = *self.asks.keys().next_back().unwrap();
            self.asks.remove(&k);
        }
    }

    pub fn best_bid(&self) -> Option<Level> {
        self.bids.iter().next_back().map(|(p, q)| Level::new(*p, *q))
    }
    pub fn best_ask(&self) -> Option<Level> {
        self.asks.iter().next().map(|(p, q)| Level::new(*p, *q))
    }
    pub fn best(&self, side: Side) -> Option<Level> {
        match side {
            Side::Buy => self.best_bid(),
            Side::Sell => self.best_ask(),
        }
    }

    pub fn mid(&self) -> Option<Decimal> {
        Some((self.best_bid()?.price + self.best_ask()?.price) / Decimal::TWO)
    }

    /// Size-weighted mid ("microprice").
    pub fn microprice(&self) -> Option<Decimal> {
        let b = self.best_bid()?;
        let a = self.best_ask()?;
        let tot = b.qty + a.qty;
        if tot.is_zero() {
            return self.mid();
        }
        Some((b.price * a.qty + a.price * b.qty) / tot)
    }

    pub fn spread(&self) -> Option<Decimal> {
        Some(self.best_ask()?.price - self.best_bid()?.price)
    }

    pub fn spread_bps(&self) -> Option<Decimal> {
        let m = self.mid()?;
        if m.is_zero() {
            return None;
        }
        Some(self.spread()? / m * Decimal::from(10_000))
    }

    /// Best `n` bids, best first.
    pub fn bids(&self, n: usize) -> Vec<Level> {
        self.bids.iter().rev().take(n).map(|(p, q)| Level::new(*p, *q)).collect()
    }
    /// Best `n` asks, best first.
    pub fn asks(&self, n: usize) -> Vec<Level> {
        self.asks.iter().take(n).map(|(p, q)| Level::new(*p, *q)).collect()
    }
    pub fn depth(&self) -> (usize, usize) {
        (self.bids.len(), self.asks.len())
    }
    pub fn is_empty(&self) -> bool {
        self.bids.is_empty() && self.asks.is_empty()
    }

    /// Order-book imbalance in [-1, 1] over the top `n` levels (positive = bid heavy).
    pub fn imbalance(&self, n: usize) -> Option<Decimal> {
        let b: Decimal = self.bids(n).iter().map(|l| l.qty).sum();
        let a: Decimal = self.asks(n).iter().map(|l| l.qty).sum();
        let t = a + b;
        if t.is_zero() {
            None
        } else {
            Some((b - a) / t)
        }
    }

    /// Quantity available within `bps` of mid on one side.
    pub fn liquidity_within_bps(&self, side: BookSide, bps: Decimal) -> Decimal {
        let Some(mid) = self.mid() else { return Decimal::ZERO };
        let band = mid * bps / Decimal::from(10_000);
        match side {
            BookSide::Bid => self.bids.range(mid - band..).map(|(_, q)| *q).sum(),
            BookSide::Ask => self.asks.range(..=mid + band).map(|(_, q)| *q).sum(),
        }
    }

    /// Simulate a market order of `qty` base taking liquidity on the opposite side.
    /// Returns (filled qty, VWAP) — filled may be less than `qty` if the book is thin.
    pub fn sweep(&self, taker_side: Side, qty: Decimal) -> (Decimal, Option<Decimal>) {
        let levels: Box<dyn Iterator<Item = (&Decimal, &Decimal)>> = match taker_side {
            Side::Buy => Box::new(self.asks.iter()),
            Side::Sell => Box::new(self.bids.iter().rev()),
        };
        let mut left = qty;
        let mut cost = Decimal::ZERO;
        for (p, q) in levels {
            if left.is_zero() {
                break;
            }
            let take = left.min(*q);
            cost += take * *p;
            left -= take;
        }
        let filled = qty - left;
        (filled, if filled.is_zero() { None } else { Some(cost / filled) })
    }

    /// Quantity resting at a price that would be ahead of a new order at `price` on `side`.
    pub fn qty_at(&self, side: BookSide, price: Decimal) -> Decimal {
        match side {
            BookSide::Bid => self.bids.get(&price).copied().unwrap_or_default(),
            BookSide::Ask => self.asks.get(&price).copied().unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn snap() -> OrderBook {
        let mut b = OrderBook::new();
        b.apply(&BookUpdate {
            kind: BookUpdateKind::Snapshot,
            bids: vec![Level::new(dec!(99), dec!(1)), Level::new(dec!(98), dec!(2)), Level::new(dec!(97), dec!(3))],
            asks: vec![Level::new(dec!(101), dec!(1)), Level::new(dec!(102), dec!(2)), Level::new(dec!(103), dec!(5))],
            seq: Some(1),
            ts_ms: 0,
        });
        b
    }

    #[test]
    fn top_of_book() {
        let b = snap();
        assert_eq!(b.best_bid().unwrap().price, dec!(99));
        assert_eq!(b.best_ask().unwrap().price, dec!(101));
        assert_eq!(b.mid().unwrap(), dec!(100));
        assert_eq!(b.spread_bps().unwrap(), dec!(200));
        assert_eq!(b.bids(2).len(), 2);
        assert_eq!(b.asks(10)[2].price, dec!(103));
    }

    #[test]
    fn deltas_and_removal() {
        let mut b = snap();
        b.apply(&BookUpdate {
            kind: BookUpdateKind::Delta,
            bids: vec![Level::new(dec!(99), dec!(0)), Level::new(dec!(99.5), dec!(4))],
            asks: vec![],
            seq: Some(2),
            ts_ms: 1,
        });
        assert_eq!(b.best_bid().unwrap(), Level::new(dec!(99.5), dec!(4)));
        assert_eq!(b.depth(), (3, 3));
        assert_eq!(b.seq, Some(2));
    }

    #[test]
    fn sweep_vwap() {
        let b = snap();
        let (f, px) = b.sweep(Side::Buy, dec!(2));
        assert_eq!(f, dec!(2));
        assert_eq!(px.unwrap(), dec!(101.5));
        let (f, _) = b.sweep(Side::Sell, dec!(100));
        assert_eq!(f, dec!(6));
    }

    #[test]
    fn uncross_removes_stale() {
        let mut b = snap();
        b.apply(&BookUpdate { kind: BookUpdateKind::Delta, bids: vec![Level::new(dec!(101), dec!(5))], asks: vec![], seq: None, ts_ms: 2 });
        assert!(b.best_bid().unwrap().price < b.best_ask().unwrap().price);
    }

    #[test]
    fn imbalance_and_truncate() {
        let mut b = snap();
        assert_eq!(b.imbalance(1).unwrap(), dec!(0));
        b.truncate(1);
        assert_eq!(b.depth(), (1, 1));
        assert_eq!(b.microprice().unwrap(), dec!(100));
    }
}
