use crate::instrument::{ExchangeId, Instrument};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Buy,
    Sell,
}

impl Side {
    pub fn opposite(self) -> Side {
        match self {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        }
    }
    /// +1 for buys, -1 for sells.
    pub fn sign(self) -> Decimal {
        match self {
            Side::Buy => Decimal::ONE,
            Side::Sell => Decimal::NEGATIVE_ONE,
        }
    }
    pub fn as_upper(self) -> &'static str {
        match self {
            Side::Buy => "BUY",
            Side::Sell => "SELL",
        }
    }
    pub fn as_lower(self) -> &'static str {
        match self {
            Side::Buy => "buy",
            Side::Sell => "sell",
        }
    }
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_upper())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderType {
    Market,
    Limit,
    /// Limit order that must rest (rejected if it would take liquidity).
    PostOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TimeInForce {
    #[default]
    Gtc,
    Ioc,
    Fok,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    /// Created locally, not yet acknowledged by the venue.
    PendingNew,
    New,
    PartiallyFilled,
    Filled,
    PendingCancel,
    Canceled,
    Rejected,
    Expired,
}

impl OrderStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, OrderStatus::Filled | OrderStatus::Canceled | OrderStatus::Rejected | OrderStatus::Expired)
    }
    pub fn is_open(self) -> bool {
        !self.is_terminal()
    }
}

pub type ClientOrderId = String;

/// What a strategy or a human asks the engine to do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderRequest {
    pub exchange: ExchangeId,
    pub instrument: Instrument,
    pub side: Side,
    pub order_type: OrderType,
    pub qty: Decimal,
    /// Required for limit and post-only orders.
    pub price: Option<Decimal>,
    #[serde(default)]
    pub tif: TimeInForce,
    #[serde(default)]
    pub reduce_only: bool,
    /// Free-form tag identifying who sent it (strategy id, "manual", ...).
    #[serde(default)]
    pub tag: String,
}

impl OrderRequest {
    pub fn limit(exchange: ExchangeId, instrument: Instrument, side: Side, qty: Decimal, price: Decimal) -> Self {
        Self {
            exchange,
            instrument,
            side,
            order_type: OrderType::Limit,
            qty,
            price: Some(price),
            tif: TimeInForce::Gtc,
            reduce_only: false,
            tag: String::new(),
        }
    }
    pub fn market(exchange: ExchangeId, instrument: Instrument, side: Side, qty: Decimal) -> Self {
        Self {
            exchange,
            instrument,
            side,
            order_type: OrderType::Market,
            qty,
            price: None,
            tif: TimeInForce::Ioc,
            reduce_only: false,
            tag: String::new(),
        }
    }
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = tag.into();
        self
    }
    pub fn with_tif(mut self, tif: TimeInForce) -> Self {
        self.tif = tif;
        self
    }
    pub fn post_only(mut self) -> Self {
        self.order_type = OrderType::PostOnly;
        self
    }

    pub fn validate(&self) -> crate::Result<()> {
        use crate::CoreError::InvalidOrder;
        if self.qty <= Decimal::ZERO {
            return Err(InvalidOrder("quantity must be positive".into()));
        }
        match self.order_type {
            OrderType::Limit | OrderType::PostOnly => match self.price {
                Some(p) if p > Decimal::ZERO => Ok(()),
                _ => Err(InvalidOrder("limit orders need a positive price".into())),
            },
            OrderType::Market => Ok(()),
        }
    }
}

/// The engine's view of a live or finished order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Order {
    pub client_id: ClientOrderId,
    pub venue_id: Option<String>,
    pub request: OrderRequest,
    pub status: OrderStatus,
    pub filled_qty: Decimal,
    /// Volume-weighted average fill price.
    pub avg_price: Decimal,
    pub fees: Decimal,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub reject_reason: Option<String>,
    /// True when the order lives on the paper exchange.
    pub paper: bool,
}

impl Order {
    pub fn new(client_id: ClientOrderId, request: OrderRequest, paper: bool) -> Self {
        let now = crate::now_ms();
        Self {
            client_id,
            venue_id: None,
            request,
            status: OrderStatus::PendingNew,
            filled_qty: Decimal::ZERO,
            avg_price: Decimal::ZERO,
            fees: Decimal::ZERO,
            created_ms: now,
            updated_ms: now,
            reject_reason: None,
            paper,
        }
    }

    pub fn remaining(&self) -> Decimal {
        (self.request.qty - self.filled_qty).max(Decimal::ZERO)
    }

    /// Apply a fill: updates filled qty, VWAP, fees and status.
    pub fn apply_fill(&mut self, fill: &Fill) {
        let new_filled = self.filled_qty + fill.qty;
        if new_filled > Decimal::ZERO {
            self.avg_price = (self.avg_price * self.filled_qty + fill.price * fill.qty) / new_filled;
        }
        self.filled_qty = new_filled;
        self.fees += fill.fee;
        self.updated_ms = fill.ts_ms;
        self.status = if self.remaining().is_zero() { OrderStatus::Filled } else { OrderStatus::PartiallyFilled };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Liquidity {
    Maker,
    Taker,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub client_id: ClientOrderId,
    pub exchange: ExchangeId,
    pub instrument: Instrument,
    pub side: Side,
    pub price: Decimal,
    pub qty: Decimal,
    /// Fee in quote currency (negative = rebate).
    pub fee: Decimal,
    pub liquidity: Liquidity,
    pub ts_ms: i64,
    pub trade_id: Option<String>,
}

impl Fill {
    pub fn notional(&self) -> Decimal {
        self.price * self.qty
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Balance {
    pub exchange: ExchangeId,
    pub asset: String,
    pub free: Decimal,
    pub locked: Decimal,
}

impl Balance {
    pub fn total(&self) -> Decimal {
        self.free + self.locked
    }
}

/// Net position in one instrument on one venue, with average-cost PnL accounting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub exchange: ExchangeId,
    pub instrument: Instrument,
    /// Signed base quantity (positive = long).
    pub qty: Decimal,
    pub avg_entry: Decimal,
    pub realized_pnl: Decimal,
    pub fees: Decimal,
    pub volume: Decimal,
}

impl Position {
    pub fn flat(exchange: ExchangeId, instrument: Instrument) -> Self {
        Self {
            exchange,
            instrument,
            qty: Decimal::ZERO,
            avg_entry: Decimal::ZERO,
            realized_pnl: Decimal::ZERO,
            fees: Decimal::ZERO,
            volume: Decimal::ZERO,
        }
    }

    pub fn apply_fill(&mut self, fill: &Fill) {
        let signed = fill.qty * fill.side.sign();
        self.fees += fill.fee;
        self.volume += fill.notional();
        let same_dir = self.qty.is_zero() || (self.qty.is_sign_positive() == signed.is_sign_positive());
        if same_dir {
            let new_qty = self.qty + signed;
            self.avg_entry = (self.avg_entry * self.qty.abs() + fill.price * fill.qty) / new_qty.abs();
            self.qty = new_qty;
        } else {
            let closing = fill.qty.min(self.qty.abs());
            let dir = if self.qty.is_sign_positive() { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
            self.realized_pnl += (fill.price - self.avg_entry) * closing * dir;
            let new_qty = self.qty + signed;
            if new_qty.is_zero() {
                self.avg_entry = Decimal::ZERO;
            } else if new_qty.is_sign_positive() != self.qty.is_sign_positive() {
                // Flipped through zero: the remainder opens at the fill price.
                self.avg_entry = fill.price;
            }
            self.qty = new_qty;
        }
    }

    pub fn unrealized(&self, mark: Decimal) -> Decimal {
        if self.qty.is_zero() {
            Decimal::ZERO
        } else {
            (mark - self.avg_entry) * self.qty
        }
    }

    pub fn net_pnl(&self, mark: Decimal) -> Decimal {
        self.realized_pnl + self.unrealized(mark) - self.fees
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn fill(side: Side, px: Decimal, q: Decimal) -> Fill {
        Fill {
            client_id: "x".into(),
            exchange: ExchangeId::Binance,
            instrument: Instrument::spot("BTC", "USDT"),
            side,
            price: px,
            qty: q,
            fee: dec!(0),
            liquidity: Liquidity::Taker,
            ts_ms: 0,
            trade_id: None,
        }
    }

    #[test]
    fn position_round_trip_and_flip() {
        let mut p = Position::flat(ExchangeId::Binance, Instrument::spot("BTC", "USDT"));
        p.apply_fill(&fill(Side::Buy, dec!(100), dec!(2)));
        p.apply_fill(&fill(Side::Buy, dec!(110), dec!(2)));
        assert_eq!(p.avg_entry, dec!(105));
        p.apply_fill(&fill(Side::Sell, dec!(120), dec!(1)));
        assert_eq!(p.realized_pnl, dec!(15));
        assert_eq!(p.qty, dec!(3));
        // flip short
        p.apply_fill(&fill(Side::Sell, dec!(100), dec!(5)));
        assert_eq!(p.realized_pnl, dec!(0)); // 15 + (100-105)*3
        assert_eq!(p.qty, dec!(-2));
        assert_eq!(p.avg_entry, dec!(100));
        assert_eq!(p.unrealized(dec!(90)), dec!(20));
    }

    #[test]
    fn order_fill_vwap() {
        let req = OrderRequest::limit(ExchangeId::Kraken, Instrument::spot("ETH", "USD"), Side::Buy, dec!(3), dec!(10));
        let mut o = Order::new("c1".into(), req, true);
        o.apply_fill(&fill(Side::Buy, dec!(10), dec!(1)));
        assert_eq!(o.status, OrderStatus::PartiallyFilled);
        o.apply_fill(&fill(Side::Buy, dec!(13), dec!(2)));
        assert_eq!(o.avg_price, dec!(12));
        assert_eq!(o.status, OrderStatus::Filled);
    }

    #[test]
    fn validation() {
        let mut r = OrderRequest::limit(ExchangeId::Okx, Instrument::spot("A", "B"), Side::Buy, dec!(1), dec!(1));
        assert!(r.validate().is_ok());
        r.price = None;
        assert!(r.validate().is_err());
        r.order_type = OrderType::Market;
        assert!(r.validate().is_ok());
        r.qty = dec!(0);
        assert!(r.validate().is_err());
    }
}
