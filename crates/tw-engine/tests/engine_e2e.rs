use rust_decimal_macros::dec;
use std::time::Duration;
use tw_core::*;
use tw_engine::strategy::StrategyConfig;
use tw_engine::{Command, Config, Engine};

fn book(ex: ExchangeId, bid: Decimal, ask: Decimal) -> MarketEvent {
    MarketEvent::Book {
        exchange: ex,
        instrument: Instrument::spot("BTC", "USDT"),
        update: BookUpdate {
            kind: BookUpdateKind::Snapshot,
            bids: vec![Level::new(bid, dec!(2))],
            asks: vec![Level::new(ask, dec!(2))],
            seq: None,
            ts_ms: now_ms(),
        },
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

/// Wait (up to 3 s) until the engine state satisfies `cond`.
async fn wait_for(h: &tw_engine::EngineHandle, what: &str, cond: impl Fn(&tw_engine::EngineState) -> bool) {
    for _ in 0..300 {
        if cond(&h.state.read()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test]
async fn paper_order_round_trip() {
    let mut cfg = Config::default();
    cfg.markets.truncate(2);
    let (engine, h) = Engine::new(cfg, false);
    let md = engine.market_sender();
    let task = tokio::spawn(engine.run());
    md.send(book(ExchangeId::Binance, dec!(100), dec!(101))).await.unwrap();
    settle().await;
    let i = Instrument::spot("BTC", "USDT");
    h.send(Command::Place(OrderRequest::market(ExchangeId::Binance, i.clone(), Side::Buy, dec!(1))));
    wait_for(&h, "first fill", |st| st.portfolio.position(ExchangeId::Binance, &i).is_some()).await;
    {
        let st = h.state.read();
        let p = st.portfolio.position(ExchangeId::Binance, &i).unwrap();
        assert_eq!(p.qty, dec!(1));
        assert_eq!(p.avg_entry, dec!(101));
        assert!(st.orders.values().any(|o| o.status == OrderStatus::Filled && o.paper));
    }
    // resting limit, then the market trades through it
    h.send(Command::Place(OrderRequest::limit(ExchangeId::Binance, i.clone(), Side::Sell, dec!(1), dec!(102))));
    settle().await;
    assert_eq!(h.state.read().open_orders().count(), 1);
    md.send(book(ExchangeId::Binance, dec!(103), dec!(104))).await.unwrap();
    settle().await;
    {
        let st = h.state.read();
        assert_eq!(st.open_orders().count(), 0);
        let p = st.portfolio.position(ExchangeId::Binance, &i).unwrap();
        assert!(p.qty.is_zero());
        assert_eq!(p.realized_pnl, dec!(1));
    }
    // kill switch blocks new orders
    h.send(Command::SetKillSwitch(true));
    h.send(Command::Place(OrderRequest::market(ExchangeId::Binance, i.clone(), Side::Buy, dec!(1))));
    settle().await;
    assert!(h.state.read().logs.iter().any(|l| l.msg.contains("kill switch engaged")));
    h.shutdown();
    tokio::time::timeout(Duration::from_secs(3), task).await.expect("engine shut down in time").expect("engine task ok");
}

#[tokio::test]
async fn smart_order_and_arb_strategy() {
    let mut cfg = Config::default();
    cfg.markets.truncate(2); // binance + okx
    cfg.taker_fee_bps = dec!(1);
    cfg.strategies = vec![StrategyConfig::CrossArb {
        id: "arb".into(),
        instrument: Instrument::spot("BTC", "USDT"),
        venues: vec![],
        min_net_bps: dec!(10),
        max_size: dec!(0.5),
        cooldown_ms: 60_000,
        enabled: true,
    }];
    let (engine, h) = Engine::new(cfg, false);
    let md = engine.market_sender();
    let task = tokio::spawn(engine.run());
    md.send(book(ExchangeId::Binance, dec!(100), dec!(101))).await.unwrap();
    md.send(book(ExchangeId::Okx, dec!(103), dec!(104))).await.unwrap();
    settle().await;
    {
        let st = h.state.read();
        let i = Instrument::spot("BTC", "USDT");
        assert_eq!(st.portfolio.position(ExchangeId::Binance, &i).unwrap().qty, dec!(0.5));
        assert_eq!(st.portfolio.position(ExchangeId::Okx, &i).unwrap().qty, dec!(-0.5));
        assert!(st.portfolio.summary(&st.market).realized.is_zero());
    }
    h.send(Command::SmartOrder { instrument: Instrument::spot("BTC", "USDT"), side: Side::Buy, qty: dec!(3), limit: None, venues: vec![] });
    settle().await;
    {
        let st = h.state.read();
        let i = Instrument::spot("BTC", "USDT");
        // 2 @101 on Binance (after arb took 0.5 there? book is static in paper) then 1 on OKX @104
        let total: Decimal = st.portfolio.positions.values().filter(|p| p.instrument == i).map(|p| p.qty).sum();
        assert_eq!(total, dec!(3));
    }
    // Top-of-book depth is 2 per venue, so a 2.5 position needs two passes.
    h.send(Command::FlattenAll);
    settle().await;
    h.send(Command::FlattenAll);
    settle().await;
    assert!(h.state.read().portfolio.positions.values().all(|p| p.qty.is_zero()));
    h.shutdown();
    tokio::time::timeout(Duration::from_secs(3), task).await.expect("engine shut down in time").expect("engine task ok");
}

/// Venue mock: reports a terminal fill with no average first, then the priced snapshot.
struct UnpricedThenPriced {
    polls: std::sync::atomic::AtomicU32,
}

#[async_trait::async_trait]
impl tw_exchanges::ExecutionClient for UnpricedThenPriced {
    fn exchange(&self) -> ExchangeId {
        ExchangeId::Binance
    }
    async fn place_order(&self, _c: &str, _r: &OrderRequest) -> anyhow::Result<tw_exchanges::PlaceAck> {
        Ok(tw_exchanges::PlaceAck { venue_id: "v1".into() })
    }
    async fn cancel_order(&self, _i: &Instrument, _c: &str, _v: Option<&str>) -> anyhow::Result<()> {
        Ok(())
    }
    async fn order_status(&self, _i: &Instrument, c: &str, _v: Option<&str>) -> anyhow::Result<tw_exchanges::VenueOrder> {
        let n = self.polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(tw_exchanges::VenueOrder {
            venue_id: "v1".into(),
            client_id: Some(c.into()),
            status: OrderStatus::Filled,
            filled_qty: dec!(1),
            avg_price: if n == 0 { None } else { Some(dec!(100.5)) },
            fee: None,
        })
    }
    async fn balances(&self) -> anyhow::Result<Vec<Balance>> {
        Ok(vec![])
    }
}

#[tokio::test]
async fn live_terminal_unpriced_fill_is_booked_once_priced() {
    let mut cfg = Config::default();
    cfg.markets.truncate(1);
    cfg.mode = tw_engine::Mode::Live;
    let (mut engine, h) = Engine::new(cfg, true);
    engine.set_live_client(std::sync::Arc::new(UnpricedThenPriced { polls: Default::default() }));
    let md = engine.market_sender();
    let task = tokio::spawn(engine.run());
    md.send(book(ExchangeId::Binance, dec!(100), dec!(101))).await.unwrap();
    settle().await;
    let i = Instrument::spot("BTC", "USDT");
    h.send(Command::Place(OrderRequest::limit(ExchangeId::Binance, i.clone(), Side::Buy, dec!(1), dec!(101))));
    // First poll (~1 s) is unpriced and must not close the order; the second books it.
    for _ in 0..600 {
        if h.state.read().portfolio.position(ExchangeId::Binance, &i).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    {
        let st = h.state.read();
        let p = st.portfolio.position(ExchangeId::Binance, &i).expect("fill booked after priced snapshot");
        assert_eq!(p.qty, dec!(1));
        assert_eq!(p.avg_entry, dec!(100.5));
        assert!(st.orders.values().any(|o| !o.paper && o.status == OrderStatus::Filled));
    }
    h.shutdown();
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
}
