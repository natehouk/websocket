use super::*;
use tw_core::TimeInForce;

pub struct CrossArb {
    id: String,
    instrument: Instrument,
    venues: Vec<ExchangeId>,
    min_net_bps: Decimal,
    max_size: Decimal,
    cooldown_ms: i64,
    last_fire_ms: i64,
    fired: u64,
    last_seen: Option<String>,
}

impl CrossArb {
    pub fn new(
        id: String,
        instrument: Instrument,
        venues: Vec<ExchangeId>,
        min_net_bps: Decimal,
        max_size: Decimal,
        cooldown_ms: i64,
    ) -> Self {
        Self { id, instrument, venues, min_net_bps, max_size, cooldown_ms, last_fire_ms: 0, fired: 0, last_seen: None }
    }
}

impl Strategy for CrossArb {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> &'static str {
        "cross_arb"
    }
    fn status(&self) -> String {
        format!("{} fired {}x · best {}", self.instrument, self.fired, self.last_seen.clone().unwrap_or_else(|| "-".into()))
    }
    fn on_market(&mut self, st: &EngineState, ev: &MarketEvent) -> Vec<Action> {
        let MarketEvent::Book { instrument, .. } = ev else { return vec![] };
        if *instrument != self.instrument {
            return vec![];
        }
        let now = tw_core::now_ms();
        let best = st
            .market
            .arbs(st.taker_fee_bps)
            .into_iter()
            .filter(|a| a.instrument == self.instrument)
            .find(|a| self.venues.is_empty() || (self.venues.contains(&a.buy_ex) && self.venues.contains(&a.sell_ex)));
        let Some(a) = best else {
            self.last_seen = None; // cross gone; keep the fire count
            return vec![];
        };
        self.last_seen = Some(format!("{}→{} {}bps", a.buy_ex.short(), a.sell_ex.short(), a.net_bps));
        if a.net_bps < self.min_net_bps || now - self.last_fire_ms < self.cooldown_ms {
            return vec![];
        }
        let size = a.size.min(self.max_size);
        if size.is_zero() {
            return vec![];
        }
        self.last_fire_ms = now;
        self.fired += 1;
        vec![
            Action::Log(format!(
                "arb {} buy {} @{} sell {} @{} net {}bps",
                self.instrument, a.buy_ex, a.buy_px, a.sell_ex, a.sell_px, a.net_bps
            )),
            // Both legs pass risk or neither is sent — never leg in on one side only.
            Action::PlaceGroup(vec![
                OrderRequest::limit(a.buy_ex, self.instrument.clone(), Side::Buy, size, a.buy_px)
                    .with_tif(TimeInForce::Ioc)
                    .with_tag(&self.id),
                OrderRequest::limit(a.sell_ex, self.instrument.clone(), Side::Sell, size, a.sell_px)
                    .with_tif(TimeInForce::Ioc)
                    .with_tag(&self.id),
            ]),
        ]
    }
    fn on_stop(&mut self) -> Vec<Action> {
        vec![]
    }
}
