use super::*;

pub struct MarketMaker {
    id: String,
    exchange: ExchangeId,
    instrument: Instrument,
    half_spread_bps: Decimal,
    size: Decimal,
    max_inventory: Decimal,
    requote_bps: Decimal,
    skew_bps_per_unit: Decimal,
    last_fair: Option<Decimal>,
    last_quote_ms: i64,
    quotes: (Option<Decimal>, Option<Decimal>),
}

impl MarketMaker {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        exchange: ExchangeId,
        instrument: Instrument,
        half_spread_bps: Decimal,
        size: Decimal,
        max_inventory: Decimal,
        requote_bps: Decimal,
        skew_bps_per_unit: Decimal,
    ) -> Self {
        Self {
            id,
            exchange,
            instrument,
            half_spread_bps,
            size,
            max_inventory,
            requote_bps,
            skew_bps_per_unit,
            last_fair: None,
            last_quote_ms: 0,
            quotes: (None, None),
        }
    }

    fn requote(&mut self, st: &EngineState, now: i64) -> Vec<Action> {
        let Some(md) = st.market.get(self.exchange, &self.instrument) else { return vec![] };
        let Some(fair) = md.book.microprice() else { return vec![] };
        let moved = self.last_fair.map(|f| ((fair - f) / f).abs() > bps(self.requote_bps)).unwrap_or(true);
        let my_open = st.open_orders().filter(|o| o.request.tag == self.id).count();
        let stale = now - self.last_quote_ms > 30_000;
        if !moved && my_open > 0 && !stale {
            return vec![];
        }
        if now - self.last_quote_ms < 250 {
            return vec![];
        }
        if my_open > 0 {
            // Pull old quotes first; place replacements once they are confirmed gone,
            // so live quotes never stack (double exposure) while cancels are in flight.
            self.last_fair = None;
            return vec![Action::CancelMine];
        }
        let inv = st.portfolio.position(self.exchange, &self.instrument).map(|p| p.qty).unwrap_or_default();
        let skew = bps(self.skew_bps_per_unit) * inv * fair;
        let half = bps(self.half_spread_bps) * fair;
        let bid = tick_round(fair - half - skew);
        let ask = tick_round(fair + half - skew);
        let mut acts = vec![];
        // Never quote more than the remaining inventory allowance on each side.
        let bid_qty = self.size.min(self.max_inventory - inv);
        let ask_qty = self.size.min(self.max_inventory + inv);
        if bid_qty > Decimal::ZERO {
            acts.push(Action::Place(
                OrderRequest::limit(self.exchange, self.instrument.clone(), Side::Buy, bid_qty, bid).post_only().with_tag(&self.id),
            ));
        }
        if ask_qty > Decimal::ZERO {
            acts.push(Action::Place(
                OrderRequest::limit(self.exchange, self.instrument.clone(), Side::Sell, ask_qty, ask).post_only().with_tag(&self.id),
            ));
        }
        self.last_fair = Some(fair);
        self.last_quote_ms = now;
        self.quotes = (Some(bid), Some(ask));
        acts
    }
}

impl Strategy for MarketMaker {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> &'static str {
        "market_maker"
    }
    fn status(&self) -> String {
        match self.quotes {
            (Some(b), Some(a)) => format!("{} {} quoting {b} / {a}", self.exchange, self.instrument),
            _ => format!("{} {} waiting for book", self.exchange, self.instrument),
        }
    }
    fn on_market(&mut self, st: &EngineState, ev: &MarketEvent) -> Vec<Action> {
        match ev {
            MarketEvent::Book { exchange, instrument, .. } if *exchange == self.exchange && *instrument == self.instrument => {
                self.requote(st, tw_core::now_ms())
            }
            _ => vec![],
        }
    }
    fn on_order(&mut self, st: &EngineState, o: &Order) -> Vec<Action> {
        // Requote promptly after fills so inventory skew applies.
        if o.filled_qty > Decimal::ZERO {
            self.last_fair = None;
            return self.requote(st, tw_core::now_ms());
        }
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use tw_core::{BookUpdate, BookUpdateKind, Level, OrderType};

    #[test]
    fn quotes_both_sides_post_only() {
        let mut st = EngineState::new(&crate::Config::default());
        let i = Instrument::spot("BTC", "USDT");
        let ev = MarketEvent::Book {
            exchange: ExchangeId::Binance,
            instrument: i.clone(),
            update: BookUpdate {
                kind: BookUpdateKind::Snapshot,
                bids: vec![Level::new(dec!(100), dec!(1))],
                asks: vec![Level::new(dec!(100.2), dec!(1))],
                seq: None,
                ts_ms: 0,
            },
        };
        st.market.apply(&ev);
        let mut mm = MarketMaker::new("mm".into(), ExchangeId::Binance, i, dec!(10), dec!(0.1), dec!(1), dec!(2), dec!(5));
        let acts = mm.on_market(&st, &ev);
        let places: Vec<&OrderRequest> = acts.iter().filter_map(|a| if let Action::Place(r) = a { Some(r) } else { None }).collect();
        assert_eq!(places.len(), 2);
        assert!(places.iter().all(|r| r.order_type == OrderType::PostOnly && r.tag == "mm"));
        assert!(places[0].price.unwrap() < dec!(100.1) && places[1].price.unwrap() > dec!(100.1));
        // unchanged book right after: no requote
        assert!(mm.on_market(&st, &ev).is_empty());
    }
}
