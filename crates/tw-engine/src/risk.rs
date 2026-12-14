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
        let net = st.portfolio.summary(&st.market).net;
        if net < -l.max_session_loss && !req.reduce_only {
            return Err(format!("session loss {} beyond limit {}", net.round_dp(2), l.max_session_loss));
        }
        let md = st.market.get(req.exchange, &req.instrument);
        // Executable reference only: live bid and ask. A last-trade fallback (kept for
        // display) must not make a disconnected venue look tradable.
        let mid = md.and_then(|m| Some((m.bid()? + m.ask()?) / Decimal::TWO));
        if mid.is_none() && l.require_market_data {
            return Err(format!("no market data for {} {}", req.exchange, req.instrument));
        }
        // Market orders: notional of the depth they would actually sweep.
        let ref_px = match (req.order_type, md) {
            (OrderType::Market, Some(m)) => {
                let (filled, vwap) = m.book.sweep(req.side, req.qty);
                let worst = match req.side {
                    Side::Buy => m.book.asks(500).last().map(|l| l.price),
                    Side::Sell => m.book.bids(500).last().map(|l| l.price),
                };
                // Thin book: value the unswept remainder at the worst visible level.
                match (vwap, worst) {
                    (Some(v), Some(w)) if filled < req.qty => Some((v * filled + w * (req.qty - filled)) / req.qty),
                    (Some(v), _) => Some(v),
                    _ => mid,
                }
            }
            _ => req.price.or(mid),
        };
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
        if req.reduce_only {
            // Must oppose the position and not exceed it (closing exactly is fine).
            let opposes = (pos > Decimal::ZERO && req.side == Side::Sell) || (pos < Decimal::ZERO && req.side == Side::Buy);
            // Closing quantity already working on the same side reserves part of the position.
            let reserved: Decimal = st
                .open_orders()
                .filter(|o| {
                    o.request.reduce_only
                        && o.request.exchange == req.exchange
                        && o.request.instrument == req.instrument
                        && o.request.side == req.side
                })
                .map(|o| o.remaining())
                .sum();
            if !opposes || req.qty + reserved > pos.abs() {
                return Err(format!("reduce-only {} {} would not reduce position {pos}", req.side, req.qty));
            }
        } else {
            // Worst case in this order's direction: filled position plus every working
            // order on the same side, as if they all fill first.
            let working: Decimal = st
                .open_orders()
                .filter(|o| o.request.exchange == req.exchange && o.request.instrument == req.instrument && o.request.side == req.side)
                .map(|o| o.remaining())
                .sum();
            let worst = pos + (working + req.qty) * req.side.sign();
            if (worst * px).abs() > l.max_position_notional && worst.abs() > pos.abs() {
                return Err(format!("position could reach {} with working orders (> {} notional)", worst, l.max_position_notional));
            }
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

    fn long_one(s: &mut EngineState) {
        s.portfolio.apply_fill(&tw_core::Fill {
            client_id: "f".into(),
            exchange: ExchangeId::Binance,
            instrument: Instrument::spot("BTC", "USDT"),
            side: Side::Buy,
            price: dec!(100),
            qty: dec!(1),
            fee: dec!(0),
            liquidity: tw_core::Liquidity::Taker,
            ts_ms: 0,
            trade_id: None,
        });
    }

    #[test]
    fn reduce_only_cannot_flip() {
        let mut s = state();
        long_one(&mut s);
        let mut r = RiskManager::new(RiskLimits::default());
        let mut sell = |q| {
            let mut o = OrderRequest::market(ExchangeId::Binance, Instrument::spot("BTC", "USDT"), Side::Sell, q);
            o.reduce_only = true;
            r.check(&o, &s)
        };
        assert!(sell(dec!(1.5)).is_err());
        assert!(sell(dec!(1)).is_ok());
        assert!(sell(dec!(0.4)).is_ok());
    }

    #[test]
    fn working_orders_count_toward_position_limit() {
        let mut s = state();
        let mut r = RiskManager::new(RiskLimits { max_position_notional: dec!(150), ..Default::default() });
        let q = req(dec!(1), dec!(100));
        assert!(r.check(&q, &s).is_ok());
        s.orders.insert("w1".into(), tw_core::Order::new("w1".into(), q.clone(), true));
        assert!(r.check(&q, &s).unwrap_err().contains("working orders"));
        // the opposite side is unaffected
        let mut sell = q.clone();
        sell.side = Side::Sell;
        assert!(r.check(&sell, &s).is_ok());
    }

    #[test]
    fn market_notional_uses_sweep_and_session_loss_blocks() {
        let mut s = state();
        let mut r = RiskManager::new(RiskLimits { max_order_notional: dec!(600), ..Default::default() });
        // 5 @101 visible; 6 units values the extra one at the worst level too → 606
        let big = OrderRequest::market(ExchangeId::Binance, Instrument::spot("BTC", "USDT"), Side::Buy, dec!(6));
        assert!(r.check(&big, &s).unwrap_err().contains("notional"));
        long_one(&mut s);
        let mut r = RiskManager::new(RiskLimits { max_session_loss: dec!(0.1), ..Default::default() });
        // mark 100.5 vs entry 100 is a gain; force a loss with a fee-heavy fill
        s.portfolio.positions.values_mut().for_each(|p| p.fees = dec!(5));
        assert!(r.check(&req(dec!(0.1), dec!(100)), &s).unwrap_err().contains("session loss"));
    }
}
