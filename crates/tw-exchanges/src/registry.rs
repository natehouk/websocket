//! Factories: which protocols serve which venue, and which venues can trade.

use crate::exec::{self, ExecutionClient};
use crate::md;
use crate::ws::{run_feed, FeedHandle};
use crate::Credentials;
use std::sync::{Arc, Once};
use tokio::sync::{mpsc, watch};
use tw_core::{ExchangeId, Instrument, InstrumentKind, MarketEvent};

/// Install the process-wide rustls crypto provider (aws-lc-rs). Idempotent.
pub fn ensure_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

/// Does this venue list the instrument kind at all?
pub fn supports_kind(ex: ExchangeId, kind: InstrumentKind) -> bool {
    use ExchangeId::*;
    match kind {
        InstrumentKind::Spot => !matches!(ex, BinanceUsdm | Hyperliquid | Deribit),
        InstrumentKind::Perp => matches!(ex, BinanceUsdm | Bybit | Okx | Bitget | CryptoCom | Deribit | Hyperliquid),
    }
}

/// Spawn every connection needed to stream `instruments` from `ex`.
pub fn market_data_protocols(
    ex: ExchangeId,
    instruments: &[Instrument],
    tx: mpsc::Sender<MarketEvent>,
    shutdown: watch::Receiver<bool>,
) -> Vec<FeedHandle> {
    ensure_crypto_provider();
    let spot: Vec<Instrument> = instruments.iter().filter(|i| i.kind == InstrumentKind::Spot).cloned().collect();
    let perp: Vec<Instrument> = instruments.iter().filter(|i| i.kind == InstrumentKind::Perp).cloned().collect();
    let all: Vec<Instrument> = instruments.iter().filter(|i| supports_kind(ex, i.kind)).cloned().collect();
    let mut h = vec![];
    macro_rules! spawn {
        ($p:expr, $scope:expr) => {
            h.push(run_feed($p, $scope.to_vec(), tx.clone(), shutdown.clone()))
        };
    }
    if all.is_empty() {
        return h;
    }
    match ex {
        ExchangeId::Binance => spawn!(md::binance::Binance::spot(&spot), spot),
        ExchangeId::BinanceUsdm => {
            spawn!(md::binance::Binance::usdm(&perp, md::binance::UsdmRoute::Public), perp);
            spawn!(md::binance::Binance::usdm(&perp, md::binance::UsdmRoute::Market), perp);
        }
        ExchangeId::Coinbase => spawn!(md::coinbase::Coinbase::new(&spot), spot),
        ExchangeId::Kraken => spawn!(md::kraken::Kraken::new(&spot), spot),
        ExchangeId::Bitstamp => spawn!(md::bitstamp::Bitstamp::new(&spot), spot),
        ExchangeId::Bybit => {
            if !spot.is_empty() {
                spawn!(md::bybit::Bybit::new(InstrumentKind::Spot, &spot), spot);
            }
            if !perp.is_empty() {
                spawn!(md::bybit::Bybit::new(InstrumentKind::Perp, &perp), perp);
            }
        }
        ExchangeId::Okx => spawn!(md::okx::Okx::new(&all), all),
        ExchangeId::Bitfinex => {
            for chunk in spot.chunks(8) {
                spawn!(md::bitfinex::Bitfinex::new(chunk), chunk);
            }
        }
        ExchangeId::Kucoin => spawn!(md::kucoin::Kucoin::new(&spot), spot),
        ExchangeId::Gateio => spawn!(md::gateio::Gateio::new(&spot), spot),
        ExchangeId::Gemini => spawn!(md::gemini::Gemini::new(&spot), spot),
        ExchangeId::Htx => spawn!(md::htx::Htx::new(&spot), spot),
        ExchangeId::Bitget => spawn!(md::bitget::Bitget::new(&all), all),
        ExchangeId::CryptoCom => spawn!(md::cryptocom::CryptoCom::new(&all), all),
        ExchangeId::Deribit => spawn!(md::deribit::Deribit::new(&perp), perp),
        ExchangeId::Hyperliquid => spawn!(md::hyperliquid::Hyperliquid::new(&perp), perp),
    }
    h
}

/// Venues with a live execution client.
pub fn supports_execution(ex: ExchangeId) -> bool {
    use ExchangeId::*;
    matches!(ex, Binance | BinanceUsdm | Bybit | Okx | Kraken | Coinbase | Bitget | Kucoin)
}

/// Venues whose execution client can target a test environment.
pub fn has_testnet(ex: ExchangeId) -> bool {
    matches!(ex, ExchangeId::Binance | ExchangeId::BinanceUsdm | ExchangeId::Bybit | ExchangeId::Okx)
}

/// Build a live execution client when the venue supports it and credentials exist.
/// `testnet` routes Binance/Bybit to their testnets and OKX to demo trading.
pub fn execution_client(ex: ExchangeId, creds: Credentials, testnet: bool) -> Option<Arc<dyn ExecutionClient>> {
    ensure_crypto_provider();
    // These venues have no test environment wired up: never let a "testnet"
    // session send their orders to production.
    if testnet && !has_testnet(ex) {
        return None;
    }
    Some(match ex {
        ExchangeId::Binance => Arc::new(exec::binance::BinanceExec::new(creds, false, testnet)),
        ExchangeId::BinanceUsdm => Arc::new(exec::binance::BinanceExec::new(creds, true, testnet)),
        ExchangeId::Bybit => Arc::new(exec::bybit::BybitExec::new(creds, testnet)),
        ExchangeId::Okx => Arc::new(exec::okx::OkxExec::new(creds, testnet)),
        ExchangeId::Kraken => Arc::new(exec::kraken::KrakenExec::new(creds)),
        ExchangeId::Coinbase => Arc::new(exec::coinbase::CoinbaseExec::new(creds)),
        ExchangeId::Bitget => Arc::new(exec::bitget::BitgetExec::new(creds)),
        ExchangeId::Kucoin => Arc::new(exec::kucoin::KucoinExec::new(creds)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn testnet_never_reaches_production_only_venues() {
        let c = || Credentials { api_key: "k".into(), api_secret: "c2VjcmV0".into(), passphrase: Some("p".into()) };
        for ex in [ExchangeId::Coinbase, ExchangeId::Kraken, ExchangeId::Bitget, ExchangeId::Kucoin] {
            assert!(execution_client(ex, c(), true).is_none(), "{ex}");
            assert!(execution_client(ex, c(), false).is_some(), "{ex}");
        }
        for ex in [ExchangeId::Binance, ExchangeId::BinanceUsdm, ExchangeId::Bybit, ExchangeId::Okx] {
            assert!(execution_client(ex, c(), true).is_some(), "{ex}");
        }
    }
}
