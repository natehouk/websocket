//! Coinbase Advanced Trade. Requests carry a short-lived JWT signed with the
//! CDP API key: ES256 (EC PEM key) or EdDSA (base64 Ed25519 key).

use super::*;
use crate::common::{dec, str_of};
use crate::Credentials;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::json;
use tw_core::{OrderType, TimeInForce};

const HOST: &str = "api.coinbase.com";

pub struct CoinbaseExec {
    creds: Credentials,
}

enum Key {
    Es256(p256::ecdsa::SigningKey),
    Ed25519(ed25519_dalek::SigningKey),
}

fn parse_key(secret: &str) -> Result<Key> {
    let s = secret.trim();
    if s.contains("BEGIN EC PRIVATE KEY") {
        let sk = p256::SecretKey::from_sec1_pem(s).map_err(|e| anyhow!("EC key: {e}"))?;
        return Ok(Key::Es256(p256::ecdsa::SigningKey::from(sk)));
    }
    if s.contains("BEGIN PRIVATE KEY") {
        use p256::pkcs8::DecodePrivateKey;
        let k = p256::ecdsa::SigningKey::from_pkcs8_pem(s).map_err(|e| anyhow!("PKCS8 key: {e}"))?;
        return Ok(Key::Es256(k));
    }
    let raw = b64_decode(s)?;
    if raw.len() < 32 {
        anyhow::bail!("Ed25519 key too short");
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&raw[..32]);
    Ok(Key::Ed25519(ed25519_dalek::SigningKey::from_bytes(&seed)))
}

impl CoinbaseExec {
    pub fn new(creds: Credentials) -> Self {
        Self { creds }
    }

    pub(crate) fn jwt(&self, method: &str, path: &str) -> Result<String> {
        let key = parse_key(&self.creds.api_secret)?;
        let alg = match key {
            Key::Es256(_) => "ES256",
            Key::Ed25519(_) => "EdDSA",
        };
        let now = tw_core::now_ms() / 1000;
        let nonce = hex::encode(rand::random::<[u8; 16]>());
        let header = json!({"alg": alg, "typ": "JWT", "kid": self.creds.api_key, "nonce": nonce});
        let claims = json!({
            "iss": "cdp", "sub": self.creds.api_key, "nbf": now, "exp": now + 120,
            "uri": format!("{method} {HOST}{path}"),
        });
        let signing_input = format!("{}.{}", URL_SAFE_NO_PAD.encode(header.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()));
        let sig: Vec<u8> = match key {
            Key::Es256(k) => {
                use p256::ecdsa::signature::Signer;
                let s: p256::ecdsa::Signature = k.sign(signing_input.as_bytes());
                s.to_bytes().to_vec()
            }
            Key::Ed25519(k) => {
                use ed25519_dalek::Signer;
                k.sign(signing_input.as_bytes()).to_bytes().to_vec()
            }
        };
        Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig)))
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        let sign_path = path.split('?').next().unwrap_or(path);
        let token = self.jwt(method.as_str(), sign_path)?;
        let mut rb = http().request(method, format!("https://{HOST}{path}")).bearer_auth(token);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        json_or_err(rb.send().await?).await
    }
}

fn status(s: &str) -> OrderStatus {
    match s {
        // Acknowledged by Coinbase: keep polling it like any open order.
        "PENDING" | "QUEUED" | "OPEN" => OrderStatus::New,
        "FILLED" => OrderStatus::Filled,
        "CANCEL_QUEUED" => OrderStatus::PendingCancel,
        "CANCELLED" => OrderStatus::Canceled,
        "EXPIRED" => OrderStatus::Expired,
        "FAILED" => OrderStatus::Rejected,
        _ => OrderStatus::New,
    }
}

#[async_trait]
impl ExecutionClient for CoinbaseExec {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Coinbase
    }

    async fn place_order(&self, client_id: &str, req: &OrderRequest) -> Result<PlaceAck> {
        let size = fmt_dec(req.qty);
        let cfg = match (req.order_type, req.tif) {
            (OrderType::Market, _) => json!({"market_market_ioc": {"base_size": size}}),
            (OrderType::Limit, TimeInForce::Ioc) => json!({"sor_limit_ioc": {"base_size": size, "limit_price": fmt_dec(price_of(req)?)}}),
            (OrderType::Limit, TimeInForce::Fok) => json!({"limit_limit_fok": {"base_size": size, "limit_price": fmt_dec(price_of(req)?)}}),
            (ot, _) => {
                json!({"limit_limit_gtc": {"base_size": size, "limit_price": fmt_dec(price_of(req)?), "post_only": ot == OrderType::PostOnly}})
            }
        };
        let b = json!({
            "client_order_id": client_id,
            "product_id": req.instrument.dashed(),
            "side": req.side.as_upper(),
            "order_configuration": cfg,
        });
        let v = self.send(reqwest::Method::POST, "/api/v3/brokerage/orders", Some(b)).await?;
        if v["success"] != true {
            return Err(anyhow!("coinbase rejected: {}", v["error_response"]));
        }
        Ok(PlaceAck { venue_id: str_of(&v["success_response"]["order_id"]) })
    }

    async fn cancel_order(&self, _i: &Instrument, _c: &str, venue_id: Option<&str>) -> Result<()> {
        let id = venue_id.ok_or_else(|| anyhow!("coinbase cancel needs order id"))?;
        let v = self.send(reqwest::Method::POST, "/api/v3/brokerage/orders/batch_cancel", Some(json!({"order_ids":[id]}))).await?;
        if v["results"][0]["success"] != true {
            return Err(anyhow!("coinbase cancel failed: {}", v["results"][0]["failure_reason"]));
        }
        Ok(())
    }

    async fn order_status(&self, _i: &Instrument, client_id: &str, venue_id: Option<&str>) -> Result<VenueOrder> {
        let id = venue_id.ok_or_else(|| anyhow!("coinbase status needs order id"))?;
        let v = self.send(reqwest::Method::GET, &format!("/api/v3/brokerage/orders/historical/{id}"), None).await?;
        let o = &v["order"];
        Ok(VenueOrder {
            venue_id: id.into(),
            client_id: Some(client_id.into()),
            status: status(o["status"].as_str().unwrap_or_default()),
            filled_qty: dec(&o["filled_size"]).unwrap_or_default(),
            avg_price: dec(&o["average_filled_price"]).ok().filter(|d| !d.is_zero()),
            fee: dec(&o["total_fees"]).ok(),
        })
    }

    async fn balances(&self) -> Result<Vec<Balance>> {
        let v = self.send(reqwest::Method::GET, "/api/v3/brokerage/accounts?limit=250", None).await?;
        Ok(v["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                Some(Balance {
                    exchange: ExchangeId::Coinbase,
                    asset: a["currency"].as_str()?.into(),
                    free: dec(&a["available_balance"]["value"]).ok()?,
                    locked: dec(&a["hold"]["value"]).unwrap_or_default(),
                })
            })
            .filter(|b| !b.total().is_zero())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_jwt_shape() {
        let c =
            CoinbaseExec::new(Credentials { api_key: "organizations/x/apiKeys/y".into(), api_secret: b64(&[7u8; 64]), passphrase: None });
        let t = c.jwt("GET", "/api/v3/brokerage/accounts").unwrap();
        let parts: Vec<&str> = t.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["uri"], "GET api.coinbase.com/api/v3/brokerage/accounts");
        assert_eq!(URL_SAFE_NO_PAD.decode(parts[2]).unwrap().len(), 64);
    }
}
