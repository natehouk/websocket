//! Strategy framework and built-in strategies.

pub mod arb;
pub mod ema;
pub mod mm;
pub mod twap;

use crate::state::EngineState;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tw_core::{ClientOrderId, ExchangeId, Instrument, MarketEvent, Order, OrderRequest, Side};

pub enum Action {
    Place(OrderRequest),
    /// Place every order only if all of them pass risk (e.g. both arbitrage legs).
    PlaceGroup(Vec<OrderRequest>),
    Cancel(ClientOrderId),
    /// Cancel every open order tagged with this strategy's id.
    CancelMine,
    Log(String),
}

pub trait Strategy: Send {
    fn id(&self) -> &str;
    fn kind(&self) -> &'static str;
    fn status(&self) -> String;
    fn on_market(&mut self, _st: &EngineState, _ev: &MarketEvent) -> Vec<Action> {
        vec![]
    }
    /// Called for updates to orders this strategy placed (tag == id).
    fn on_order(&mut self, _st: &EngineState, _o: &Order) -> Vec<Action> {
        vec![]
    }
    fn on_timer(&mut self, _st: &EngineState, _now_ms: i64) -> Vec<Action> {
        vec![]
    }
    /// Called when the strategy is disabled; default cancels its orders.
    fn on_stop(&mut self) -> Vec<Action> {
        vec![Action::CancelMine]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StrategyConfig {
    /// Two-sided post-only quoting around microprice with inventory skew.
    MarketMaker {
        id: String,
        exchange: ExchangeId,
        instrument: Instrument,
        half_spread_bps: Decimal,
        size: Decimal,
        max_inventory: Decimal,
        /// Requote when fair value moves more than this.
        requote_bps: Decimal,
        /// Skew quotes by this many bps per unit of inventory.
        skew_bps_per_unit: Decimal,
        #[serde(default)]
        enabled: bool,
    },
    /// Take crossed books across venues with IOC legs.
    CrossArb {
        id: String,
        instrument: Instrument,
        venues: Vec<ExchangeId>,
        min_net_bps: Decimal,
        max_size: Decimal,
        cooldown_ms: i64,
        #[serde(default)]
        enabled: bool,
    },
    /// Time-sliced execution of a parent order with marketable IOC limits.
    Twap {
        id: String,
        exchange: ExchangeId,
        instrument: Instrument,
        side: Side,
        total_qty: Decimal,
        duration_secs: i64,
        slices: u32,
        /// Max slippage through the touch for each slice.
        limit_bps: Decimal,
        #[serde(default)]
        enabled: bool,
    },
    /// Fast/slow EMA crossover on sampled mids; targets long / flat (or short for perps).
    EmaCross {
        id: String,
        exchange: ExchangeId,
        instrument: Instrument,
        fast: u32,
        slow: u32,
        sample_secs: i64,
        size: Decimal,
        #[serde(default)]
        allow_short: bool,
        #[serde(default)]
        enabled: bool,
    },
}

impl StrategyConfig {
    pub fn enabled(&self) -> bool {
        match self {
            StrategyConfig::MarketMaker { enabled, .. }
            | StrategyConfig::CrossArb { enabled, .. }
            | StrategyConfig::Twap { enabled, .. }
            | StrategyConfig::EmaCross { enabled, .. } => *enabled,
        }
    }

    pub fn build(&self) -> Box<dyn Strategy> {
        match self.clone() {
            StrategyConfig::MarketMaker {
                id,
                exchange,
                instrument,
                half_spread_bps,
                size,
                max_inventory,
                requote_bps,
                skew_bps_per_unit,
                ..
            } => Box::new(mm::MarketMaker::new(
                id,
                exchange,
                instrument,
                half_spread_bps,
                size,
                max_inventory,
                requote_bps,
                skew_bps_per_unit,
            )),
            StrategyConfig::CrossArb { id, instrument, venues, min_net_bps, max_size, cooldown_ms, .. } => {
                Box::new(arb::CrossArb::new(id, instrument, venues, min_net_bps, max_size, cooldown_ms))
            }
            StrategyConfig::Twap { id, exchange, instrument, side, total_qty, duration_secs, slices, limit_bps, .. } => {
                Box::new(twap::Twap::new(id, exchange, instrument, side, total_qty, duration_secs, slices, limit_bps))
            }
            StrategyConfig::EmaCross { id, exchange, instrument, fast, slow, sample_secs, size, allow_short, .. } => {
                Box::new(ema::EmaCross::new(id, exchange, instrument, fast, slow, sample_secs, size, allow_short))
            }
        }
    }
}

pub(crate) fn bps(x: Decimal) -> Decimal {
    x / Decimal::from(10_000)
}

fn price_dp(p: Decimal) -> u32 {
    if p >= Decimal::from(1000) {
        2
    } else if p >= Decimal::ONE {
        4
    } else {
        8
    }
}

/// Round a price to a sensible number of decimals for its magnitude.
pub(crate) fn tick_round(p: Decimal) -> Decimal {
    p.round_dp(price_dp(p))
}

/// Round up (`up = true`) or down, for limits that must not exceed a cap.
pub(crate) fn tick_round_toward(p: Decimal, up: bool) -> Decimal {
    use rust_decimal::RoundingStrategy::{AwayFromZero, ToZero};
    p.round_dp_with_strategy(price_dp(p), if up { AwayFromZero } else { ToZero })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn capped_rounding() {
        assert_eq!(tick_round_toward(dec!(1001.006), false), dec!(1001.00));
        assert_eq!(tick_round_toward(dec!(1001.001), true), dec!(1001.01));
    }
}
