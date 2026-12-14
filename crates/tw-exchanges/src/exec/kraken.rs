//! Kraken spot REST. API-Sign = base64(HMAC-SHA512(b64dec(secret), path + SHA256(nonce + body))).

use super::*;
use crate::common::{dec, str_of};
use crate::md::xbt;
use crate::Credentials;
use sha2::Digest;
use tw_core::{OrderType, TimeInForce};

pub struct KrakenExec {
    creds: Credentials,
    /// Kraken rejects non-increasing nonces per key, including under concurrency.
    last_nonce: std::sync::atomic::AtomicI64,
    /// Held from nonce allocation until the response arrives, so requests reach
    /// Kraken in nonce order (concurrent place/cancel could otherwise invert them).
    gate: tokio::sync::Mutex<()>,
}

/// Kraken accepts free-text client ids of at most 18 characters.
pub fn kraken_clid(id: &str) -> String {
    let c: Vec<char> = id.chars().collect();
    c[c.len().saturating_sub(18)..].iter().collect()
}

impl KrakenExec {
    pub fn new(creds: Credentials) -> Self {
        Self { creds, last_nonce: std::sync::atomic::AtomicI64::new(0), gate: tokio::sync::Mutex::new(()) }
    }

    fn next_nonce(&self) -> i64 {
        use std::sync::atomic::Ordering;
        let now = chrono::Utc::now().timestamp_micros();
        let mut prev = self.last_nonce.load(Ordering::SeqCst);
        loop {
            let next = now.max(prev + 1);
            match self.last_nonce.compare_exchange_weak(prev, next, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return next,
                Err(actual) => prev = actual,
            }
        }
    }

    pub(crate) fn sign(&self, path: &str, nonce: &str, body: &str) -> Result<String> {
        let mut h = sha2::Sha256::new();
        h.update(format!("{nonce}{body}").as_bytes());
        let mut msg = path.as_bytes().to_vec();
        msg.extend_from_slice(&h.finalize());
        Ok(b64(&hmac_sha512(&b64_decode(&self.creds.api_secret)?, &msg)))
    }

    async fn private(&self, method: &str, mut params: Vec<(String, String)>) -> Result<Value> {
        let _turn = self.gate.lock().await;
        let nonce = self.next_nonce().to_string();
        params.insert(0, ("nonce".into(), nonce.clone()));
        let body = super::binance::serde_urlencoded_pairs(&params);
        let path = format!("/0/private/{method}");
        let sig = self.sign(&path, &nonce, &body)?;
        let resp = http()
            .post(format!("https://api.kraken.com{path}"))
            .header("API-Key", &self.creds.api_key)
            .header("API-Sign", sig)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        let v = json_or_err(resp).await?;
        if let Some(errs) = v["error"].as_array() {
            if !errs.is_empty() {
                return Err(anyhow!("kraken: {}", Value::Array(errs.clone())));
            }
        }
        Ok(v["result"].clone())
    }
}

fn pair(i: &Instrument) -> String {
    format!("{}{}", xbt(&i.base), i.quote)
}

#[async_trait]
impl ExecutionClient for KrakenExec {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Kraken
    }

    async fn place_order(&self, client_id: &str, req: &OrderRequest) -> Result<PlaceAck> {
        let mut p: Vec<(String, String)> = vec![
            ("ordertype".into(), if req.order_type == OrderType::Market { "market" } else { "limit" }.into()),
            ("type".into(), req.side.as_lower().into()),
            ("volume".into(), fmt_dec(req.qty)),
            ("pair".into(), pair(&req.instrument)),
            ("cl_ord_id".into(), kraken_clid(client_id)),
        ];
        if req.order_type != OrderType::Market {
            p.push(("price".into(), fmt_dec(price_of(req)?)));
            p.push((
                "timeinforce".into(),
                match req.tif {
                    TimeInForce::Gtc => "GTC",
                    TimeInForce::Ioc => "IOC",
                    TimeInForce::Fok => "FOK",
                }
                .into(),
            ));
        }
        if req.order_type == OrderType::PostOnly {
            p.push(("oflags".into(), "post".into()));
        }
        let r = self.private("AddOrder", p).await?;
        Ok(PlaceAck { venue_id: r["txid"].get(0).map(str_of).unwrap_or_default() })
    }

    async fn cancel_order(&self, _i: &Instrument, client_id: &str, _v: Option<&str>) -> Result<()> {
        self.private("CancelOrder", vec![("cl_ord_id".into(), kraken_clid(client_id))]).await?;
        Ok(())
    }

    async fn order_status(&self, _i: &Instrument, client_id: &str, venue_id: Option<&str>) -> Result<VenueOrder> {
        let txid = venue_id.ok_or_else(|| anyhow!("kraken status needs txid"))?;
        let r = self.private("QueryOrders", vec![("txid".into(), txid.into()), ("trades".into(), "false".into())]).await?;
        let o = &r[txid];
        let st = o["status"].as_str().unwrap_or_default();
        let filled = dec(&o["vol_exec"]).unwrap_or_default();
        let status = match st {
            "pending" | "open" => infer_status(true, false, filled, dec(&o["vol"]).ok()),
            "closed" => OrderStatus::Filled,
            "canceled" => OrderStatus::Canceled,
            "expired" => OrderStatus::Expired,
            _ => OrderStatus::New,
        };
        Ok(VenueOrder {
            venue_id: txid.into(),
            client_id: Some(client_id.into()),
            status,
            filled_qty: filled,
            avg_price: dec(&o["price"]).ok().filter(|d| !d.is_zero()),
            fee: dec(&o["fee"]).ok(),
        })
    }

    async fn balances(&self) -> Result<Vec<Balance>> {
        let r = self.private("BalanceEx", vec![]).await?;
        let mut out = vec![];
        for (asset, b) in r.as_object().into_iter().flatten() {
            let total = dec(&b["balance"]).unwrap_or_default();
            let hold = dec(&b["hold_trade"]).unwrap_or_default();
            if !total.is_zero() {
                out.push(Balance { exchange: ExchangeId::Kraken, asset: asset.clone(), free: total - hold, locked: hold });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonces_and_ids() {
        let k = KrakenExec::new(Credentials { api_key: "k".into(), api_secret: "c2VjcmV0".into(), passphrase: None });
        let (a, b) = (k.next_nonce(), k.next_nonce());
        assert!(b > a);
        assert_eq!(kraken_clid("tw1734567890123000042"), "734567890123000042");
        assert!(kraken_clid("tw1734567890123000042").len() <= 18);
    }

    #[test]
    fn signature_matches_kraken_docs() {
        // Example from Kraken's REST authentication documentation.
        let k = KrakenExec::new(Credentials {
            api_key: "k".into(),
            api_secret: "kQH5HW/8p1uGOVjbgWA7FunAmGO8lsSUXNsu3eow76sz84Q18fWxnyRzBHCd3pd5nE9qa99HAZtuZuj6F1huXg==".into(),
            passphrase: None,
        });
        let body = "nonce=1616492376594&ordertype=limit&pair=XBTUSD&price=37500&type=buy&volume=1.25";
        let sig = k.sign("/0/private/AddOrder", "1616492376594", body).unwrap();
        assert_eq!(sig, "4/dpxb3iT4tp/ZCVEwSnEsLxx0bqyhLpdfOpc6fn7OR8+UClSV5n9E6aSS8MPtnRfp32bAb0nmbRn6H8ndwLUQ==");
    }
}
