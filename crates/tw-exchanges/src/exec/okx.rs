//! OKX v5 trade API. Base64 HMAC-SHA256 over ts+method+path+body, with passphrase.

use super::*;
use crate::common::{dec, str_of};
use crate::md::okx::okx_inst_id;
use crate::Credentials;
use serde_json::json;
use tw_core::{InstrumentKind, OrderType, TimeInForce};

pub struct OkxExec {
    creds: Credentials,
    demo: bool,
}

impl OkxExec {
    pub fn new(creds: Credentials, demo: bool) -> Self {
        Self { creds, demo }
    }

    pub(crate) fn sign(&self, ts: &str, method: &str, path: &str, body: &str) -> String {
        b64(&hmac_sha256(self.creds.api_secret.as_bytes(), format!("{ts}{method}{path}{body}").as_bytes()))
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let body_s = body.as_ref().map(|b| b.to_string()).unwrap_or_default();
        let sig = self.sign(&ts, method.as_str(), path, &body_s);
        let mut rb = http()
            .request(method, format!("https://www.okx.com{path}"))
            .header("OK-ACCESS-KEY", &self.creds.api_key)
            .header("OK-ACCESS-SIGN", sig)
            .header("OK-ACCESS-TIMESTAMP", ts)
            .header("OK-ACCESS-PASSPHRASE", self.creds.passphrase.clone().unwrap_or_default())
            .header("Content-Type", "application/json");
        if self.demo {
            rb = rb.header("x-simulated-trading", "1");
        }
        if body.is_some() {
            rb = rb.body(body_s);
        }
        let v = json_or_err(rb.send().await?).await?;
        if v["code"] != "0" {
            let detail = v["data"].get(0).map(|d| d["sMsg"].to_string()).unwrap_or_default();
            return Err(anyhow!("okx {}: {} {}", v["code"], v["msg"], detail));
        }
        Ok(v["data"].clone())
    }
}

/// OKX client order ids must be alphanumeric, 1-32 chars.
pub fn okx_clid(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).take(32).collect()
}

fn status(s: &str) -> OrderStatus {
    match s {
        "live" => OrderStatus::New,
        "partially_filled" => OrderStatus::PartiallyFilled,
        "filled" => OrderStatus::Filled,
        "canceled" | "mmp_canceled" => OrderStatus::Canceled,
        _ => OrderStatus::New,
    }
}

#[async_trait]
impl ExecutionClient for OkxExec {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Okx
    }

    async fn place_order(&self, client_id: &str, req: &OrderRequest) -> Result<PlaceAck> {
        let ord_type = match (req.order_type, req.tif) {
            (OrderType::Market, _) => "market",
            (OrderType::PostOnly, _) => "post_only",
            (OrderType::Limit, TimeInForce::Gtc) => "limit",
            (OrderType::Limit, TimeInForce::Ioc) => "ioc",
            (OrderType::Limit, TimeInForce::Fok) => "fok",
        };
        let mut b = json!({
            "instId": okx_inst_id(&req.instrument),
            "tdMode": if req.instrument.kind == InstrumentKind::Spot { "cash" } else { "cross" },
            "side": req.side.as_lower(),
            "ordType": ord_type,
            "sz": fmt_dec(req.qty),
            "clOrdId": okx_clid(client_id),
        });
        if req.order_type != OrderType::Market {
            b["px"] = fmt_dec(price_of(req)?).into();
        } else if req.instrument.kind == InstrumentKind::Spot {
            b["tgtCcy"] = "base_ccy".into();
        }
        if req.reduce_only {
            b["reduceOnly"] = true.into();
        }
        let d = self.send(reqwest::Method::POST, "/api/v5/trade/order", Some(b)).await?;
        Ok(PlaceAck { venue_id: str_of(&d[0]["ordId"]) })
    }

    async fn cancel_order(&self, instrument: &Instrument, client_id: &str, _v: Option<&str>) -> Result<()> {
        let b = json!({"instId": okx_inst_id(instrument), "clOrdId": okx_clid(client_id)});
        self.send(reqwest::Method::POST, "/api/v5/trade/cancel-order", Some(b)).await?;
        Ok(())
    }

    async fn order_status(&self, instrument: &Instrument, client_id: &str, _v: Option<&str>) -> Result<VenueOrder> {
        let path = format!("/api/v5/trade/order?instId={}&clOrdId={}", okx_inst_id(instrument), okx_clid(client_id));
        let d = self.send(reqwest::Method::GET, &path, None).await?;
        let o = &d[0];
        Ok(VenueOrder {
            venue_id: str_of(&o["ordId"]),
            client_id: Some(client_id.into()),
            status: status(o["state"].as_str().unwrap_or_default()),
            filled_qty: dec(&o["accFillSz"]).unwrap_or_default(),
            avg_price: dec(&o["avgPx"]).ok().filter(|d| !d.is_zero()),
            // OKX reports fees as negative numbers.
            fee: dec(&o["fee"]).ok().map(|f| -f),
        })
    }

    async fn balances(&self) -> Result<Vec<Balance>> {
        let d = self.send(reqwest::Method::GET, "/api/v5/account/balance", None).await?;
        Ok(d[0]["details"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                Some(Balance {
                    exchange: ExchangeId::Okx,
                    asset: c["ccy"].as_str()?.into(),
                    free: dec(&c["availBal"]).ok()?,
                    locked: dec(&c["frozenBal"]).unwrap_or_default(),
                })
            })
            .filter(|b| !b.total().is_zero())
            .collect())
    }
}
