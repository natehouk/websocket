//! Paper exchange: simulated matching against live (or replayed) books.
//!
//! * Market / marketable-limit orders sweep the opposite side of the real book (taker fee).
//! * Resting orders fill when prints trade at or through their price, or when the
//!   opposite side of the book moves through them (maker fee).
//! * Post-only orders that would cross are rejected; FOK orders that can't fully fill are rejected.

use crate::config::PaperConfig;
use crate::market::MarketState;
use rust_decimal::Decimal;
use tw_core::{ExecEvent, Fill, Liquidity, MarketEvent, Order, OrderBook, OrderStatus, OrderType, Side, TimeInForce};

#[derive(Debug, Default)]
pub struct PaperExchange {
    pub cfg: PaperConfig,
    resting: Vec<Order>,
    seq: u64,
    /// Last crossing level (price, qty) each resting order filled against.
    book_consumed: std::collections::HashMap<String, (Decimal, Decimal)>,
}

impl PaperExchange {
    pub fn new(cfg: PaperConfig) -> Self {
        Self { cfg, resting: vec![], seq: 0, book_consumed: Default::default() }
    }

    pub fn resting(&self) -> &[Order] {
        &self.resting
    }

    fn fee(&self, notional: Decimal, liq: Liquidity) -> Decimal {
        let bps = match liq {
            Liquidity::Maker => self.cfg.maker_fee_bps,
            Liquidity::Taker => self.cfg.taker_fee_bps,
        };
        notional * bps / Decimal::from(10_000)
    }

    fn fill(&mut self, o: &Order, price: Decimal, qty: Decimal, liq: Liquidity) -> Fill {
        self.seq += 1;
        Fill {
            client_id: o.client_id.clone(),
            exchange: o.request.exchange,
            instrument: o.request.instrument.clone(),
            side: o.request.side,
            price,
            qty,
            fee: self.fee(price * qty, liq),
            liquidity: liq,
            ts_ms: tw_core::now_ms(),
            trade_id: Some(format!("paper-{}", self.seq)),
        }
    }

    fn update(o: &Order, status: OrderStatus, reason: Option<String>) -> ExecEvent {
        let mut u = o.clone();
        u.status = status;
        u.reject_reason = reason;
        u.updated_ms = tw_core::now_ms();
        ExecEvent::OrderUpdate(u)
    }

    /// Walk the opposite side up to `limit`, returning (qty, vwap).
    fn take(book: &OrderBook, side: Side, qty: Decimal, limit: Option<Decimal>) -> (Decimal, Decimal) {
        let levels = match side {
            Side::Buy => book.asks(500),
            Side::Sell => book.bids(500),
        };
        let mut left = qty;
        let mut cost = Decimal::ZERO;
        for l in levels {
            if left.is_zero() {
                break;
            }
            if let Some(lim) = limit {
                if (side == Side::Buy && l.price > lim) || (side == Side::Sell && l.price < lim) {
                    break;
                }
            }
            let q = left.min(l.qty);
            cost += q * l.price;
            left -= q;
        }
        let filled = qty - left;
        (filled, if filled.is_zero() { Decimal::ZERO } else { cost / filled })
    }

    pub fn submit(&mut self, order: &Order, market: &MarketState) -> Vec<ExecEvent> {
        let r = &order.request;
        let Some(md) = market.get(r.exchange, &r.instrument) else {
            return vec![Self::update(order, OrderStatus::Rejected, Some("no market".into()))];
        };
        let book = &md.book;
        if book.is_empty() {
            return vec![Self::update(order, OrderStatus::Rejected, Some("no book yet".into()))];
        }
        let opp = book.best(r.side.opposite()).map(|l| l.price);
        let crosses = match (r.price, opp) {
            (Some(p), Some(o)) => (r.side == Side::Buy && p >= o) || (r.side == Side::Sell && p <= o),
            _ => false,
        };
        if r.order_type == OrderType::PostOnly && r.tif != TimeInForce::Gtc {
            return vec![Self::update(order, OrderStatus::Rejected, Some("post-only needs GTC".into()))];
        }
        let mut out = vec![Self::update(order, OrderStatus::New, None)];
        match r.order_type {
            OrderType::PostOnly if crosses => {
                return vec![Self::update(order, OrderStatus::Rejected, Some("post-only would cross".into()))];
            }
            OrderType::PostOnly => {
                self.rest(order);
                return out;
            }
            _ => {}
        }
        let limit = if r.order_type == OrderType::Market { None } else { r.price };
        let (q, vwap) = Self::take(book, r.side, r.qty, limit);
        if r.tif == TimeInForce::Fok && q < r.qty {
            return vec![Self::update(order, OrderStatus::Rejected, Some("FOK not fully fillable".into()))];
        }
        if r.order_type == OrderType::Market && q.is_zero() {
            return vec![Self::update(order, OrderStatus::Rejected, Some("no liquidity".into()))];
        }
        if !q.is_zero() {
            let f = self.fill(order, vwap, q, Liquidity::Taker);
            out.push(ExecEvent::Fill(f));
        }
        let remaining = r.qty - q;
        if !remaining.is_zero() {
            if r.order_type == OrderType::Market || r.tif != TimeInForce::Gtc {
                let mut o = order.clone();
                o.filled_qty = q;
                out.push(Self::update(&o, OrderStatus::Canceled, Some("IOC remainder".into())));
            } else {
                let mut o = order.clone();
                o.filled_qty = q;
                self.rest(&o);
            }
        }
        out
    }

    fn rest(&mut self, o: &Order) {
        let mut o = o.clone();
        o.status = OrderStatus::New;
        self.resting.push(o);
    }

    pub fn cancel(&mut self, client_id: &str) -> Option<ExecEvent> {
        let i = self.resting.iter().position(|o| o.client_id == client_id)?;
        let o = self.resting.remove(i);
        Some(Self::update(&o, OrderStatus::Canceled, None))
    }

    /// Match resting orders against new market data.
    pub fn on_market(&mut self, ev: &MarketEvent, market: &MarketState) -> Vec<ExecEvent> {
        if self.resting.is_empty() {
            return vec![];
        }
        let mut out = vec![];
        let mut done = vec![];
        let resting = std::mem::take(&mut self.resting);
        let mut keep = Vec::with_capacity(resting.len());
        for mut o in resting {
            let r = &o.request;
            let px = r.price.unwrap_or_default();
            let mut fill_qty = Decimal::ZERO;
            match ev {
                MarketEvent::Trade(t) if t.exchange == r.exchange && t.instrument == r.instrument => {
                    // Through our price fills; at our price only when the aggressor hit
                    // our side (a buy-aggressor print at our bid didn't trade with us).
                    let through = match r.side {
                        Side::Buy => t.price < px || (t.price == px && t.side != Some(Side::Buy)),
                        Side::Sell => t.price > px || (t.price == px && t.side != Some(Side::Sell)),
                    };
                    if through {
                        fill_qty = (t.qty * self.cfg.fill_ratio).min(o.remaining());
                    }
                }
                MarketEvent::Book { exchange, instrument, .. } if *exchange == r.exchange && *instrument == r.instrument => {
                    if let Some(md) = market.get(r.exchange, &r.instrument) {
                        let opp = md.book.best(r.side.opposite());
                        if opp.is_none() {
                            // Opposite side emptied: any returning liquidity is new.
                            self.book_consumed.remove(&o.client_id);
                        }
                        if let Some(l) = opp {
                            let through = match r.side {
                                Side::Buy => l.price < px,
                                Side::Sell => l.price > px,
                            };
                            // Liquidity at a crossing level is consumed once: unchanged or
                            // shrinking quantity adds nothing; growth adds only the increase.
                            // Once the level stops crossing, the marker resets.
                            if !through {
                                self.book_consumed.remove(&o.client_id);
                            } else {
                                let fresh = match self.book_consumed.get(&o.client_id) {
                                    Some((p, seen)) if *p == l.price => (l.qty - *seen).max(Decimal::ZERO),
                                    _ => l.qty,
                                };
                                self.book_consumed.insert(o.client_id.clone(), (l.price, l.qty));
                                fill_qty = fresh.min(o.remaining());
                            }
                        }
                    }
                }
                _ => {}
            }
            if !fill_qty.is_zero() {
                let f = self.fill(&o, px, fill_qty, Liquidity::Maker);
                o.filled_qty += fill_qty;
                out.push(ExecEvent::Fill(f));
            }
            if o.remaining().is_zero() {
                done.push(o.client_id.clone());
            } else {
                keep.push(o);
            }
        }
        self.resting = keep;
        for id in done {
            self.book_consumed.remove(&id);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use tw_core::{BookUpdate, BookUpdateKind, ExchangeId, Instrument, Level, OrderRequest, Trade};

    fn market() -> MarketState {
        let mut m = MarketState::new(10, 10);
        m.apply(&MarketEvent::Book {
            exchange: ExchangeId::Binance,
            instrument: Instrument::spot("BTC", "USDT"),
            update: BookUpdate {
                kind: BookUpdateKind::Snapshot,
                bids: vec![Level::new(dec!(99), dec!(1)), Level::new(dec!(98), dec!(1))],
                asks: vec![Level::new(dec!(101), dec!(1)), Level::new(dec!(102), dec!(1))],
                seq: None,
                ts_ms: 0,
            },
        });
        m
    }

    fn order(req: OrderRequest) -> Order {
        Order::new("p1".into(), req, true)
    }

    fn fills(ev: &[ExecEvent]) -> Vec<&Fill> {
        ev.iter().filter_map(|e| if let ExecEvent::Fill(f) = e { Some(f) } else { None }).collect()
    }

    #[test]
    fn market_sweeps_with_taker_fee() {
        let m = market();
        let mut p = PaperExchange::new(PaperConfig { taker_fee_bps: dec!(10), ..Default::default() });
        let o = order(OrderRequest::market(ExchangeId::Binance, Instrument::spot("BTC", "USDT"), Side::Buy, dec!(1.5)));
        let ev = p.submit(&o, &m);
        let f = fills(&ev);
        assert_eq!(f[0].qty, dec!(1.5));
        assert_eq!(f[0].price.round_dp(4), dec!(101.3333));
        assert_eq!(f[0].fee.round_dp(4), dec!(0.1520));
        assert!(p.resting().is_empty());
    }

    #[test]
    fn limit_rests_then_fills_on_trade() {
        let m = market();
        let mut p = PaperExchange::new(PaperConfig::default());
        let i = Instrument::spot("BTC", "USDT");
        let o = order(OrderRequest::limit(ExchangeId::Binance, i.clone(), Side::Buy, dec!(2), dec!(100)));
        assert!(fills(&p.submit(&o, &m)).is_empty());
        assert_eq!(p.resting().len(), 1);
        let t = MarketEvent::Trade(Trade {
            exchange: ExchangeId::Binance,
            instrument: i,
            price: dec!(100),
            qty: dec!(0.5),
            side: Some(Side::Sell),
            ts_ms: 0,
            id: None,
        });
        // a buy-aggressor print at our bid price does not fill our resting buy
        let lifted = MarketEvent::Trade(Trade {
            exchange: ExchangeId::Binance,
            instrument: Instrument::spot("BTC", "USDT"),
            price: dec!(100),
            qty: dec!(0.5),
            side: Some(Side::Buy),
            ts_ms: 0,
            id: None,
        });
        assert!(fills(&p.on_market(&lifted, &m)).is_empty());
        let ev = p.on_market(&t, &m);
        assert_eq!(fills(&ev)[0].qty, dec!(0.5));
        assert_eq!(fills(&ev)[0].liquidity, Liquidity::Maker);
        assert_eq!(p.resting()[0].remaining(), dec!(1.5));
        assert!(p.cancel("p1").is_some());
    }

    #[test]
    fn post_only_and_fok() {
        let m = market();
        let mut p = PaperExchange::new(PaperConfig::default());
        let i = Instrument::spot("BTC", "USDT");
        let po = order(OrderRequest::limit(ExchangeId::Binance, i.clone(), Side::Buy, dec!(1), dec!(101)).post_only());
        assert!(matches!(&p.submit(&po, &m)[0], ExecEvent::OrderUpdate(o) if o.status == OrderStatus::Rejected));
        let fok = order(OrderRequest::limit(ExchangeId::Binance, i, Side::Buy, dec!(5), dec!(102)).with_tif(TimeInForce::Fok));
        assert!(matches!(&p.submit(&fok, &m)[0], ExecEvent::OrderUpdate(o) if o.status == OrderStatus::Rejected));
    }
}
