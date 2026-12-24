//! Bybit v5 unified trading (spot + linear). HMAC-SHA256 over ts+key+recv+payload.

use super::*;
use crate::common::{dec, str_of};
use crate::Credentials;
use serde_json::json;
use tw_core::{InstrumentKind, OrderType, TimeInForce};

pub struct BybitExec {
    creds: Credentials,
    base: String,
}

const RECV: &str = "5000";

impl BybitExec {
    pub fn new(creds: Credentials, testnet: bool) -> Self {
        let base = if testnet { "https://api-testnet.bybit.com" } else { "https://api.bybit.com" };
        Self { creds, base: base.into() }
    }

    pub(crate) fn sign(&self, ts: &str, payload: &str) -> String {
        let pre = format!("{ts}{}{RECV}{payload}", self.creds.api_key);
        hex::encode(hmac_sha256(self.creds.api_secret.as_bytes(), pre.as_bytes()))
    }

    async fn send(&self, method: reqwest::Method, path: &str, query: &str, body: Option<Value>) -> Result<Value> {
        let ts = tw_core::now_ms().to_string();
        let body_s = body.as_ref().map(|b| b.to_string()).unwrap_or_default();
        let payload = if method == reqwest::Method::GET { query.to_string() } else { body_s.clone() };
        let sig = self.sign(&ts, &payload);
        let url = if query.is_empty() { format!("{}{path}", self.base) } else { format!("{}{path}?{query}", self.base) };
        let mut rb = http()
            .request(method, url)
            .header("X-BAPI-API-KEY", &self.creds.api_key)
            .header("X-BAPI-TIMESTAMP", &ts)
            .header("X-BAPI-RECV-WINDOW", RECV)
            .header("X-BAPI-SIGN", sig);
        if body.is_some() {
            rb = rb.header("Content-Type", "application/json").body(body_s);
        }
        let v = json_or_err(rb.send().await?).await?;
        if v["retCode"].as_i64() != Some(0) {
            return Err(anyhow!("bybit {}: {}", v["retCode"], v["retMsg"]));
        }
        Ok(v["result"].clone())
    }
}

fn category(i: &Instrument) -> &'static str {
    match i.kind {
        InstrumentKind::Spot => "spot",
        InstrumentKind::Perp => "linear",
    }
}

fn status(s: &str) -> OrderStatus {
    match s {
        "New" | "Untriggered" | "Created" => OrderStatus::New,
        "PartiallyFilled" => OrderStatus::PartiallyFilled,
        "Filled" => OrderStatus::Filled,
        "Cancelled" | "PartiallyFilledCanceled" | "Deactivated" => OrderStatus::Canceled,
        "Rejected" => OrderStatus::Rejected,
        _ => OrderStatus::New,
    }
}

#[async_trait]
impl ExecutionClient for BybitExec {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Bybit
    }

    async fn place_order(&self, client_id: &str, req: &OrderRequest) -> Result<PlaceAck> {
        let mut b = json!({
            "category": category(&req.instrument),
            "symbol": req.instrument.concat(),
            "side": if req.side == tw_core::Side::Buy { "Buy" } else { "Sell" },
            "qty": fmt_dec(req.qty),
            "orderLinkId": client_id,
        });
        match req.order_type {
            OrderType::Market => {
                b["orderType"] = "Market".into();
                if req.instrument.kind == InstrumentKind::Spot {
                    b["marketUnit"] = "baseCoin".into();
                }
            }
            OrderType::Limit | OrderType::PostOnly => {
                b["orderType"] = "Limit".into();
                b["price"] = fmt_dec(price_of(req)?).into();
                b["timeInForce"] = match (req.order_type, req.tif) {
                    (OrderType::PostOnly, _) => "PostOnly",
                    (_, TimeInForce::Gtc) => "GTC",
                    (_, TimeInForce::Ioc) => "IOC",
                    (_, TimeInForce::Fok) => "FOK",
                }
                .into();
            }
        }
        if req.reduce_only {
            b["reduceOnly"] = true.into();
        }
        let r = self.send(reqwest::Method::POST, "/v5/order/create", "", Some(b)).await?;
        Ok(PlaceAck { venue_id: str_of(&r["orderId"]) })
    }

    async fn cancel_order(&self, instrument: &Instrument, client_id: &str, _v: Option<&str>) -> Result<()> {
        let b = json!({"category": category(instrument), "symbol": instrument.concat(), "orderLinkId": client_id});
        self.send(reqwest::Method::POST, "/v5/order/cancel", "", Some(b)).await?;
        Ok(())
    }

    async fn order_status(&self, instrument: &Instrument, client_id: &str, _v: Option<&str>) -> Result<VenueOrder> {
        let q = format!("category={}&symbol={}&orderLinkId={client_id}", category(instrument), instrument.concat());
        let mut r = self.send(reqwest::Method::GET, "/v5/order/realtime", &q, None).await?;
        if r["list"].as_array().map(|l| l.is_empty()).unwrap_or(true) {
            r = self.send(reqwest::Method::GET, "/v5/order/history", &q, None).await?;
        }
        let o = r["list"].get(0).ok_or_else(|| anyhow!("order {client_id} not found"))?;
        Ok(VenueOrder {
            venue_id: str_of(&o["orderId"]),
            client_id: Some(client_id.into()),
            status: status(o["orderStatus"].as_str().unwrap_or_default()),
            filled_qty: dec(&o["cumExecQty"]).unwrap_or_default(),
            avg_price: dec(&o["avgPrice"]).ok().filter(|d| !d.is_zero()),
            fee: dec(&o["cumExecFee"]).ok(),
        })
    }

    async fn balances(&self) -> Result<Vec<Balance>> {
        let r = self.send(reqwest::Method::GET, "/v5/account/wallet-balance", "accountType=UNIFIED", None).await?;
        let mut out = vec![];
        for acct in r["list"].as_array().into_iter().flatten() {
            for c in acct["coin"].as_array().into_iter().flatten() {
                let total = dec(&c["walletBalance"]).unwrap_or_default();
                let locked = dec(&c["locked"]).unwrap_or_default();
                if !total.is_zero() {
                    out.push(Balance { exchange: ExchangeId::Bybit, asset: str_of(&c["coin"]), free: total - locked, locked });
                }
            }
        }
        Ok(out)
    }
}
