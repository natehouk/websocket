//! Bitget v2 spot trading. Base64 HMAC-SHA256 over ts+METHOD+path(+?query)+body.

use super::*;
use crate::common::{dec, str_of};
use crate::Credentials;
use serde_json::json;
use tw_core::{OrderType, Side, TimeInForce};

pub struct BitgetExec {
    creds: Credentials,
}

impl BitgetExec {
    pub fn new(creds: Credentials) -> Self {
        Self { creds }
    }

    async fn send(&self, method: reqwest::Method, path_q: &str, body: Option<Value>) -> Result<Value> {
        let ts = tw_core::now_ms().to_string();
        let body_s = body.as_ref().map(|b| b.to_string()).unwrap_or_default();
        let pre = format!("{ts}{}{path_q}{body_s}", method.as_str());
        let sig = b64(&hmac_sha256(self.creds.api_secret.as_bytes(), pre.as_bytes()));
        let mut rb = http()
            .request(method, format!("https://api.bitget.com{path_q}"))
            .header("ACCESS-KEY", &self.creds.api_key)
            .header("ACCESS-SIGN", sig)
            .header("ACCESS-TIMESTAMP", ts)
            .header("ACCESS-PASSPHRASE", self.creds.passphrase.clone().unwrap_or_default())
            .header("locale", "en-US")
            .header("Content-Type", "application/json");
        if body.is_some() {
            rb = rb.body(body_s);
        }
        let v = json_or_err(rb.send().await?).await?;
        if v["code"] != "00000" {
            return Err(anyhow!("bitget {}: {}", v["code"], v["msg"]));
        }
        Ok(v["data"].clone())
    }
}

#[async_trait]
impl ExecutionClient for BitgetExec {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Bitget
    }

    async fn place_order(&self, client_id: &str, req: &OrderRequest) -> Result<PlaceAck> {
        if req.instrument.kind != tw_core::InstrumentKind::Spot {
            anyhow::bail!("bitget execution currently supports spot only");
        }
        let force = match (req.order_type, req.tif) {
            (OrderType::PostOnly, _) => "post_only",
            (_, TimeInForce::Gtc) => "gtc",
            (_, TimeInForce::Ioc) => "ioc",
            (_, TimeInForce::Fok) => "fok",
        };
        // Bitget spot market buys are sized in quote; convert with the reference price.
        let size = if req.order_type == OrderType::Market && req.side == Side::Buy {
            let px = req.price.ok_or_else(|| anyhow!("bitget market buy needs a reference price"))?;
            fmt_dec((req.qty * px).round_dp(8))
        } else {
            fmt_dec(req.qty)
        };
        let mut b = json!({
            "symbol": req.instrument.concat(),
            "side": req.side.as_lower(),
            "orderType": if req.order_type == OrderType::Market { "market" } else { "limit" },
            "force": force,
            "size": size,
            "clientOid": client_id,
        });
        if req.order_type != OrderType::Market {
            b["price"] = fmt_dec(price_of(req)?).into();
        }
        let d = self.send(reqwest::Method::POST, "/api/v2/spot/trade/place-order", Some(b)).await?;
        Ok(PlaceAck { venue_id: str_of(&d["orderId"]) })
    }

    async fn cancel_order(&self, i: &Instrument, client_id: &str, _v: Option<&str>) -> Result<()> {
        let b = json!({"symbol": i.concat(), "clientOid": client_id});
        self.send(reqwest::Method::POST, "/api/v2/spot/trade/cancel-order", Some(b)).await?;
        Ok(())
    }

    async fn order_status(&self, _i: &Instrument, client_id: &str, _v: Option<&str>) -> Result<VenueOrder> {
        let d = self.send(reqwest::Method::GET, &format!("/api/v2/spot/trade/orderInfo?clientOid={client_id}"), None).await?;
        let o = &d[0];
        let status = match o["status"].as_str().unwrap_or_default() {
            "live" | "new" | "init" => OrderStatus::New,
            "partially_filled" => OrderStatus::PartiallyFilled,
            "filled" => OrderStatus::Filled,
            "cancelled" => OrderStatus::Canceled,
            _ => OrderStatus::New,
        };
        Ok(VenueOrder {
            venue_id: str_of(&o["orderId"]),
            client_id: Some(client_id.into()),
            status,
            filled_qty: dec(&o["baseVolume"]).unwrap_or_default(),
            avg_price: dec(&o["priceAvg"]).ok().filter(|d| !d.is_zero()),
            fee: None,
        })
    }

    async fn balances(&self) -> Result<Vec<Balance>> {
        let d = self.send(reqwest::Method::GET, "/api/v2/spot/account/assets", None).await?;
        Ok(d.as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                Some(Balance {
                    exchange: ExchangeId::Bitget,
                    asset: c["coin"].as_str()?.into(),
                    free: dec(&c["available"]).ok()?,
                    locked: dec(&c["frozen"]).unwrap_or_default() + dec(&c["locked"]).unwrap_or_default(),
                })
            })
            .filter(|b| !b.total().is_zero())
            .collect())
    }
}
