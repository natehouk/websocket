use crate::book::Level;
use crate::instrument::{ExchangeId, Instrument};
use crate::order::{Balance, Fill, Order, Side};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BookUpdateKind {
    Snapshot,
    Delta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookUpdate {
    pub kind: BookUpdateKind,
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
    /// Venue sequence / update id when provided.
    pub seq: Option<u64>,
    /// Venue timestamp (ms) when provided, else local receive time.
    pub ts_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trade {
    pub exchange: ExchangeId,
    pub instrument: Instrument,
    pub price: Decimal,
    pub qty: Decimal,
    /// Aggressor side when the venue reports it.
    pub side: Option<Side>,
    pub ts_ms: i64,
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Ticker {
    pub bid: Option<Decimal>,
    pub ask: Option<Decimal>,
    pub last: Option<Decimal>,
    pub volume_24h: Option<Decimal>,
    pub change_24h_pct: Option<Decimal>,
    pub high_24h: Option<Decimal>,
    pub low_24h: Option<Decimal>,
    pub ts_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    Reconnecting,
    Disconnected,
    Error,
}

/// Normalized market data coming out of any connector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MarketEvent {
    Book {
        exchange: ExchangeId,
        instrument: Instrument,
        update: BookUpdate,
    },
    Trade(Trade),
    Ticker {
        exchange: ExchangeId,
        instrument: Instrument,
        ticker: Ticker,
    },
    Status {
        exchange: ExchangeId,
        status: ConnectionStatus,
        detail: String,
        /// Which connection this is (a venue can have several).
        #[serde(default)]
        conn: String,
        /// Instruments carried by that connection (empty = the whole venue).
        #[serde(default)]
        scope: Vec<Instrument>,
    },
}

impl MarketEvent {
    pub fn exchange(&self) -> ExchangeId {
        match self {
            MarketEvent::Book { exchange, .. } | MarketEvent::Ticker { exchange, .. } | MarketEvent::Status { exchange, .. } => *exchange,
            MarketEvent::Trade(t) => t.exchange,
        }
    }
}

/// Execution-side events from venues (or the paper exchange).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExecEvent {
    OrderUpdate(Order),
    Fill(Fill),
    Balances { exchange: ExchangeId, balances: Vec<Balance> },
}
