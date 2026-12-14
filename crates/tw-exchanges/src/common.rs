//! Small parsing helpers shared by the protocol modules.

use anyhow::{anyhow, Result};
use rust_decimal::Decimal;
use serde_json::Value;
use std::str::FromStr;
use tw_core::{Level, Side};

/// Decimal from a JSON string or number.
pub fn dec(v: &Value) -> Result<Decimal> {
    match v {
        Value::String(s) => parse_dec(s),
        Value::Number(n) => parse_dec(&n.to_string()),
        _ => Err(anyhow!("expected number, got {v}")),
    }
}

pub fn dec_opt(v: Option<&Value>) -> Option<Decimal> {
    v.and_then(|x| dec(x).ok())
}

pub fn parse_dec(s: &str) -> Result<Decimal> {
    Decimal::from_str(s).or_else(|_| Decimal::from_scientific(s)).map(|d| d.normalize()).map_err(|e| anyhow!("bad decimal {s:?}: {e}"))
}

/// A malformed book row means the local book may have diverged (a deletion could
/// have been lost): end the session so the venue sends a fresh snapshot.
fn book_corrupt(e: anyhow::Error) -> anyhow::Error {
    crate::ws::ReconnectRequested(format!("malformed book level ({e:#})")).into()
}

/// Parse `[[price, qty, ...], ...]` arrays.
pub fn levels(v: Option<&Value>) -> Result<Vec<Level>> {
    levels_inner(v).map_err(book_corrupt)
}

fn levels_inner(v: Option<&Value>) -> Result<Vec<Level>> {
    let Some(Value::Array(arr)) = v else { return Ok(vec![]) };
    arr.iter()
        .map(|l| {
            let a = l.as_array().ok_or_else(|| anyhow!("level not array"))?;
            if a.len() < 2 {
                return Err(anyhow!("level has {} fields", a.len()));
            }
            Ok(Level::new(dec(&a[0])?, dec(&a[1])?))
        })
        .collect()
}

/// Parse `[{price_key: .., qty_key: ..}, ...]` arrays.
pub fn levels_obj(v: Option<&Value>, pk: &str, qk: &str) -> Result<Vec<Level>> {
    let Some(Value::Array(arr)) = v else { return Ok(vec![]) };
    arr.iter().map(|l| Ok(Level::new(dec(&l[pk])?, dec(&l[qk])?))).collect::<Result<_>>().map_err(book_corrupt)
}

pub fn side_from(s: &str) -> Option<Side> {
    match s.to_ascii_lowercase().as_str() {
        "buy" | "b" | "bid" => Some(Side::Buy),
        "sell" | "s" | "a" | "ask" | "offer" => Some(Side::Sell),
        _ => None,
    }
}

/// Milliseconds from a JSON number or numeric string, auto-detecting s/ms/us/ns.
pub fn ts_ms(v: Option<&Value>) -> i64 {
    let raw = match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => {
            if let Ok(f) = s.parse::<f64>() {
                f
            } else {
                return iso_ms(s).unwrap_or_else(tw_core::now_ms);
            }
        }
        _ => return tw_core::now_ms(),
    };
    normalize_epoch(raw)
}

pub fn normalize_epoch(raw: f64) -> i64 {
    if raw <= 0.0 {
        tw_core::now_ms()
    } else if raw < 1e11 {
        (raw * 1000.0) as i64
    } else if raw < 1e14 {
        raw as i64
    } else if raw < 1e17 {
        (raw / 1e3) as i64
    } else {
        (raw / 1e6) as i64
    }
}

pub fn iso_ms(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp_millis())
}

pub fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use serde_json::json;

    #[test]
    fn decimals() {
        assert_eq!(dec(&json!("0.10000")).unwrap(), dec!(0.1));
        assert_eq!(dec(&json!(42150.5)).unwrap(), dec!(42150.5));
        assert_eq!(dec(&json!("1e-5")).unwrap(), dec!(0.00001));
    }

    #[test]
    fn short_levels_are_errors_not_panics() {
        let e = levels(Some(&json!([["1"]]))).unwrap_err();
        assert!(e.is::<crate::ws::ReconnectRequested>());
        assert!(levels(Some(&json!([]))).unwrap().is_empty());
    }

    #[test]
    fn epochs() {
        assert_eq!(normalize_epoch(1_700_000_000.0), 1_700_000_000_000);
        assert_eq!(normalize_epoch(1_700_000_000_123.0), 1_700_000_000_123);
        assert_eq!(normalize_epoch(1_700_000_000_123_456.0), 1_700_000_000_123);
        assert_eq!(normalize_epoch(1_700_000_000_123_456_789.0), 1_700_000_000_123);
        assert_eq!(iso_ms("2023-11-14T22:13:20.000Z"), Some(1_700_000_000_000));
    }
}
