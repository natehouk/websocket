//! KuCoin spot high-frequency (HF) order API, key version 2.

use super::*;
use crate::common::{dec, str_of};
use crate::Credentials;
use serde_json::json;
use tw_core::{OrderType, TimeInForce};

pub struct KucoinExec {
    creds: Credentials,
}

impl KucoinExec {
    pub fn new(creds: Credentials) -> Self {
        Self { creds }
    }

    async fn send(&self, method: reqwest::Method, endpoint: &str, body: Option<Value>) -> Result<Value> {
        let ts = tw_core::now_ms().to_string();
        let body_s = body.as_ref().map(|b| b.to_string()).unwrap_or_default();
        let secret = self.creds.api_secret.as_bytes();
        let sig = b64(&hmac_sha256(secret, format!("{ts}{}{endpoint}{body_s}", method.as_str()).as_bytes()));
        let pass = b64(&hmac_sha256(secret, self.creds.passphrase.clone().unwrap_or_default().as_bytes()));
        let mut rb = http()
            .request(method, format!("https://api.kucoin.com{endpoint}"))
            .header("KC-API-KEY", &self.creds.api_key)
            .header("KC-API-SIGN", sig)
            .header("KC-API-TIMESTAMP", ts)
            .header("KC-API-PASSPHRASE", pass)
            .header("KC-API-KEY-VERSION", "2")
            .header("Content-Type", "application/json");
        if body.is_some() {
            rb = rb.body(body_s);
        }
        let v = json_or_err(rb.send().await?).await?;
        if v["code"] != "200000" {
            return Err(anyhow!("kucoin {}: {}", v["code"], v["msg"]));
        }
        Ok(v["data"].clone())
    }
}

#[async_trait]
impl ExecutionClient for KucoinExec {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Kucoin
    }

    async fn place_order(&self, client_id: &str, req: &OrderRequest) -> Result<PlaceAck> {
        let mut b = json!({
            "clientOid": client_id,
            "side": req.side.as_lower(),
            "symbol": req.instrument.dashed(),
            "type": if req.order_type == OrderType::Market { "market" } else { "limit" },
            "size": fmt_dec(req.qty),
        });
        if req.order_type != OrderType::Market {
            b["price"] = fmt_dec(price_of(req)?).into();
            b["timeInForce"] = match req.tif {
                TimeInForce::Gtc => "GTC",
                TimeInForce::Ioc => "IOC",
                TimeInForce::Fok => "FOK",
            }
            .into();
            b["postOnly"] = (req.order_type == OrderType::PostOnly).into();
        }
        let d = self.send(reqwest::Method::POST, "/api/v1/hf/orders", Some(b)).await?;
        Ok(PlaceAck { venue_id: str_of(&d["orderId"]) })
    }

    async fn cancel_order(&self, i: &Instrument, client_id: &str, _v: Option<&str>) -> Result<()> {
        let ep = format!("/api/v1/hf/orders/client-order/{client_id}?symbol={}", i.dashed());
        self.send(reqwest::Method::DELETE, &ep, None).await?;
        Ok(())
    }

    async fn order_status(&self, i: &Instrument, client_id: &str, _v: Option<&str>) -> Result<VenueOrder> {
        let ep = format!("/api/v1/hf/orders/client-order/{client_id}?symbol={}", i.dashed());
        let o = self.send(reqwest::Method::GET, &ep, None).await?;
        let filled = dec(&o["dealSize"]).unwrap_or_default();
        let funds = dec(&o["dealFunds"]).unwrap_or_default();
        let active = o["active"].as_bool().unwrap_or(false);
        let canceled = o["cancelExist"].as_bool().unwrap_or(false);
        Ok(VenueOrder {
            venue_id: str_of(&o["id"]),
            client_id: Some(client_id.into()),
            status: infer_status(active, canceled, filled, dec(&o["size"]).ok()),
            filled_qty: filled,
            avg_price: (!filled.is_zero()).then(|| funds / filled),
            fee: dec(&o["fee"]).ok(),
        })
    }

    async fn balances(&self) -> Result<Vec<Balance>> {
        let d = self.send(reqwest::Method::GET, "/api/v1/accounts?type=trade", None).await?;
        Ok(d.as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                Some(Balance {
                    exchange: ExchangeId::Kucoin,
                    asset: a["currency"].as_str()?.into(),
                    free: dec(&a["available"]).ok()?,
                    locked: dec(&a["holds"]).unwrap_or_default(),
                })
            })
            .filter(|b| !b.total().is_zero())
            .collect())
    }
}
