//! Pre-trade risk checks. Every order — manual or strategy — passes here.

use crate::state::EngineState;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use tw_core::{OrderRequest, OrderType, Side};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RiskLimits {
    /// Max notional (quote) for a single order.
    pub max_order_notional: Decimal,
    /// Max absolute position notional per venue/instrument after the order fills.
    pub max_position_notional: Decimal,
    /// Max simultaneously open orders across all venues.
    pub max_open_orders: usize,
    /// Reject limit prices further than this from mid (percent).
    pub price_band_pct: Decimal,
    /// Max orders submitted per rolling second.
    pub max_orders_per_sec: usize,
    /// Trip the kill switch when session net PnL falls below -this.
    pub max_session_loss: Decimal,
    /// Require a live mid before accepting market orders.
    pub require_market_data: bool,
}

impl Default for RiskLimits {
    fn default() -> Self {
        Self {
            max_order_notional: dec!(25000),
            max_position_notional: dec!(100000),
            max_open_orders: 200,
            price_band_pct: dec!(5),
            max_orders_per_sec: 20,
            max_session_loss: dec!(5000),
            require_market_data: true,
        }
    }
}

#[derive(Debug, Default)]
pub struct RiskManager {
    pub limits: RiskLimits,
    recent: VecDeque<i64>,
}

impl RiskManager {
    pub fn new(limits: RiskLimits) -> Self {
        Self { limits, recent: VecDeque::new() }
    }

    pub fn check(&mut self, req: &OrderRequest, st: &EngineState) -> Result<(), String> {
        if st.kill_switch {
            return Err("kill switch engaged".into());
        }
        req.validate().map_err(|e| e.to_string())?;
        let l = &self.limits;
        let md = st.market.get(req.exchange, &req.instrument);
        let mid = md.and_then(|m| m.mid());
        if mid.is_none() && (l.require_market_data && req.order_type == OrderType::Market) {
            return Err(format!("no market data for {} {}", req.exchange, req.instrument));
        }
        let ref_px = req
            .price
            .or(match req.side {
                Side::Buy => md.and_then(|m| m.ask()),
                Side::Sell => md.and_then(|m| m.bid()),
            })
            .or(mid);
        let Some(px) = ref_px else { return Err("no reference price".into()) };
        let notional = px * req.qty;
        if notional > l.max_order_notional {
            return Err(format!("order notional {} > limit {}", notional.round_dp(2), l.max_order_notional));
        }
        if let (Some(p), Some(m)) = (req.price, mid) {
            if !m.is_zero() {
                let dev = ((p - m) / m * Decimal::ONE_HUNDRED).abs();
                if dev > l.price_band_pct {
                    return Err(format!("price {p} is {}% from mid {m} (band {}%)", dev.round_dp(2), l.price_band_pct));
                }
            }
        }
        let pos = st.portfolio.position(req.exchange, &req.instrument).map(|p| p.qty).unwrap_or_default();
        let after = pos + req.qty * req.side.sign();
        if !req.reduce_only && (after * px).abs() > l.max_position_notional && after.abs() > pos.abs() {
            return Err(format!("position would be {} (> {} notional)", after, l.max_position_notional));
        }
        if req.reduce_only && after.abs() > pos.abs() {
            return Err("reduce-only order would increase position".into());
        }
        let open = st.orders.values().filter(|o| o.status.is_open()).count();
        if open >= l.max_open_orders {
            return Err(format!("{open} open orders (limit {})", l.max_open_orders));
        }
        let now = tw_core::now_ms();
        while self.recent.front().map(|t| now - t > 1000).unwrap_or(false) {
            self.recent.pop_front();
        }
        if self.recent.len() >= l.max_orders_per_sec {
            return Err("order rate limit".into());
        }
        self.recent.push_back(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tw_core::{BookUpdate, BookUpdateKind, ExchangeId, Instrument, Level, MarketEvent};

    fn state() -> EngineState {
        let mut s = EngineState::new(&crate::Config::default());
        s.market.apply(&MarketEvent::Book {
            exchange: ExchangeId::Binance,
            instrument: Instrument::spot("BTC", "USDT"),
            update: BookUpdate {
                kind: BookUpdateKind::Snapshot,
                bids: vec![Level::new(dec!(100), dec!(5))],
                asks: vec![Level::new(dec!(101), dec!(5))],
                seq: None,
                ts_ms: 0,
            },
        });
        s
    }

    fn req(qty: Decimal, px: Decimal) -> OrderRequest {
        OrderRequest::limit(ExchangeId::Binance, Instrument::spot("BTC", "USDT"), Side::Buy, qty, px)
    }

    #[test]
    fn limits() {
        let mut s = state();
        let mut r = RiskManager::new(RiskLimits { max_order_notional: dec!(1000), max_orders_per_sec: 2, ..Default::default() });
        assert!(r.check(&req(dec!(1), dec!(100)), &s).is_ok());
        assert!(r.check(&req(dec!(20), dec!(100)), &s).unwrap_err().contains("notional"));
        assert!(r.check(&req(dec!(1), dec!(150)), &s).unwrap_err().contains("from mid"));
        assert!(r.check(&req(dec!(1), dec!(100)), &s).is_ok());
        assert!(r.check(&req(dec!(1), dec!(100)), &s).unwrap_err().contains("rate"));
        s.kill_switch = true;
        assert!(r.check(&req(dec!(1), dec!(100)), &s).unwrap_err().contains("kill"));
        let mut m = OrderRequest::market(ExchangeId::Okx, Instrument::spot("BTC", "USDT"), Side::Buy, dec!(1));
        s.kill_switch = false;
        let mut r2 = RiskManager::new(RiskLimits::default());
        assert!(r2.check(&m, &s).unwrap_err().contains("no market data"));
        m.reduce_only = true;
        m.exchange = ExchangeId::Binance;
        assert!(r2.check(&m, &s).unwrap_err().contains("reduce-only"));
    }
}
