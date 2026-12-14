//! Tradewind engine: market-data hub, order management, paper exchange,
//! pre-trade risk, portfolio/PnL, strategies, smart routing, alerts,
//! journaling and record/replay.

pub mod alerts;
pub mod config;
pub mod engine;
pub mod journal;
pub mod market;
pub mod oms;
pub mod paper;
pub mod portfolio;
pub mod replay;
pub mod risk;
pub mod sor;
pub mod state;
pub mod strategy;

pub use config::{Config, Mode};
pub use engine::{Command, Engine, EngineHandle};
pub use state::{EngineState, LogEntry, LogLevel};
