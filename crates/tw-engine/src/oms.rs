//! Order-management helpers: ids and live-order reconciliation.

use rust_decimal::Decimal;
use tw_core::{Fill, Liquidity, Order};
use tw_exchanges::VenueOrder;

/// Client order ids: `tw<session-ms><seq>` — alphanumeric, ≤ 32 chars, valid on every venue.
#[derive(Debug)]
pub struct IdGen {
    prefix: String,
    n: u64,
}

impl Default for IdGen {
    fn default() -> Self {
        Self { prefix: format!("tw{}", tw_core::now_ms()), n: 0 }
    }
}

impl IdGen {
    pub fn next_id(&mut self) -> String {
        self.n += 1;
        format!("{}{:06}", self.prefix, self.n)
    }
}

/// Turn a venue status snapshot into the incremental fill since our last view.
/// `allow_fallback`: when the venue gives no average, price the slice at the order's
/// limit (or prior average) instead of deferring. The engine enables this only after
/// several unpriced polls, so real averages win whenever the venue reports them.
pub fn incremental_fill(o: &Order, vo: &VenueOrder, allow_fallback: bool) -> Option<Fill> {
    let delta = vo.filled_qty - o.filled_qty;
    if delta <= Decimal::ZERO {
        return None;
    }
    let venue_avg = vo.avg_price.filter(|p| *p > Decimal::ZERO);
    let px = match venue_avg {
        // Venue average is cumulative: new slice = (total notional now - notional seen) / delta.
        Some(avg) => {
            let p = ((avg * vo.filled_qty) - (o.avg_price * o.filled_qty)) / delta;
            // Rounded or inconsistent averages: never book a zero or negative price.
            if p > Decimal::ZERO {
                p
            } else {
                avg
            }
        }
        // No venue average: price the new slice itself at the fallback (limit or prior
        // average), never back-solved as if the fallback were cumulative. Otherwise defer:
        // our filled qty is unchanged, so a later priced snapshot still produces this fill.
        None if allow_fallback => o.request.price.filter(|p| *p > Decimal::ZERO).or((o.avg_price > Decimal::ZERO).then_some(o.avg_price))?,
        None => return None,
    };
    // Signed: a negative delta is a rebate adjustment, not something to drop.
    let fee = vo.fee.map(|f| f - o.fees).unwrap_or_default();
    Some(Fill {
        client_id: o.client_id.clone(),
        exchange: o.request.exchange,
        instrument: o.request.instrument.clone(),
        side: o.request.side,
        price: px,
        qty: delta,
        fee,
        liquidity: Liquidity::Taker,
        ts_ms: tw_core::now_ms(),
        trade_id: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use tw_core::{ExchangeId, Instrument, OrderRequest, OrderStatus, Side};

    #[test]
    fn ids_are_unique_and_short() {
        let mut g = IdGen::default();
        let a = g.next_id();
        let b = g.next_id();
        assert_ne!(a, b);
        assert!(a.len() <= 32 && a.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn incremental() {
        let req = OrderRequest::limit(ExchangeId::Okx, Instrument::spot("BTC", "USDT"), Side::Buy, dec!(3), dec!(100));
        let mut o = Order::new("x".into(), req, false);
        let vo = |q, p| VenueOrder {
            venue_id: "v".into(),
            client_id: None,
            status: OrderStatus::PartiallyFilled,
            filled_qty: q,
            avg_price: Some(p),
            fee: None,
        };
        let f1 = incremental_fill(&o, &vo(dec!(1), dec!(100)), true).unwrap();
        o.apply_fill(&f1);
        let f2 = incremental_fill(&o, &vo(dec!(3), dec!(99)), true).unwrap();
        assert_eq!(f2.qty, dec!(2));
        assert_eq!(f2.price, dec!(98.5));
        o.apply_fill(&f2);
        assert!(incremental_fill(&o, &vo(dec!(3), dec!(99)), true).is_none());
    }

    #[test]
    fn fallback_prices_the_slice_not_the_cumulative_average() {
        let req = OrderRequest::limit(ExchangeId::Okx, Instrument::spot("BTC", "USDT"), Side::Buy, dec!(1), dec!(101));
        let mut o = Order::new("s".into(), req, false);
        o.apply_fill(&Fill {
            client_id: "s".into(),
            exchange: ExchangeId::Okx,
            instrument: Instrument::spot("BTC", "USDT"),
            side: Side::Buy,
            price: dec!(90),
            qty: dec!(0.9),
            fee: dec!(0),
            liquidity: Liquidity::Taker,
            ts_ms: 0,
            trade_id: None,
        });
        let vo = VenueOrder {
            venue_id: "v".into(),
            client_id: None,
            status: OrderStatus::Filled,
            filled_qty: dec!(1),
            avg_price: None,
            fee: None,
        };
        assert!(incremental_fill(&o, &vo, false).is_none());
        assert_eq!(incremental_fill(&o, &vo, true).unwrap().price, dec!(101)); // not 200
    }

    #[test]
    fn unpriced_fill_is_deferred_not_zero() {
        let req = OrderRequest::market(ExchangeId::Okx, Instrument::spot("BTC", "USDT"), Side::Buy, dec!(1));
        let o = Order::new("m".into(), req, false);
        let mut vo = VenueOrder {
            venue_id: "v".into(),
            client_id: None,
            status: OrderStatus::PartiallyFilled,
            filled_qty: dec!(0.5),
            avg_price: None,
            fee: None,
        };
        assert!(incremental_fill(&o, &vo, true).is_none()); // no price anywhere
        vo.avg_price = Some(dec!(100));
        assert_eq!(incremental_fill(&o, &vo, true).unwrap().price, dec!(100));
    }

    #[test]
    fn missing_average_never_books_zero_price() {
        let req = OrderRequest::market(ExchangeId::Okx, Instrument::spot("BTC", "USDT"), Side::Buy, dec!(1));
        let mut o = Order::new("m".into(), req, false);
        o.apply_fill(&Fill {
            client_id: "m".into(),
            exchange: ExchangeId::Okx,
            instrument: Instrument::spot("BTC", "USDT"),
            side: Side::Buy,
            price: dec!(100),
            qty: dec!(0.5),
            fee: dec!(0),
            liquidity: Liquidity::Taker,
            ts_ms: 0,
            trade_id: None,
        });
        let vo = VenueOrder {
            venue_id: "v".into(),
            client_id: None,
            status: OrderStatus::Canceled,
            filled_qty: dec!(0.6),
            avg_price: None,
            fee: None,
        };
        let f = incremental_fill(&o, &vo, true).unwrap();
        assert!(f.price > Decimal::ZERO);
    }
}
