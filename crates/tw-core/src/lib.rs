//! Core domain types shared by every Tradewind crate: venues, instruments,
//! orders, fills, market events and an exact-decimal L2 order book.

pub mod book;
pub mod error;
pub mod event;
pub mod instrument;
pub mod order;
pub mod util;

pub use book::{BookSide, Level, OrderBook};
pub use error::{CoreError, Result};
pub use event::{BookUpdate, BookUpdateKind, ConnectionStatus, ExecEvent, MarketEvent, Ticker, Trade};
pub use instrument::{ExchangeId, Instrument, InstrumentKind};
pub use order::{Balance, ClientOrderId, Fill, Liquidity, Order, OrderRequest, OrderStatus, OrderType, Position, Side, TimeInForce};
pub use rust_decimal::Decimal;
pub use rust_decimal_macros::dec;
pub use util::now_ms;
