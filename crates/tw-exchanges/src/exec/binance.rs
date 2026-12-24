//! Binance spot (`/api/v3`) and USD-M futures (`/fapi/v1`). HMAC-SHA256 query signing.

use super::*;
use crate::common::dec;
use crate::Credentials;
use tw_core::{OrderType, TimeInForce};

pub struct BinanceExec {
    creds: Credentials,
    futures: bool,
    base: String,
}

impl BinanceExec {
    pub fn new(creds: Credentials, futures: bool, testnet: bool) -> Self {
        let base = match (futures, testnet) {
            (false, false) => "https://api.binance.com",
            (false, true) => "https://testnet.binance.vision",
            (true, false) => "https://fapi.binance.com",
            (true, true) => "https://testnet.binancefuture.com",
        };
        Self { creds, futures, base: base.into() }
    }

    fn prefix(&self) -> &str {
        if self.futures {
            "/fapi/v1"
        } else {
            "/api/v3"
        }
    }

    pub(crate) fn sign(&self, query: &str) -> String {
        hex::encode(hmac_sha256(self.creds.api_secret.as_bytes(), query.as_bytes()))
    }

    async fn call(&self, method: reqwest::Method, path: &str, mut params: Vec<(String, String)>) -> Result<Value> {
        params.push(("recvWindow".into(), "5000".into()));
        params.push(("timestamp".into(), tw_core::now_ms().to_string()));
        let q = serde_urlencoded_pairs(&params);
        let sig = self.sign(&q);
        let url = format!("{}{}?{}&signature={}", self.base, path, q, sig);
        let resp = http().request(method, url).header("X-MBX-APIKEY", &self.creds.api_key).send().await?;
        json_or_err(resp).await
    }
}

pub(crate) fn serde_urlencoded_pairs(p: &[(String, String)]) -> String {
    p.iter()
        .map(|(k, v)| format!("{}={}", k, url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()))
        .collect::<Vec<_>>()
        .join("&")
}

fn status(s: &str) -> OrderStatus {
    match s {
        "NEW" => OrderStatus::New,
        "PARTIALLY_FILLED" => OrderStatus::PartiallyFilled,
        "FILLED" => OrderStatus::Filled,
        "CANCELED" | "PENDING_CANCEL" => OrderStatus::Canceled,
        "REJECTED" => OrderStatus::Rejected,
        "EXPIRED" | "EXPIRED_IN_MATCH" => OrderStatus::Expired,
        _ => OrderStatus::New,
    }
}

#[async_trait]
impl ExecutionClient for BinanceExec {
    fn exchange(&self) -> ExchangeId {
        if self.futures {
            ExchangeId::BinanceUsdm
        } else {
            ExchangeId::Binance
        }
    }

    async fn place_order(&self, client_id: &str, req: &OrderRequest) -> Result<PlaceAck> {
        let mut p: Vec<(String, String)> = vec![
            ("symbol".into(), req.instrument.concat()),
            ("side".into(), req.side.as_upper().into()),
            ("quantity".into(), fmt_dec(req.qty)),
            ("newClientOrderId".into(), client_id.into()),
        ];
        let tif = match req.tif {
            TimeInForce::Gtc => "GTC",
            TimeInForce::Ioc => "IOC",
            TimeInForce::Fok => "FOK",
        };
        match req.order_type {
            OrderType::Market => p.push(("type".into(), "MARKET".into())),
            OrderType::Limit => {
                p.push(("type".into(), "LIMIT".into()));
                p.push(("timeInForce".into(), tif.into()));
                p.push(("price".into(), fmt_dec(price_of(req)?)));
            }
            OrderType::PostOnly => {
                p.push(("price".into(), fmt_dec(price_of(req)?)));
                if self.futures {
                    p.push(("type".into(), "LIMIT".into()));
                    p.push(("timeInForce".into(), "GTX".into()));
                } else {
                    p.push(("type".into(), "LIMIT_MAKER".into()));
                }
            }
        }
        if self.futures && req.reduce_only {
            p.push(("reduceOnly".into(), "true".into()));
        }
        let v = self.call(reqwest::Method::POST, &format!("{}/order", self.prefix()), p).await?;
        Ok(PlaceAck { venue_id: crate::common::str_of(&v["orderId"]) })
    }

    async fn cancel_order(&self, instrument: &Instrument, client_id: &str, _venue_id: Option<&str>) -> Result<()> {
        let p = vec![("symbol".into(), instrument.concat()), ("origClientOrderId".into(), client_id.into())];
        self.call(reqwest::Method::DELETE, &format!("{}/order", self.prefix()), p).await?;
        Ok(())
    }

    async fn order_status(&self, instrument: &Instrument, client_id: &str, _venue_id: Option<&str>) -> Result<VenueOrder> {
        let p = vec![("symbol".into(), instrument.concat()), ("origClientOrderId".into(), client_id.into())];
        let v = self.call(reqwest::Method::GET, &format!("{}/order", self.prefix()), p).await?;
        let filled = dec(&v["executedQty"])?;
        let avg = if self.futures {
            dec(&v["avgPrice"]).ok().filter(|d| !d.is_zero())
        } else {
            let quote = dec(&v["cummulativeQuoteQty"]).unwrap_or_default();
            (!filled.is_zero()).then(|| quote / filled)
        };
        Ok(VenueOrder {
            venue_id: crate::common::str_of(&v["orderId"]),
            client_id: v["clientOrderId"].as_str().map(String::from),
            status: status(v["status"].as_str().unwrap_or_default()),
            filled_qty: filled,
            avg_price: avg,
            fee: None,
        })
    }

    async fn balances(&self) -> Result<Vec<Balance>> {
        let ex = self.exchange();
        if self.futures {
            let v = self.call(reqwest::Method::GET, "/fapi/v2/balance", vec![]).await?;
            Ok(v.as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| {
                    let total = dec(&b["balance"]).ok()?;
                    let free = dec(&b["availableBalance"]).ok()?;
                    let asset = b["asset"].as_str()?.to_string();
                    (!total.is_zero()).then(|| Balance { exchange: ex, asset, free, locked: total - free })
                })
                .collect())
        } else {
            let v = self.call(reqwest::Method::GET, "/api/v3/account", vec![("omitZeroBalances".into(), "true".into())]).await?;
            Ok(v["balances"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| {
                    Some(Balance {
                        exchange: ex,
                        asset: b["asset"].as_str()?.into(),
                        free: dec(&b["free"]).ok()?,
                        locked: dec(&b["locked"]).ok()?,
                    })
                })
                .filter(|b| !b.total().is_zero())
                .collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_matches_binance_docs() {
        // Example from Binance's SIGNED endpoint documentation.
        let c = Credentials {
            api_key: "vmPUZE6mv9SD5VNHk4HlWFsOr6aKE2zvsw0MuIgwCIPy6utIco14y7Ju91duEh8A".into(),
            api_secret: "NhqPtmdSJYdKjVHjA7PZj4Mge3R5YNiP1e3UZjInClVN65XAbvqqM6A7H5fATj0j".into(),
            passphrase: None,
        };
        let b = BinanceExec::new(c, false, false);
        let q = "symbol=LTCBTC&side=BUY&type=LIMIT&timeInForce=GTC&quantity=1&price=0.1&recvWindow=5000&timestamp=1499827319559";
        assert_eq!(b.sign(q), "c8db56825ae71d6d79447849e617115f4a920fa2acdcab2b053c4b2838bd6b71");
    }
}
