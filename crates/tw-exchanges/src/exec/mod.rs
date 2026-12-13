//! Signed REST execution clients.
//!
//! Fills are reconciled by polling `order_status` (cumulative filled qty and
//! average price), which works the same on every venue. Private WebSocket
//! user-data streams are a later optimization.

pub mod binance;
pub mod bitget;
pub mod bybit;
pub mod coinbase;
pub mod kraken;
pub mod kucoin;
pub mod okx;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use rust_decimal::Decimal;
use serde_json::Value;
use sha2::{Sha256, Sha512};
use std::sync::OnceLock;
use std::time::Duration;
use tw_core::{Balance, ExchangeId, Instrument, OrderRequest, OrderStatus};

#[derive(Debug, Clone, PartialEq)]
pub struct PlaceAck {
    pub venue_id: String,
}

/// Venue's view of one order.
#[derive(Debug, Clone, PartialEq)]
pub struct VenueOrder {
    pub venue_id: String,
    pub client_id: Option<String>,
    pub status: OrderStatus,
    pub filled_qty: Decimal,
    pub avg_price: Option<Decimal>,
    /// Cumulative fee in quote currency when the venue reports it.
    pub fee: Option<Decimal>,
}

#[async_trait]
pub trait ExecutionClient: Send + Sync {
    fn exchange(&self) -> ExchangeId;
    async fn place_order(&self, client_id: &str, req: &OrderRequest) -> Result<PlaceAck>;
    async fn cancel_order(&self, instrument: &Instrument, client_id: &str, venue_id: Option<&str>) -> Result<()>;
    async fn order_status(&self, instrument: &Instrument, client_id: &str, venue_id: Option<&str>) -> Result<VenueOrder>;
    async fn balances(&self) -> Result<Vec<Balance>>;
}

/// Shared HTTP client with sane timeouts.
pub fn http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        crate::ensure_crypto_provider();
        reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .connect_timeout(Duration::from_secs(5))
            .user_agent(concat!("tradewind/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client")
    })
}

pub(crate) fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("hmac key");
    m.update(msg);
    m.finalize().into_bytes().to_vec()
}

pub(crate) fn hmac_sha512(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha512> as KeyInit>::new_from_slice(key).expect("hmac key");
    m.update(msg);
    m.finalize().into_bytes().to_vec()
}

pub(crate) fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub(crate) fn b64_decode(s: &str) -> Result<Vec<u8>> {
    Ok(base64::engine::general_purpose::STANDARD.decode(s.trim())?)
}

/// Read a response, failing with the body text on non-2xx.
pub(crate) async fn json_or_err(resp: reqwest::Response) -> Result<Value> {
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        return Err(anyhow!("HTTP {status}: {}", truncate(&text, 400)));
    }
    serde_json::from_str(&text).map_err(|e| anyhow!("bad JSON ({e}): {}", truncate(&text, 200)))
}

fn truncate(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

pub(crate) fn fmt_dec(d: Decimal) -> String {
    d.normalize().to_string()
}

pub(crate) fn price_of(req: &OrderRequest) -> Result<Decimal> {
    req.price.ok_or_else(|| anyhow!("limit order without price"))
}

/// Infer status from cumulative fill for venues that only say open/closed.
pub(crate) fn infer_status(open: bool, canceled: bool, filled: Decimal, qty: Option<Decimal>) -> OrderStatus {
    let full = qty.map(|q| filled >= q && !q.is_zero()).unwrap_or(false);
    if full {
        OrderStatus::Filled
    } else if open {
        if filled.is_zero() {
            OrderStatus::New
        } else {
            OrderStatus::PartiallyFilled
        }
    } else if canceled || filled.is_zero() {
        OrderStatus::Canceled
    } else {
        OrderStatus::Filled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_known_vector() {
        // RFC 4231 test case 2
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(hex::encode(mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("héllo", 2), "hé");
        assert_eq!(truncate("abc", 10), "abc");
    }

    #[test]
    fn status_inference() {
        use rust_decimal_macros::dec;
        assert_eq!(infer_status(true, false, dec!(0), Some(dec!(1))), OrderStatus::New);
        assert_eq!(infer_status(true, false, dec!(0.5), Some(dec!(1))), OrderStatus::PartiallyFilled);
        assert_eq!(infer_status(false, true, dec!(0.5), Some(dec!(1))), OrderStatus::Canceled);
        assert_eq!(infer_status(false, false, dec!(1), Some(dec!(1))), OrderStatus::Filled);
    }
}
