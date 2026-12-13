//! Positions, PnL and an equity curve.

use crate::market::MarketState;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, VecDeque};
use tw_core::{Balance, ExchangeId, Fill, Instrument, Position};

#[derive(Debug, Clone, Default)]
pub struct PnlSummary {
    pub realized: Decimal,
    pub unrealized: Decimal,
    pub fees: Decimal,
    pub net: Decimal,
    pub gross_exposure: Decimal,
    pub net_exposure: Decimal,
    pub volume: Decimal,
}

#[derive(Debug, Default)]
pub struct Portfolio {
    pub positions: BTreeMap<(ExchangeId, Instrument), Position>,
    pub balances: BTreeMap<(ExchangeId, String), Balance>,
    pub fills: VecDeque<Fill>,
    pub equity_curve: VecDeque<(i64, f64)>,
    pub starting_cash: Decimal,
    pub fill_count: u64,
}

impl Portfolio {
    pub fn new(starting_cash: Decimal) -> Self {
        Self { starting_cash, ..Default::default() }
    }

    pub fn position(&self, ex: ExchangeId, inst: &Instrument) -> Option<&Position> {
        self.positions.get(&(ex, inst.clone()))
    }

    pub fn apply_fill(&mut self, f: &Fill) {
        self.positions
            .entry((f.exchange, f.instrument.clone()))
            .or_insert_with(|| Position::flat(f.exchange, f.instrument.clone()))
            .apply_fill(f);
        self.fills.push_front(f.clone());
        self.fills.truncate(1000);
        self.fill_count += 1;
    }

    /// Replace one venue's balances (an empty list clears it).
    pub fn set_balances(&mut self, ex: ExchangeId, bals: Vec<Balance>) {
        self.balances.retain(|(e, _), _| *e != ex);
        for b in bals {
            self.balances.insert((b.exchange, b.asset.clone()), b);
        }
    }

    pub fn mark(market: &MarketState, ex: ExchangeId, inst: &Instrument, fallback: Decimal) -> Decimal {
        market.get(ex, inst).and_then(|m| m.mid()).unwrap_or(fallback)
    }

    pub fn summary(&self, market: &MarketState) -> PnlSummary {
        let mut s = PnlSummary::default();
        for ((ex, inst), p) in &self.positions {
            let mark = Self::mark(market, *ex, inst, p.avg_entry);
            s.realized += p.realized_pnl;
            s.unrealized += p.unrealized(mark);
            s.fees += p.fees;
            s.volume += p.volume;
            s.gross_exposure += (p.qty * mark).abs();
            s.net_exposure += p.qty * mark;
        }
        s.net = s.realized + s.unrealized - s.fees;
        s
    }

    pub fn sample_equity(&mut self, market: &MarketState, max: usize) {
        let net = self.summary(market).net;
        let eq = (self.starting_cash + net).to_f64().unwrap_or(0.0);
        self.equity_curve.push_back((tw_core::now_ms(), eq));
        while self.equity_curve.len() > max.max(2) {
            self.equity_curve.pop_front();
        }
    }
}
