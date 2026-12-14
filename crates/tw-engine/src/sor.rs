//! Smart order routing: split a parent order across venues by walking the
//! consolidated book, best effective price (after taker fees) first.

use crate::market::MarketState;
use rust_decimal::Decimal;
use tw_core::{ExchangeId, Instrument, OrderRequest, Side, TimeInForce};

#[derive(Debug, Clone, PartialEq)]
pub struct RouteLeg {
    pub exchange: ExchangeId,
    pub qty: Decimal,
    /// Worst price this leg needs to reach (used as the IOC limit).
    pub limit: Decimal,
}

/// Plan child orders for `qty` of `inst`, across `venues` (`None` = every venue;
/// `Some(&[])` = no eligible venue, so no legs).
/// `limit` caps the price we are willing to pay (buy) or accept (sell).
pub fn route(
    m: &MarketState,
    inst: &Instrument,
    side: Side,
    qty: Decimal,
    limit: Option<Decimal>,
    venues: Option<&[ExchangeId]>,
    fee_bps: Decimal,
) -> Vec<RouteLeg> {
    let fee = fee_bps / Decimal::from(10_000);
    // (effective price, raw price, qty, venue)
    let mut levels: Vec<(Decimal, Decimal, Decimal, ExchangeId)> = vec![];
    for (ex, md) in m.venues_for(inst) {
        if venues.is_some_and(|v| !v.contains(&ex)) {
            continue;
        }
        let lv = match side {
            Side::Buy => md.book.asks(50),
            Side::Sell => md.book.bids(50),
        };
        for l in lv {
            let eff = match side {
                Side::Buy => l.price * (Decimal::ONE + fee),
                Side::Sell => l.price * (Decimal::ONE - fee),
            };
            levels.push((eff, l.price, l.qty, ex));
        }
    }
    match side {
        Side::Buy => levels.sort_by_key(|a| a.0),
        Side::Sell => levels.sort_by_key(|l| std::cmp::Reverse(l.0)),
    }
    let mut legs: Vec<RouteLeg> = vec![];
    let mut left = qty;
    for (_, px, q, ex) in levels {
        if left.is_zero() {
            break;
        }
        if let Some(lim) = limit {
            if (side == Side::Buy && px > lim) || (side == Side::Sell && px < lim) {
                break;
            }
        }
        let take = left.min(q);
        left -= take;
        match legs.iter_mut().find(|l| l.exchange == ex) {
            Some(l) => {
                l.qty += take;
                l.limit = px;
            }
            None => legs.push(RouteLeg { exchange: ex, qty: take, limit: px }),
        }
    }
    legs
}

pub fn to_orders(inst: &Instrument, side: Side, legs: &[RouteLeg], tag: &str) -> Vec<OrderRequest> {
    legs.iter()
        .map(|l| OrderRequest::limit(l.exchange, inst.clone(), side, l.qty, l.limit).with_tif(TimeInForce::Ioc).with_tag(tag))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use tw_core::{BookUpdate, BookUpdateKind, Level, MarketEvent};

    fn add(m: &mut MarketState, ex: ExchangeId, asks: &[(Decimal, Decimal)]) {
        m.apply(&MarketEvent::Book {
            exchange: ex,
            instrument: Instrument::spot("BTC", "USDT"),
            update: BookUpdate {
                kind: BookUpdateKind::Snapshot,
                bids: vec![Level::new(dec!(90), dec!(1))],
                asks: asks.iter().map(|(p, q)| Level::new(*p, *q)).collect(),
                seq: None,
                ts_ms: 0,
            },
        });
    }

    #[test]
    fn splits_across_venues() {
        let mut m = MarketState::new(1, 1);
        add(&mut m, ExchangeId::Binance, &[(dec!(100), dec!(1)), (dec!(102), dec!(5))]);
        add(&mut m, ExchangeId::Okx, &[(dec!(101), dec!(2))]);
        let i = Instrument::spot("BTC", "USDT");
        let legs = route(&m, &i, Side::Buy, dec!(4), None, None, dec!(0));
        assert_eq!(legs.len(), 2);
        assert_eq!(legs[0], RouteLeg { exchange: ExchangeId::Binance, qty: dec!(2), limit: dec!(102) });
        assert_eq!(legs[1], RouteLeg { exchange: ExchangeId::Okx, qty: dec!(2), limit: dec!(101) });
        let capped = route(&m, &i, Side::Buy, dec!(4), Some(dec!(101)), None, dec!(0));
        assert_eq!(capped.iter().map(|l| l.qty).sum::<Decimal>(), dec!(3));
        assert_eq!(to_orders(&i, Side::Buy, &legs, "sor").len(), 2);
        assert!(route(&m, &i, Side::Buy, dec!(4), None, Some(&[]), dec!(0)).is_empty());
        let okx_only = route(&m, &i, Side::Buy, dec!(4), None, Some(&[ExchangeId::Okx]), dec!(0));
        assert_eq!(okx_only.len(), 1);
    }
}
