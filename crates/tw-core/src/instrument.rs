use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Every venue Tradewind can talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExchangeId {
    Binance,
    BinanceUsdm,
    Coinbase,
    Kraken,
    Bitstamp,
    Bybit,
    Okx,
    Bitfinex,
    Kucoin,
    Gateio,
    Gemini,
    Htx,
    Bitget,
    CryptoCom,
    Deribit,
    Hyperliquid,
    Bitmex,
}

impl ExchangeId {
    pub const ALL: [ExchangeId; 17] = [
        ExchangeId::Binance,
        ExchangeId::BinanceUsdm,
        ExchangeId::Coinbase,
        ExchangeId::Kraken,
        ExchangeId::Bitstamp,
        ExchangeId::Bybit,
        ExchangeId::Okx,
        ExchangeId::Bitfinex,
        ExchangeId::Kucoin,
        ExchangeId::Gateio,
        ExchangeId::Gemini,
        ExchangeId::Htx,
        ExchangeId::Bitget,
        ExchangeId::CryptoCom,
        ExchangeId::Deribit,
        ExchangeId::Hyperliquid,
        ExchangeId::Bitmex,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            ExchangeId::Binance => "binance",
            ExchangeId::BinanceUsdm => "binance_usdm",
            ExchangeId::Coinbase => "coinbase",
            ExchangeId::Kraken => "kraken",
            ExchangeId::Bitstamp => "bitstamp",
            ExchangeId::Bybit => "bybit",
            ExchangeId::Okx => "okx",
            ExchangeId::Bitfinex => "bitfinex",
            ExchangeId::Kucoin => "kucoin",
            ExchangeId::Gateio => "gateio",
            ExchangeId::Gemini => "gemini",
            ExchangeId::Htx => "htx",
            ExchangeId::Bitget => "bitget",
            ExchangeId::CryptoCom => "crypto_com",
            ExchangeId::Deribit => "deribit",
            ExchangeId::Hyperliquid => "hyperliquid",
            ExchangeId::Bitmex => "bitmex",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            ExchangeId::Binance => "Binance",
            ExchangeId::BinanceUsdm => "Binance USD-M",
            ExchangeId::Coinbase => "Coinbase",
            ExchangeId::Kraken => "Kraken",
            ExchangeId::Bitstamp => "Bitstamp",
            ExchangeId::Bybit => "Bybit",
            ExchangeId::Okx => "OKX",
            ExchangeId::Bitfinex => "Bitfinex",
            ExchangeId::Kucoin => "KuCoin",
            ExchangeId::Gateio => "Gate",
            ExchangeId::Gemini => "Gemini",
            ExchangeId::Htx => "HTX",
            ExchangeId::Bitget => "Bitget",
            ExchangeId::CryptoCom => "Crypto.com",
            ExchangeId::Deribit => "Deribit",
            ExchangeId::Hyperliquid => "Hyperliquid",
            ExchangeId::Bitmex => "BitMEX",
        }
    }

    /// Short (<=4 char) tag for dense tables.
    pub fn short(&self) -> &'static str {
        match self {
            ExchangeId::Binance => "BNC",
            ExchangeId::BinanceUsdm => "BNCF",
            ExchangeId::Coinbase => "CB",
            ExchangeId::Kraken => "KRK",
            ExchangeId::Bitstamp => "BTS",
            ExchangeId::Bybit => "BYB",
            ExchangeId::Okx => "OKX",
            ExchangeId::Bitfinex => "BFX",
            ExchangeId::Kucoin => "KUC",
            ExchangeId::Gateio => "GATE",
            ExchangeId::Gemini => "GEM",
            ExchangeId::Htx => "HTX",
            ExchangeId::Bitget => "BGT",
            ExchangeId::CryptoCom => "CDC",
            ExchangeId::Deribit => "DRB",
            ExchangeId::Hyperliquid => "HL",
            ExchangeId::Bitmex => "BMX",
        }
    }
}

impl fmt::Display for ExchangeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ExchangeId {
    type Err = CoreError;
    fn from_str(s: &str) -> Result<Self> {
        let k = s.to_ascii_lowercase().replace(['-', '.', ' '], "_");
        ExchangeId::ALL
            .iter()
            .copied()
            .find(|e| e.as_str() == k || e.display_name().eq_ignore_ascii_case(s))
            .or(match k.as_str() {
                "gate" | "gate_io" => Some(ExchangeId::Gateio),
                "huobi" => Some(ExchangeId::Htx),
                "cryptocom" | "crypto" => Some(ExchangeId::CryptoCom),
                "binance_futures" | "binancef" => Some(ExchangeId::BinanceUsdm),
                _ => None,
            })
            .ok_or_else(|| CoreError::UnknownExchange(s.to_string()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentKind {
    #[default]
    Spot,
    /// Linear perpetual swap.
    Perp,
}

/// Venue-neutral instrument. `BTC/USDT` is spot, `BTC/USDT:PERP` is a linear perpetual.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Instrument {
    pub base: String,
    pub quote: String,
    #[serde(default)]
    pub kind: InstrumentKind,
}

impl Instrument {
    pub fn spot(base: &str, quote: &str) -> Self {
        Self { base: base.to_ascii_uppercase(), quote: quote.to_ascii_uppercase(), kind: InstrumentKind::Spot }
    }
    pub fn perp(base: &str, quote: &str) -> Self {
        Self { base: base.to_ascii_uppercase(), quote: quote.to_ascii_uppercase(), kind: InstrumentKind::Perp }
    }
    /// `BTCUSDT`
    pub fn concat(&self) -> String {
        format!("{}{}", self.base, self.quote)
    }
    /// `BTC-USDT`
    pub fn dashed(&self) -> String {
        format!("{}-{}", self.base, self.quote)
    }
    /// `BTC_USDT`
    pub fn underscored(&self) -> String {
        format!("{}_{}", self.base, self.quote)
    }
    /// `btcusdt`
    pub fn lower_concat(&self) -> String {
        self.concat().to_ascii_lowercase()
    }
}

impl fmt::Display for Instrument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            InstrumentKind::Spot => write!(f, "{}/{}", self.base, self.quote),
            InstrumentKind::Perp => write!(f, "{}/{}:PERP", self.base, self.quote),
        }
    }
}

impl FromStr for Instrument {
    type Err = CoreError;
    fn from_str(s: &str) -> Result<Self> {
        let (pair, kind) = match s.split_once(':') {
            Some((p, k)) if k.eq_ignore_ascii_case("perp") || k.eq_ignore_ascii_case("swap") => (p, InstrumentKind::Perp),
            Some(_) => return Err(CoreError::InvalidInstrument(s.to_string())),
            None => (s, InstrumentKind::Spot),
        };
        let (b, q) = pair.split_once(['/', '-', '_']).ok_or_else(|| CoreError::InvalidInstrument(s.to_string()))?;
        if b.is_empty() || q.is_empty() {
            return Err(CoreError::InvalidInstrument(s.to_string()));
        }
        Ok(Instrument { base: b.to_ascii_uppercase(), quote: q.to_ascii_uppercase(), kind })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_instrument() {
        let i: Instrument = "btc/usdt".parse().unwrap();
        assert_eq!(i, Instrument::spot("BTC", "USDT"));
        let p: Instrument = "ETH-USD:PERP".parse().unwrap();
        assert_eq!(p.kind, InstrumentKind::Perp);
        assert_eq!(p.to_string(), "ETH/USD:PERP");
        assert!("BTCUSD".parse::<Instrument>().is_err());
    }

    #[test]
    fn parse_exchange() {
        assert_eq!("OKX".parse::<ExchangeId>().unwrap(), ExchangeId::Okx);
        assert_eq!("gate.io".parse::<ExchangeId>().unwrap(), ExchangeId::Gateio);
        assert_eq!("Crypto.com".parse::<ExchangeId>().unwrap(), ExchangeId::CryptoCom);
        assert!("nope".parse::<ExchangeId>().is_err());
    }
}
