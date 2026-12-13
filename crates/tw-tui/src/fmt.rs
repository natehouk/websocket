//! Number formatting shared by the UIs.

use rust_decimal::Decimal;

/// Price with precision scaled to magnitude.
pub fn px(d: Option<Decimal>) -> String {
    match d {
        None => "-".into(),
        Some(p) => {
            let dp = if p >= Decimal::from(10_000) {
                1
            } else if p >= Decimal::from(100) {
                2
            } else if p >= Decimal::ONE {
                4
            } else {
                6
            };
            format!("{:.*}", dp as usize, p.round_dp(dp))
        }
    }
}

pub fn qty(d: Decimal) -> String {
    let dp = if d >= Decimal::from(1000) {
        0
    } else if d >= Decimal::ONE {
        3
    } else {
        5
    };
    format!("{:.*}", dp as usize, d.round_dp(dp))
}

pub fn money(d: Decimal) -> String {
    let r = d.round_dp(2);
    let s = format!("{:.2}", r.abs());
    let (int, frac) = s.split_once('.').unwrap_or((&s, "00"));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}{out}.{frac}", if r.is_sign_negative() && !r.is_zero() { "-" } else { "" })
}

pub fn pct(d: Option<Decimal>) -> String {
    d.map(|p| format!("{:+.2}%", p.round_dp(2))).unwrap_or_else(|| "-".into())
}

pub fn bps(d: Option<Decimal>) -> String {
    d.map(|p| format!("{:.2}", p.round_dp(2))).unwrap_or_else(|| "-".into())
}

pub fn ago(ms: i64) -> String {
    if ms <= 0 {
        return "-".into();
    }
    let d = (tw_core::now_ms() - ms).max(0) / 1000;
    if d < 60 {
        format!("{d}s")
    } else if d < 3600 {
        format!("{}m", d / 60)
    } else {
        format!("{}h", d / 3600)
    }
}

pub fn clock(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local).format("%H:%M:%S").to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn formats() {
        assert_eq!(px(Some(dec!(43123.456))), "43123.5");
        assert_eq!(px(Some(dec!(0.000123456))), "0.000123");
        assert_eq!(money(dec!(-1234567.891)), "-1,234,567.89");
        assert_eq!(money(dec!(12)), "12.00");
        assert_eq!(pct(Some(dec!(1.234))), "+1.23%");
    }
}
