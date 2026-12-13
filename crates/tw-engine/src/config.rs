use crate::alerts::AlertRule;
use crate::risk::RiskLimits;
use crate::strategy::StrategyConfig;
use anyhow::{Context, Result};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tw_core::{ExchangeId, Instrument};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Simulated fills against live books. Default.
    #[default]
    Paper,
    /// Real orders on real venues. Needs `mode = "live"` in config AND `--live` on the CLI.
    Live,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketConfig {
    pub exchange: ExchangeId,
    pub instruments: Vec<Instrument>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PaperConfig {
    pub maker_fee_bps: Decimal,
    pub taker_fee_bps: Decimal,
    /// Starting cash (quote currency) for equity accounting.
    pub starting_cash: Decimal,
    /// Fraction of each print through our price that we assume we get (queue model).
    pub fill_ratio: Decimal,
}

impl Default for PaperConfig {
    fn default() -> Self {
        Self { maker_fee_bps: dec!(1), taker_fee_bps: dec!(5), starting_cash: dec!(100000), fill_ratio: dec!(1) }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mode: Mode,
    /// Route live orders to venue testnets / demo trading where available.
    pub testnet: bool,
    pub markets: Vec<MarketConfig>,
    pub risk: RiskLimits,
    pub paper: PaperConfig,
    pub strategies: Vec<StrategyConfig>,
    pub alerts: Vec<AlertRule>,
    /// Directory for the order/fill journal (JSONL). Empty = disabled.
    pub journal_dir: Option<PathBuf>,
    /// Record all market events to this JSONL file.
    pub record_path: Option<PathBuf>,
    /// Trade-history and chart buffer sizes.
    pub trade_history: usize,
    pub chart_points: usize,
    /// Taker fee assumption (bps) used by arbitrage math for live venues.
    pub taker_fee_bps: Decimal,
}

impl Default for Config {
    fn default() -> Self {
        let btc_usdt = vec![Instrument::spot("BTC", "USDT"), Instrument::spot("ETH", "USDT"), Instrument::spot("SOL", "USDT")];
        let btc_usd = vec![Instrument::spot("BTC", "USD"), Instrument::spot("ETH", "USD"), Instrument::spot("SOL", "USD")];
        let perps = vec![Instrument::perp("BTC", "USDT"), Instrument::perp("ETH", "USDT")];
        let m = |e, i: &Vec<Instrument>| MarketConfig { exchange: e, instruments: i.clone() };
        Self {
            mode: Mode::Paper,
            testnet: false,
            markets: vec![
                m(ExchangeId::Binance, &btc_usdt),
                m(ExchangeId::Okx, &btc_usdt),
                m(ExchangeId::Bybit, &btc_usdt),
                m(ExchangeId::Kucoin, &btc_usdt),
                m(ExchangeId::Gateio, &btc_usdt),
                m(ExchangeId::Bitget, &btc_usdt),
                m(ExchangeId::Htx, &btc_usdt),
                m(ExchangeId::Coinbase, &btc_usd),
                m(ExchangeId::Kraken, &btc_usd),
                m(ExchangeId::Bitstamp, &btc_usd),
                m(ExchangeId::Gemini, &btc_usd),
                m(ExchangeId::Bitfinex, &btc_usd),
                m(ExchangeId::CryptoCom, &btc_usd),
                m(ExchangeId::BinanceUsdm, &perps),
                m(ExchangeId::Hyperliquid, &vec![Instrument::perp("BTC", "USD"), Instrument::perp("ETH", "USD")]),
                m(ExchangeId::Deribit, &vec![Instrument::perp("BTC", "USD"), Instrument::perp("ETH", "USD")]),
            ],
            risk: RiskLimits::default(),
            paper: PaperConfig::default(),
            strategies: vec![],
            alerts: vec![],
            journal_dir: None,
            record_path: None,
            trade_history: 200,
            chart_points: 900,
            taker_fee_bps: dec!(10),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let s = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let c: Config = toml::from_str(&s).with_context(|| format!("parsing {}", path.display()))?;
        c.validate()?;
        Ok(c)
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }

    pub fn validate(&self) -> Result<()> {
        if self.paper.fill_ratio < Decimal::ZERO || self.paper.fill_ratio > Decimal::ONE {
            anyhow::bail!("paper.fill_ratio must be between 0 and 1 (got {})", self.paper.fill_ratio);
        }
        for m in &self.markets {
            for i in &m.instruments {
                if !tw_exchanges::supports_kind(m.exchange, i.kind) {
                    anyhow::bail!("{} does not list {:?} instruments ({i})", m.exchange, i.kind);
                }
            }
        }
        Ok(())
    }

    pub fn all_markets(&self) -> Vec<(ExchangeId, Instrument)> {
        self.markets.iter().flat_map(|m| m.instruments.iter().map(|i| (m.exchange, i.clone()))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_round_trips_through_toml() {
        let c = Config::default();
        c.validate().unwrap();
        let s = c.to_toml().unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(back.markets.len(), c.markets.len());
        assert_eq!(back.mode, Mode::Paper);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn rejects_unsupported_kind() {
        let mut c = Config::default();
        c.markets = vec![MarketConfig { exchange: ExchangeId::Coinbase, instruments: vec![Instrument::perp("BTC", "USD")] }];
        assert!(c.validate().is_err());
    }
}
