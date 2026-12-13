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
        let lim = tick_round(match self.side {
            Side::Buy => t * (Decimal::ONE + bps(self.limit_bps)),
            Side::Sell => t * (Decimal::ONE - bps(self.limit_bps)),
        });
        let remaining_slices = Decimal::from(self.slices - self.sent);
        let qty = ((self.total - self.filled) / remaining_slices).round_dp(8);
        self.sent += 1;
        if qty <= Decimal::ZERO {
            return vec![];
        }
        vec![Action::Place(
            OrderRequest::limit(self.exchange, self.instrument.clone(), self.side, qty, lim).with_tif(TimeInForce::Ioc).with_tag(&self.id),
        )]
    }
    fn on_order(&mut self, _st: &EngineState, o: &Order) -> Vec<Action> {
        if o.status.is_terminal() {
            self.filled += o.filled_qty;
        }
        vec![]
    }
}
