//! Shared engine state that UIs read.

use crate::alerts::AlertEngine;
use crate::config::{Config, Mode};
use crate::market::MarketState;
use crate::portfolio::Portfolio;
use std::collections::{BTreeMap, VecDeque};
use tw_core::{ClientOrderId, ExchangeId, Order};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    Trade,
    Alert,
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub ts_ms: i64,
    pub level: LogLevel,
    pub msg: String,
}

#[derive(Debug, Clone)]
pub struct StrategyInfo {
    pub id: String,
    pub kind: String,
    pub enabled: bool,
    pub status: String,
}

#[derive(Debug)]
pub struct EngineState {
    pub mode: Mode,
    pub testnet: bool,
    pub started_ms: i64,
    pub market: MarketState,
    pub portfolio: Portfolio,
    pub orders: BTreeMap<ClientOrderId, Order>,
    pub kill_switch: bool,
    pub logs: VecDeque<LogEntry>,
    pub strategies: Vec<StrategyInfo>,
    pub alerts: AlertEngine,
    pub live_venues: Vec<ExchangeId>,
    pub taker_fee_bps: rust_decimal::Decimal,
    pub chart_points: usize,
    pub recording: bool,
}

impl EngineState {
    pub fn new(cfg: &Config) -> Self {
        let mut market = MarketState::new(cfg.trade_history, cfg.chart_points);
        for (ex, i) in cfg.all_markets() {
            market.register(ex, &i);
        }
        Self {
            mode: cfg.mode,
            testnet: cfg.testnet,
            started_ms: tw_core::now_ms(),
            market,
            portfolio: Portfolio::new(cfg.paper.starting_cash),
            orders: BTreeMap::new(),
            kill_switch: false,
            logs: VecDeque::new(),
            strategies: vec![],
            alerts: AlertEngine::new(cfg.alerts.clone()),
            live_venues: vec![],
            taker_fee_bps: cfg.taker_fee_bps,
            chart_points: cfg.chart_points,
            recording: cfg.record_path.is_some(),
        }
    }

    pub fn log(&mut self, level: LogLevel, msg: impl Into<String>) {
        let msg = msg.into();
        match level {
            LogLevel::Error => tracing::error!("{msg}"),
            LogLevel::Warn | LogLevel::Alert => tracing::warn!("{msg}"),
            _ => tracing::info!("{msg}"),
        }
        self.logs.push_front(LogEntry { ts_ms: tw_core::now_ms(), level, msg });
        self.logs.truncate(2000);
    }

    pub fn open_orders(&self) -> impl Iterator<Item = &Order> {
        self.orders.values().filter(|o| o.status.is_open())
    }

    /// Is this venue trading for real in this session?
    pub fn is_live(&self, ex: ExchangeId) -> bool {
        self.mode == Mode::Live && self.live_venues.contains(&ex)
    }
}
