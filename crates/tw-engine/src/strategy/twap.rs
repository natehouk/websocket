use super::*;
use tw_core::TimeInForce;

pub struct Twap {
    id: String,
    exchange: ExchangeId,
    instrument: Instrument,
    side: Side,
    total: Decimal,
    duration_ms: i64,
    slices: u32,
    limit_bps: Decimal,
    start_ms: Option<i64>,
    sent: u32,
    filled: Decimal,
    /// Cumulative filled qty per child order, updated on every report (partial or terminal).
    child_filled: std::collections::HashMap<String, Decimal>,
}

impl Twap {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        exchange: ExchangeId,
        instrument: Instrument,
        side: Side,
        total: Decimal,
        duration_secs: i64,
        slices: u32,
        limit_bps: Decimal,
    ) -> Self {
        Self {
            id,
            exchange,
            instrument,
            side,
            total,
            duration_ms: duration_secs.max(1) * 1000,
            slices: slices.max(1),
            limit_bps,
            start_ms: None,
            sent: 0,
            filled: Decimal::ZERO,
            child_filled: Default::default(),
        }
    }
}

impl Strategy for Twap {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> &'static str {
        "twap"
    }
    fn status(&self) -> String {
        format!(
            "{} {} {}: slice {}/{} · filled {}/{}",
            self.exchange, self.side, self.instrument, self.sent, self.slices, self.filled, self.total
        )
    }
    fn on_timer(&mut self, st: &EngineState, now: i64) -> Vec<Action> {
        let start = *self.start_ms.get_or_insert(now);
        if self.sent >= self.slices || self.filled >= self.total {
            return vec![];
        }
        let due = ((now - start) * self.slices as i64 / self.duration_ms) as u32 + 1;
        if self.sent >= due.min(self.slices) {
            return vec![];
        }
        let Some(md) = st.market.get(self.exchange, &self.instrument) else { return vec![] };
        let touch = match self.side {
            Side::Buy => md.ask(),
            Side::Sell => md.bid(),
        };
        let Some(t) = touch else { return vec![] };
        // Round toward the touch so rounding never loosens the slippage cap.
        let lim = match self.side {
            Side::Buy => tick_round_toward(t * (Decimal::ONE + bps(self.limit_bps)), false),
            Side::Sell => tick_round_toward(t * (Decimal::ONE - bps(self.limit_bps)), true),
        };
        // Slices still working count against what is left to send.
        let working: Decimal = st.open_orders().filter(|o| o.request.tag == self.id).map(|o| o.remaining()).sum();
        let remaining_slices = Decimal::from(self.slices - self.sent);
        let qty = ((self.total - self.filled - working) / remaining_slices).round_dp(8);
        self.sent += 1;
        if qty <= Decimal::ZERO {
            return vec![];
        }
        vec![Action::Place(
            OrderRequest::limit(self.exchange, self.instrument.clone(), self.side, qty, lim).with_tif(TimeInForce::Ioc).with_tag(&self.id),
        )]
    }
    fn on_order(&mut self, _st: &EngineState, o: &Order) -> Vec<Action> {
        // Cumulative per child, so partial fills count immediately and repeats never double-count.
        let prev = self.child_filled.insert(o.client_id.clone(), o.filled_qty).unwrap_or_default();
        if o.filled_qty > prev {
            self.filled += o.filled_qty - prev;
        } else {
            self.child_filled.insert(o.client_id.clone(), prev);
        }
        vec![]
    }
}
