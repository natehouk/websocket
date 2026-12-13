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
pub fn incremental_fill(o: &Order, vo: &VenueOrder) -> Option<Fill> {
    let delta = vo.filled_qty - o.filled_qty;
    if delta <= Decimal::ZERO {
        return None;
    }
    let avg = vo.avg_price.unwrap_or(o.request.price.unwrap_or_default());
    // Price of the new slice = (total notional now - notional seen) / delta.
    let px = ((avg * vo.filled_qty) - (o.avg_price * o.filled_qty)) / delta;
    let fee = vo.fee.map(|f| (f - o.fees).max(Decimal::ZERO)).unwrap_or_default();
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
        let f1 = incremental_fill(&o, &vo(dec!(1), dec!(100))).unwrap();
        o.apply_fill(&f1);
        let f2 = incremental_fill(&o, &vo(dec!(3), dec!(99))).unwrap();
        assert_eq!(f2.qty, dec!(2));
        assert_eq!(f2.price, dec!(98.5));
        o.apply_fill(&f2);
        assert!(incremental_fill(&o, &vo(dec!(3), dec!(99))).is_none());
    }
}
