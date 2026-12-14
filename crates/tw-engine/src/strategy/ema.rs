use super::*;
use rust_decimal::prelude::ToPrimitive;

pub struct EmaCross {
    id: String,
    exchange: ExchangeId,
    instrument: Instrument,
    a_fast: f64,
    a_slow: f64,
    sample_ms: i64,
    size: Decimal,
    allow_short: bool,
    fast: Option<f64>,
    slow: Option<f64>,
    samples: u32,
    warmup: u32,
    last_sample_ms: i64,
    signal: i8,
}

impl EmaCross {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        exchange: ExchangeId,
        instrument: Instrument,
        fast: u32,
        slow: u32,
        sample_secs: i64,
        size: Decimal,
        allow_short: bool,
    ) -> Self {
        let a = |n: u32| 2.0 / (n.max(1) as f64 + 1.0);
        Self {
            id,
            exchange,
            instrument,
            a_fast: a(fast),
            a_slow: a(slow),
            sample_ms: sample_secs.max(1) * 1000,
            size,
            allow_short,
            fast: None,
            slow: None,
            samples: 0,
            warmup: slow.max(1),
            last_sample_ms: 0,
            signal: 0,
        }
    }

    /// Feed one price; returns the new signal (+1 long, -1 short/flat, 0 warming up).
    pub fn update(&mut self, px: f64) -> i8 {
        self.fast = Some(self.fast.map_or(px, |f| f + self.a_fast * (px - f)));
        self.slow = Some(self.slow.map_or(px, |s| s + self.a_slow * (px - s)));
        self.samples += 1;
        if self.samples < self.warmup {
            return 0;
        }
        if self.fast > self.slow {
            1
        } else {
            -1
        }
    }
}

impl Strategy for EmaCross {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> &'static str {
        "ema_cross"
    }
    fn status(&self) -> String {
        let s = match self.signal {
            1 => "LONG",
            -1 => {
                if self.allow_short {
                    "SHORT"
                } else {
                    "FLAT"
                }
            }
            _ => "warming up",
        };
        format!(
            "{} {} {s} · fast {:.2} slow {:.2} ({} samples)",
            self.exchange,
            self.instrument,
            self.fast.unwrap_or(0.0),
            self.slow.unwrap_or(0.0),
            self.samples
        )
    }
    fn on_timer(&mut self, st: &EngineState, now: i64) -> Vec<Action> {
        if now - self.last_sample_ms < self.sample_ms {
            return vec![];
        }
        let Some(mid) = st.market.get(self.exchange, &self.instrument).and_then(|m| m.mid()) else { return vec![] };
        self.last_sample_ms = now;
        let sig = self.update(mid.to_f64().unwrap_or(0.0));
        if sig == 0 {
            return vec![];
        }
        let changed = sig != self.signal;
        self.signal = sig;
        // Wait for working orders to resolve before re-targeting (no double sends).
        if st.open_orders().any(|o| o.request.tag == self.id) {
            return vec![];
        }
        let target = match sig {
            1 => self.size,
            _ if self.allow_short => -self.size,
            _ => Decimal::ZERO,
        };
        let pos = st.portfolio.position(self.exchange, &self.instrument).map(|p| p.qty).unwrap_or_default();
        let diff = target - pos;
        if diff.is_zero() {
            return vec![];
        }
        let side = if diff > Decimal::ZERO { Side::Buy } else { Side::Sell };
        // Re-evaluated every sample, so a rejected or partial order is retried.
        let why = if changed { "signal" } else { "reconcile" };
        vec![
            Action::Log(format!("{} {why} {} → target {target}", self.id, if sig > 0 { "up" } else { "down" })),
            Action::Place(OrderRequest::market(self.exchange, self.instrument.clone(), side, diff.abs()).with_tag(&self.id)),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn crossover() {
        let mut e = EmaCross::new("e".into(), ExchangeId::Binance, Instrument::spot("BTC", "USDT"), 2, 5, 1, dec!(1), false);
        let mut last = 0;
        for p in [100.0, 100.0, 100.0, 100.0, 100.0, 90.0, 85.0] {
            last = e.update(p);
        }
        assert_eq!(last, -1);
        for p in [100.0, 110.0, 120.0] {
            last = e.update(p);
        }
        assert_eq!(last, 1);
    }
}
