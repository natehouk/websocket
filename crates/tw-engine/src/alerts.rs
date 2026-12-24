//! Price / spread / connectivity alerts.

use crate::market::MarketState;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tw_core::{ConnectionStatus, ExchangeId, Instrument};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AlertRule {
    PriceAbove {
        exchange: ExchangeId,
        instrument: Instrument,
        price: Decimal,
    },
    PriceBelow {
        exchange: ExchangeId,
        instrument: Instrument,
        price: Decimal,
    },
    SpreadAboveBps {
        exchange: ExchangeId,
        instrument: Instrument,
        bps: Decimal,
    },
    /// Cross-venue net arbitrage edge above this many bps.
    ArbAboveBps {
        bps: Decimal,
    },
    VenueDown {
        exchange: ExchangeId,
    },
}

#[derive(Debug, Default)]
pub struct AlertEngine {
    pub rules: Vec<AlertRule>,
    /// Whether each rule is currently firing (edge-triggered notifications).
    active: Vec<bool>,
}

impl AlertEngine {
    pub fn new(rules: Vec<AlertRule>) -> Self {
        let n = rules.len();
        Self { rules, active: vec![false; n] }
    }

    pub fn add(&mut self, r: AlertRule) {
        self.rules.push(r);
        self.active.push(false);
    }

    pub fn is_active(&self, i: usize) -> bool {
        self.active.get(i).copied().unwrap_or(false)
    }

    /// Returns messages for rules that just started firing.
    pub fn evaluate(&mut self, m: &MarketState, taker_fee_bps: Decimal) -> Vec<String> {
        let mut out = vec![];
        let mut best_arb: Option<Decimal> = None;
        for (idx, r) in self.rules.iter().enumerate() {
            let (firing, msg) = match r {
                AlertRule::PriceAbove { exchange, instrument, price } => {
                    let last = m.get(*exchange, instrument).and_then(|d| d.last().or(d.mid()));
                    (last.map(|l| l > *price).unwrap_or(false), format!("{exchange} {instrument} above {price} ({})", fmt(last)))
                }
                AlertRule::PriceBelow { exchange, instrument, price } => {
                    let last = m.get(*exchange, instrument).and_then(|d| d.last().or(d.mid()));
                    (last.map(|l| l < *price).unwrap_or(false), format!("{exchange} {instrument} below {price} ({})", fmt(last)))
                }
                AlertRule::SpreadAboveBps { exchange, instrument, bps } => {
                    let s = m.get(*exchange, instrument).and_then(|d| d.spread_bps());
                    (
                        s.map(|s| s > *bps).unwrap_or(false),
                        format!("{exchange} {instrument} spread {} bps > {bps}", fmt(s.map(|x| x.round_dp(2)))),
                    )
                }
                AlertRule::ArbAboveBps { bps } => {
                    let b = *best_arb.get_or_insert_with(|| m.arbs(taker_fee_bps).first().map(|a| a.net_bps).unwrap_or(Decimal::MIN));
                    (b > *bps, format!("cross-venue arb {b} bps net > {bps}"))
                }
                AlertRule::VenueDown { exchange } => {
                    let down = m.venues.get(exchange).map(|v| v.status != ConnectionStatus::Connected).unwrap_or(true);
                    (down, format!("{exchange} disconnected"))
                }
            };
            if firing && !self.active[idx] {
                out.push(msg);
            }
            self.active[idx] = firing;
        }
        out
    }
}

fn fmt(d: Option<Decimal>) -> String {
    d.map(|x| x.to_string()).unwrap_or_else(|| "-".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use tw_core::{MarketEvent, Trade};

    #[test]
    fn edge_triggered() {
        let i = Instrument::spot("BTC", "USD");
        let mut m = MarketState::new(5, 5);
        let mut a = AlertEngine::new(vec![AlertRule::PriceAbove { exchange: ExchangeId::Kraken, instrument: i.clone(), price: dec!(100) }]);
        let tr = |p| {
            MarketEvent::Trade(Trade {
                exchange: ExchangeId::Kraken,
                instrument: i.clone(),
                price: p,
                qty: dec!(1),
                side: None,
                ts_ms: 0,
                id: None,
            })
        };
        m.apply(&tr(dec!(99)));
        assert!(a.evaluate(&m, dec!(0)).is_empty());
        m.apply(&tr(dec!(101)));
        assert_eq!(a.evaluate(&m, dec!(0)).len(), 1);
        assert!(a.evaluate(&m, dec!(0)).is_empty());
        assert!(a.is_active(0));
    }
}
