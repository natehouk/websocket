//! The engine event loop. Single writer of [`EngineState`]; UIs read it through
//! [`EngineHandle::state`] and talk back with [`Command`]s.

use crate::alerts::AlertRule;
use crate::config::{Config, Mode};
use crate::journal::Journal;
use crate::oms::{incremental_fill, IdGen};
use crate::paper::PaperExchange;
use crate::risk::RiskManager;
use crate::sor;
use crate::state::{EngineState, LogLevel, StrategyInfo};
use crate::strategy::{Action, Strategy};
use parking_lot::RwLock;
use rust_decimal::Decimal;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tw_core::{Balance, ClientOrderId, ExchangeId, ExecEvent, Instrument, MarketEvent, Order, OrderRequest, OrderStatus, Side};
use tw_exchanges::{Credentials, ExecutionClient, FeedHandle, VenueOrder};

#[derive(Debug, Clone)]
pub enum Command {
    Place(OrderRequest),
    Cancel(ClientOrderId),
    CancelAll,
    /// Route a parent order across venues by best effective price (IOC legs).
    SmartOrder {
        instrument: Instrument,
        side: Side,
        qty: Decimal,
        limit: Option<Decimal>,
        venues: Vec<ExchangeId>,
    },
    /// Market-close every open position (reduce-only).
    FlattenAll,
    SetKillSwitch(bool),
    ToggleStrategy(String),
    AddAlert(AlertRule),
    RefreshBalances,
    Shutdown,
}

enum Internal {
    Placed { client_id: String, venue_id: String },
    PlaceFailed { client_id: String, err: String },
    Status { client_id: String, vo: VenueOrder },
    StatusFailed { client_id: String },
    CancelFailed { client_id: String, err: String },
    Balances { exchange: ExchangeId, res: Result<Vec<Balance>, String> },
}

#[derive(Clone)]
pub struct EngineHandle {
    pub state: Arc<RwLock<EngineState>>,
    cmd: mpsc::UnboundedSender<Command>,
    shutdown: watch::Sender<bool>,
}

impl EngineHandle {
    pub fn send(&self, c: Command) {
        let _ = self.cmd.send(c);
    }
    pub fn shutdown(&self) {
        let _ = self.cmd.send(Command::Shutdown);
        let _ = self.shutdown.send(true);
    }
}

struct Slot {
    s: Box<dyn Strategy>,
    enabled: bool,
}

pub struct Engine {
    cfg: Config,
    state: Arc<RwLock<EngineState>>,
    risk: RiskManager,
    paper: PaperExchange,
    ids: IdGen,
    live: HashMap<ExchangeId, Arc<dyn ExecutionClient>>,
    strategies: Vec<Slot>,
    journal: Option<Journal>,
    recorder: Option<Journal>,
    md_tx: mpsc::Sender<MarketEvent>,
    md_rx: mpsc::Receiver<MarketEvent>,
    cmd_rx: mpsc::UnboundedReceiver<Command>,
    int_tx: mpsc::UnboundedSender<Internal>,
    int_rx: mpsc::UnboundedReceiver<Internal>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    feeds: Vec<FeedHandle>,
    polling: HashSet<String>,
    /// Live orders the user/strategy wants cancelled. Kept until the order is
    /// terminal or definitively rejected; reconciliation re-sends the cancel.
    cancel_wanted: HashSet<String>,
    /// Consecutive polls that reported executed qty without an average price.
    unpriced_polls: HashMap<String, u32>,
    ticks: u64,
}

impl Engine {
    /// `allow_live` is the CLI's explicit opt-in; live trading also needs `mode = "live"` in config.
    pub fn new(cfg: Config, allow_live: bool) -> (Engine, EngineHandle) {
        let mut cfg = cfg;
        if cfg.mode == Mode::Live && !allow_live {
            cfg.mode = Mode::Paper;
        }
        let mut st = EngineState::new(&cfg);
        let mut live: HashMap<ExchangeId, Arc<dyn ExecutionClient>> = HashMap::new();
        if cfg.mode == Mode::Live {
            let venues: HashSet<ExchangeId> = cfg.markets.iter().map(|m| m.exchange).collect();
            for ex in venues {
                if !tw_exchanges::supports_execution(ex) {
                    st.log(LogLevel::Warn, format!("{ex}: no execution client; market data only"));
                    continue;
                }
                match Credentials::from_env(ex) {
                    Some(c) => {
                        if let Some(client) = tw_exchanges::execution_client(ex, c, cfg.testnet) {
                            live.insert(ex, client);
                            st.live_venues.push(ex);
                        }
                    }
                    None => {
                        let [k, s, _] = Credentials::env_var_names(ex);
                        st.log(LogLevel::Warn, format!("{ex}: set {k} and {s} to trade live"));
                    }
                }
            }
            st.live_venues.sort();
            st.log(LogLevel::Warn, format!("LIVE TRADING on: {:?}{}", st.live_venues, if cfg.testnet { " (testnet)" } else { "" }));
        } else {
            st.log(LogLevel::Info, "paper trading mode — no real orders will be sent");
        }
        let strategies: Vec<Slot> = cfg.strategies.iter().map(|c| Slot { s: c.build(), enabled: c.enabled() }).collect();
        let journal = cfg.journal_dir.as_ref().and_then(|d| {
            let p = d.join(format!("session-{}.jsonl", chrono::Utc::now().format("%Y%m%d-%H%M%S")));
            Journal::open(&p).map_err(|e| st.log(LogLevel::Error, format!("journal: {e}"))).ok()
        });
        let recorder =
            cfg.record_path.as_ref().and_then(|p| Journal::open(p).map_err(|e| st.log(LogLevel::Error, format!("recorder: {e}"))).ok());
        st.recording = recorder.is_some();
        let state = Arc::new(RwLock::new(st));
        let (md_tx, md_rx) = mpsc::channel(65_536);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (int_tx, int_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = EngineHandle { state: state.clone(), cmd: cmd_tx, shutdown: shutdown_tx.clone() };
        let engine = Engine {
            risk: RiskManager::new(cfg.risk.clone()),
            paper: PaperExchange::new(cfg.paper.clone()),
            cfg,
            state,
            ids: IdGen::default(),
            live,
            strategies,
            journal,
            recorder,
            md_tx,
            md_rx,
            cmd_rx,
            int_tx,
            int_rx,
            shutdown_tx,
            shutdown_rx,
            feeds: vec![],
            polling: HashSet::new(),
            cancel_wanted: HashSet::new(),
            unpriced_polls: HashMap::new(),
            ticks: 0,
        };
        (engine, handle)
    }

    /// Connect to every configured venue.
    pub fn spawn_feeds(&mut self) {
        for m in self.cfg.markets.clone() {
            let h = tw_exchanges::market_data_protocols(m.exchange, &m.instruments, self.md_tx.clone(), self.shutdown_rx.clone());
            self.feeds.extend(h);
        }
        let n = self.feeds.len();
        self.state.write().log(LogLevel::Info, format!("started {n} market-data connections"));
    }

    /// Feed a recording instead of live venues.
    pub fn spawn_replay(&mut self, path: PathBuf, speed: f64) {
        let tx = self.md_tx.clone();
        let rx = self.shutdown_rx.clone();
        self.state.write().log(LogLevel::Info, format!("replaying {} at {speed}x", path.display()));
        tw_exchanges::ensure_crypto_provider();
        let task = crate::replay::spawn_replay(path.clone(), speed, tx, rx);
        let state = self.state.clone();
        tokio::spawn(async move {
            let (lvl, msg) = match task.await {
                Ok(Ok(n)) => (LogLevel::Info, format!("replay finished: {n} events from {}", path.display())),
                Ok(Err(e)) => (LogLevel::Error, format!("replay {} failed: {e:#}", path.display())),
                Err(e) => (LogLevel::Error, format!("replay task panicked: {e}")),
            };
            state.write().log(lvl, msg);
        });
    }

    /// Register a live execution client directly (custom venues, tests). Only takes
    /// effect in live mode.
    pub fn set_live_client(&mut self, client: Arc<dyn ExecutionClient>) {
        if self.cfg.mode != Mode::Live {
            return;
        }
        let ex = client.exchange();
        self.live.insert(ex, client);
        let mut st = self.state.write();
        if !st.live_venues.contains(&ex) {
            st.live_venues.push(ex);
        }
    }

    /// Sender for injecting market events (tests, custom feeds).
    pub fn market_sender(&self) -> mpsc::Sender<MarketEvent> {
        self.md_tx.clone()
    }

    pub async fn run(mut self) {
        self.publish_strategies();
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut shutdown = self.shutdown_rx.clone();
        loop {
            tokio::select! {
                Some(ev) = self.md_rx.recv() => {
                    self.on_market(ev);
                    // Drain a burst before yielding so UIs see coherent frames.
                    for _ in 0..512 {
                        match self.md_rx.try_recv() {
                            Ok(ev) => self.on_market(ev),
                            Err(_) => break,
                        }
                    }
                }
                Some(c) = self.cmd_rx.recv() => {
                    if matches!(c, Command::Shutdown) { break; }
                    self.on_command(c);
                }
                Some(i) = self.int_rx.recv() => self.on_internal(i),
                _ = tick.tick() => self.on_tick(),
                _ = shutdown.changed() => break,
            }
        }
        self.stop().await;
    }

    async fn stop(&mut self) {
        // Block new orders, then let in-flight placements report back (up to 3 s) so
        // accepted orders have their venue ids before the final cancel pass.
        self.state.write().kill_switch = true;
        for slot in self.strategies.iter_mut() {
            slot.enabled = false;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.state.read().open_orders().any(|o| !o.paper && o.status == OrderStatus::PendingNew) {
            match tokio::time::timeout_at(deadline, self.int_rx.recv()).await {
                Ok(Some(i)) => self.on_internal(i),
                _ => break,
            }
        }
        let _ = self.shutdown_tx.send(true);
        // Cancel resting orders on the way out so nothing is left working.
        let open: Vec<Order> = self.state.read().open_orders().cloned().collect();
        for o in open.iter().filter(|o| !o.paper && o.venue_id.is_none()) {
            // Never acknowledged: the venue may or may not have it. Cancel by client id is
            // attempted below; venues that need their own id (Coinbase, Kraken) can't.
            tracing::error!(
                "shutdown: {} {} {} {} has no venue acknowledgement — verify it on the venue",
                o.client_id,
                o.request.exchange,
                o.request.side,
                o.request.instrument
            );
        }
        let mut pending = vec![];
        for o in open {
            if o.paper {
                self.paper.cancel(&o.client_id);
            } else if let Some(c) = self.live.get(&o.request.exchange).cloned() {
                pending.push(async move {
                    let r = tokio::time::timeout(
                        Duration::from_secs(5),
                        c.cancel_order(&o.request.instrument, &o.client_id, o.venue_id.as_deref()),
                    )
                    .await;
                    (o.client_id, r)
                });
            }
        }
        for (id, r) in futures_util::future::join_all(pending).await {
            match r {
                Ok(Ok(())) => tracing::info!("shutdown: cancelled {id}"),
                Ok(Err(e)) => tracing::error!("shutdown: cancel {id} failed: {e:#} — check the venue"),
                Err(_) => tracing::error!("shutdown: cancel {id} timed out — check the venue"),
            }
        }
        if let Some(j) = self.journal.as_mut() {
            let _ = j.flush();
        }
        if let Some(r) = self.recorder.as_mut() {
            let _ = r.flush();
        }
        for f in self.feeds.drain(..) {
            let _ = tokio::time::timeout(Duration::from_secs(2), f.task).await;
        }
    }

    fn on_market(&mut self, ev: MarketEvent) {
        if let Some(r) = self.recorder.as_mut() {
            let _ = r.write("md", &ev);
        }
        if let MarketEvent::Status { exchange, status, detail, .. } = &ev {
            let lvl = match status {
                tw_core::ConnectionStatus::Connected | tw_core::ConnectionStatus::Connecting => LogLevel::Info,
                _ => LogLevel::Warn,
            };
            self.state.write().log(lvl, format!("{exchange}: {status:?} {detail}"));
        }
        self.state.write().market.apply(&ev);
        let fills = {
            let st = self.state.read();
            self.paper.on_market(&ev, &st.market)
        };
        let mut actions = vec![];
        {
            let st = self.state.read();
            for slot in self.strategies.iter_mut().filter(|s| s.enabled) {
                let id = slot.s.id().to_string();
                actions.extend(slot.s.on_market(&st, &ev).into_iter().map(|a| (id.clone(), a)));
            }
        }
        self.pump(fills, actions);
    }

    /// Apply exec events and strategy actions until both queues are empty.
    fn pump(&mut self, exec: Vec<ExecEvent>, actions: Vec<(String, Action)>) {
        let mut exec: VecDeque<ExecEvent> = exec.into();
        let mut actions: VecDeque<(String, Action)> = actions.into();
        let mut guard = 0;
        while !exec.is_empty() || !actions.is_empty() {
            // Exec events (fills!) are always applied; only strategy actions are bounded.
            if let Some(e) = exec.pop_front() {
                if let Some(order) = self.apply_exec(e) {
                    let st = self.state.read();
                    for slot in self.strategies.iter_mut().filter(|s| s.s.id() == order.request.tag) {
                        let id = slot.s.id().to_string();
                        // Disabled strategies still do their accounting; their actions are dropped.
                        let acts = slot.s.on_order(&st, &order);
                        if slot.enabled {
                            actions.extend(acts.into_iter().map(|a| (id.clone(), a)));
                        }
                    }
                }
                continue;
            }
            guard += 1;
            if guard > 10_000 {
                self.state.write().log(LogLevel::Error, format!("strategy action loop limit hit; dropped {} actions", actions.len()));
                actions.clear();
                continue;
            }
            if let Some((sid, a)) = actions.pop_front() {
                match a {
                    Action::Place(mut req) => {
                        if req.tag.is_empty() {
                            req.tag = sid;
                        }
                        exec.extend(self.submit(req).1);
                    }
                    Action::PlaceGroup(reqs) => {
                        // All legs pass risk, or none are sent.
                        let reqs: Vec<OrderRequest> = reqs
                            .into_iter()
                            .map(|mut r| {
                                if r.tag.is_empty() {
                                    r.tag = sid.clone();
                                }
                                r
                            })
                            .collect();
                        match self.precheck(&reqs) {
                            Ok(()) => {
                                for r in reqs {
                                    exec.extend(self.submit_inner(r, false).1);
                                }
                            }
                            Err(why) => self.state.write().log(LogLevel::Warn, format!("[{sid}] order group rejected: {why}")),
                        }
                    }
                    Action::Cancel(id) => exec.extend(self.cancel(&id)),
                    Action::CancelMine => {
                        let ids: Vec<String> =
                            self.state.read().open_orders().filter(|o| o.request.tag == sid).map(|o| o.client_id.clone()).collect();
                        for id in ids {
                            exec.extend(self.cancel(&id));
                        }
                    }
                    Action::Log(m) => self.state.write().log(LogLevel::Info, format!("[{sid}] {m}")),
                }
            }
        }
    }

    /// Returns the updated order when an exec event touched one.
    fn apply_exec(&mut self, e: ExecEvent) -> Option<Order> {
        let o = self.apply_exec_inner(e);
        if let Some(o) = &o {
            if o.status.is_terminal() {
                self.cancel_wanted.remove(&o.client_id);
            }
        }
        o
    }

    fn apply_exec_inner(&mut self, e: ExecEvent) -> Option<Order> {
        let mut st = self.state.write();
        match e {
            ExecEvent::OrderUpdate(u) => {
                let o = st.orders.get_mut(&u.client_id)?;
                let keep_filled = o.status == OrderStatus::Filled;
                if !keep_filled {
                    o.status = u.status;
                }
                if u.venue_id.is_some() {
                    o.venue_id = u.venue_id.clone();
                }
                if u.reject_reason.is_some() {
                    o.reject_reason = u.reject_reason.clone();
                }
                o.updated_ms = tw_core::now_ms();
                let o = o.clone();
                if o.status == OrderStatus::Rejected {
                    let r = o.reject_reason.clone().unwrap_or_default();
                    st.log(
                        LogLevel::Warn,
                        format!("rejected {} {} {} {}: {r}", o.request.exchange, o.request.side, o.request.qty, o.request.instrument),
                    );
                }
                drop(st);
                if let Some(j) = self.journal.as_mut() {
                    let _ = j.write("order", &o);
                }
                Some(o)
            }
            ExecEvent::Fill(f) => {
                let o = st.orders.get_mut(&f.client_id)?;
                let was_cancelling = o.status == OrderStatus::PendingCancel;
                o.apply_fill(&f);
                if was_cancelling && o.status == OrderStatus::PartiallyFilled {
                    o.status = OrderStatus::PendingCancel;
                }
                let o = o.clone();
                st.portfolio.apply_fill(&f);
                let tag = if o.paper { "PAPER" } else { "LIVE" };
                st.log(
                    LogLevel::Trade,
                    format!(
                        "{tag} fill {} {} {} {} @ {} fee {}",
                        f.exchange,
                        f.side,
                        f.qty,
                        f.instrument,
                        f.price.round_dp(8),
                        f.fee.round_dp(6)
                    ),
                );
                drop(st);
                if let Some(j) = self.journal.as_mut() {
                    let _ = j.write("fill", &f);
                }
                Some(o)
            }
            ExecEvent::Balances { exchange, balances } => {
                st.portfolio.set_balances(exchange, balances);
                None
            }
        }
    }

    /// Risk-check and route one order. Returns (client id, immediate exec events).
    fn submit(&mut self, req: OrderRequest) -> (Option<String>, Vec<ExecEvent>) {
        self.submit_inner(req, true)
    }

    /// Venue eligibility + risk for a set of orders, without sending any.
    fn precheck(&mut self, reqs: &[OrderRequest]) -> Result<(), String> {
        for r in reqs {
            if self.cfg.mode == Mode::Live && !self.live.contains_key(&r.exchange) {
                return Err(format!("{} is not enabled for live trading", r.exchange));
            }
        }
        let st = self.state.read();
        for r in reqs {
            self.risk.check(r, &st).map_err(|e| format!("{} {} {}: {e}", r.exchange, r.side, r.instrument))?;
        }
        Ok(())
    }

    fn submit_inner(&mut self, mut req: OrderRequest, check_risk: bool) -> (Option<String>, Vec<ExecEvent>) {
        let live_client = if self.cfg.mode == Mode::Live { self.live.get(&req.exchange).cloned() } else { None };
        // Check venue eligibility before spending the order-rate budget.
        if self.cfg.mode == Mode::Live && live_client.is_none() {
            self.state.write().log(LogLevel::Warn, format!("{} is not enabled for live trading", req.exchange));
            return (None, vec![]);
        }
        if check_risk {
            let check = {
                let st = self.state.read();
                self.risk.check(&req, &st)
            };
            if let Err(why) = check {
                self.state
                    .write()
                    .log(LogLevel::Warn, format!("risk reject {} {} {} {}: {why}", req.exchange, req.side, req.qty, req.instrument));
                return (None, vec![]);
            }
        }
        // Bitget spot market buys are sized in quote: give the client a reference price.
        if live_client.is_some()
            && req.exchange == ExchangeId::Bitget
            && req.order_type == tw_core::OrderType::Market
            && req.side == Side::Buy
            && req.price.is_none()
        {
            req.price = self.state.read().market.get(req.exchange, &req.instrument).and_then(|m| m.ask());
        }
        let id = self.ids.next_id();
        let order = Order::new(id.clone(), req.clone(), live_client.is_none());
        {
            let mut st = self.state.write();
            let kind = if order.paper { "paper" } else { "LIVE" };
            st.log(
                LogLevel::Info,
                format!(
                    "{kind} order {id} {} {} {} {} {:?}{}",
                    req.exchange,
                    req.side,
                    req.qty,
                    req.instrument,
                    req.order_type,
                    req.price.map(|p| format!(" @ {p}")).unwrap_or_default()
                ),
            );
            st.orders.insert(id.clone(), order.clone());
            // keep the order map bounded
            if st.orders.len() > 5000 {
                let done: Vec<String> =
                    st.orders.iter().filter(|(_, o)| o.status.is_terminal()).map(|(k, _)| k.clone()).take(1000).collect();
                for k in done {
                    st.orders.remove(&k);
                }
            }
        }
        if let Some(j) = self.journal.as_mut() {
            let _ = j.write("order", &order);
        }
        match live_client {
            None => {
                let ev = {
                    let st = self.state.read();
                    self.paper.submit(&order, &st.market)
                };
                (Some(id), ev)
            }
            Some(client) => {
                let tx = self.int_tx.clone();
                let cid = id.clone();
                tokio::spawn(async move {
                    let msg = match client.place_order(&cid, &req).await {
                        Ok(ack) => Internal::Placed { client_id: cid, venue_id: ack.venue_id },
                        Err(e) => Internal::PlaceFailed { client_id: cid, err: format!("{e:#}") },
                    };
                    let _ = tx.send(msg);
                });
                (Some(id), vec![])
            }
        }
    }

    fn cancel(&mut self, id: &str) -> Vec<ExecEvent> {
        let Some(o) = self.state.read().orders.get(id).cloned() else { return vec![] };
        if o.status.is_terminal() {
            return vec![];
        }
        if o.paper {
            return self.paper.cancel(id).into_iter().collect();
        }
        let Some(client) = self.live.get(&o.request.exchange).cloned() else { return vec![] };
        self.cancel_wanted.insert(o.client_id.clone());
        if o.status == OrderStatus::PendingNew {
            // Not acknowledged yet (some venues need the venue id to cancel): cancel on ack.
            return vec![];
        }
        if let Some(x) = self.state.write().orders.get_mut(id) {
            x.status = OrderStatus::PendingCancel;
        }
        let tx = self.int_tx.clone();
        tokio::spawn(async move {
            if let Err(e) = client.cancel_order(&o.request.instrument, &o.client_id, o.venue_id.as_deref()).await {
                let _ = tx.send(Internal::CancelFailed { client_id: o.client_id.clone(), err: format!("{e:#}") });
            }
        });
        vec![]
    }

    fn on_command(&mut self, c: Command) {
        match c {
            Command::Place(req) => {
                let (_, ev) = self.submit(req);
                self.pump(ev, vec![]);
            }
            Command::Cancel(id) => {
                let ev = self.cancel(&id);
                self.pump(ev, vec![]);
            }
            Command::CancelAll => {
                let ids: Vec<String> = self.state.read().open_orders().map(|o| o.client_id.clone()).collect();
                let n = ids.len();
                let mut ev = vec![];
                for id in ids {
                    ev.extend(self.cancel(&id));
                }
                self.state.write().log(LogLevel::Info, format!("cancel all: {n} orders"));
                self.pump(ev, vec![]);
            }
            Command::SmartOrder { instrument, side, qty, limit, venues } => {
                let legs = {
                    let st = self.state.read();
                    let allowed: Option<Vec<ExchangeId>> = if self.cfg.mode == Mode::Live {
                        // Live: only venues that can trade; an empty set routes nowhere.
                        Some(st.live_venues.iter().copied().filter(|v| venues.is_empty() || venues.contains(v)).collect())
                    } else if venues.is_empty() {
                        None
                    } else {
                        Some(venues.clone())
                    };
                    sor::route(&st.market, &instrument, side, qty, limit, allowed.as_deref(), self.cfg.taker_fee_bps)
                };
                let desc: Vec<String> = legs.iter().map(|l| format!("{} {}@≤{}", l.exchange.short(), l.qty, l.limit)).collect();
                self.state.write().log(
                    LogLevel::Info,
                    format!("SOR {side} {qty} {instrument}: {}", if desc.is_empty() { "no liquidity".into() } else { desc.join(", ") }),
                );
                let mut ev = vec![];
                for r in sor::to_orders(&instrument, side, &legs, "sor") {
                    ev.extend(self.submit(r).1);
                }
                self.pump(ev, vec![]);
            }
            Command::FlattenAll => {
                let pos: Vec<(ExchangeId, Instrument, Decimal)> = {
                    let st = self.state.read();
                    st.portfolio
                        .positions
                        .values()
                        .filter(|p| !p.qty.is_zero())
                        .map(|p| {
                            // Closing quantity already working (e.g. an earlier flatten still open).
                            let closing_side = if p.qty > Decimal::ZERO { Side::Sell } else { Side::Buy };
                            let working: Decimal = st
                                .open_orders()
                                .filter(|o| {
                                    o.request.exchange == p.exchange
                                        && o.request.instrument == p.instrument
                                        && o.request.reduce_only
                                        && o.request.side == closing_side
                                })
                                .map(|o| o.remaining())
                                .sum();
                            (p.exchange, p.instrument.clone(), p.qty.abs() - working)
                        })
                        .filter(|(_, _, left)| *left > Decimal::ZERO)
                        .map(|(e, i, left)| {
                            let signed =
                                if st.portfolio.position(e, &i).map(|p| p.qty > Decimal::ZERO).unwrap_or(true) { left } else { -left };
                            (e, i, signed)
                        })
                        .collect()
                };
                let mut ev = vec![];
                for (ex, inst, q) in pos {
                    let side = if q > Decimal::ZERO { Side::Sell } else { Side::Buy };
                    let mut r = OrderRequest::market(ex, inst, side, q.abs()).with_tag("flatten");
                    r.reduce_only = true;
                    ev.extend(self.submit(r).1);
                }
                self.pump(ev, vec![]);
            }
            Command::SetKillSwitch(on) => {
                self.state.write().kill_switch = on;
                self.state.write().log(LogLevel::Warn, format!("kill switch {}", if on { "ENGAGED" } else { "released" }));
                if on {
                    self.on_command(Command::CancelAll);
                }
            }
            Command::ToggleStrategy(id) => {
                let mut acts = vec![];
                if let Some(slot) = self.strategies.iter_mut().find(|s| s.s.id() == id) {
                    slot.enabled = !slot.enabled;
                    if !slot.enabled {
                        acts.extend(slot.s.on_stop().into_iter().map(|a| (id.clone(), a)));
                    }
                    let on = slot.enabled;
                    self.state.write().log(LogLevel::Info, format!("strategy {id} {}", if on { "enabled" } else { "disabled" }));
                }
                self.publish_strategies();
                self.pump(vec![], acts);
            }
            Command::AddAlert(r) => {
                let mut st = self.state.write();
                st.log(LogLevel::Info, format!("alert added: {r:?}"));
                st.alerts.add(r);
            }
            Command::RefreshBalances => self.refresh_balances(),
            Command::Shutdown => {}
        }
    }

    fn refresh_balances(&self) {
        for (ex, c) in &self.live {
            let (ex, c, tx) = (*ex, c.clone(), self.int_tx.clone());
            tokio::spawn(async move {
                let res = c.balances().await.map_err(|e| format!("{e:#}"));
                let _ = tx.send(Internal::Balances { exchange: ex, res });
            });
        }
    }

    fn on_internal(&mut self, i: Internal) {
        match i {
            Internal::Placed { client_id, venue_id } => {
                let u = {
                    let mut st = self.state.write();
                    let Some(o) = st.orders.get_mut(&client_id) else { return };
                    o.venue_id = Some(venue_id);
                    if o.status == OrderStatus::PendingNew {
                        o.status = OrderStatus::New;
                    }
                    o.clone()
                };
                self.pump(vec![ExecEvent::OrderUpdate(u)], vec![]);
                if self.cancel_wanted.contains(&client_id) {
                    let ev = self.cancel(&client_id);
                    self.pump(ev, vec![]);
                }
            }
            Internal::PlaceFailed { client_id, err } => {
                let definitive = is_definitive_reject(&err);
                // A cancel requested before the ack stays wanted if the order may be live.
                let wanted_cancel = self.cancel_wanted.contains(&client_id) && !definitive;
                if definitive {
                    self.cancel_wanted.remove(&client_id);
                }
                let u = {
                    let st = self.state.read();
                    let Some(o) = st.orders.get(&client_id) else { return };
                    let mut u = o.clone();
                    if definitive {
                        u.status = OrderStatus::Rejected;
                        u.reject_reason = Some(err.clone());
                    } else {
                        // Timeout / network / 5xx: the order may be live. Keep it open and
                        // let status polling (by client id) reconcile it.
                        u.status = OrderStatus::New;
                        u.reject_reason = Some(format!("placement unconfirmed: {err}"));
                    }
                    u
                };
                if !definitive {
                    self.state
                        .write()
                        .log(LogLevel::Error, format!("order {client_id} placement unconfirmed ({err}); reconciling via status polls"));
                }
                self.pump(vec![ExecEvent::OrderUpdate(u)], vec![]);
                if wanted_cancel {
                    // Status is New now, so this sends a cancel by client id.
                    let ev = self.cancel(&client_id);
                    self.pump(ev, vec![]);
                }
            }
            Internal::Status { client_id, vo } => {
                self.polling.remove(&client_id);
                let Some(o) = self.state.read().orders.get(&client_id).cloned() else { return };
                let mut ev = vec![];
                // Prefer the venue's own average; after 5 polls without one, fall back to
                // the order's limit so a venue that never reports it can't stall the fill.
                let unpriced = vo.avg_price.is_none_or(|p| p <= Decimal::ZERO) && vo.filled_qty > o.filled_qty;
                let n = if unpriced { *self.unpriced_polls.entry(client_id.clone()).and_modify(|n| *n += 1).or_insert(1) } else { 0 };
                let fill = incremental_fill(&o, &vo, n > 5);
                if fill.is_some() {
                    if n > 5 {
                        self.state.write().log(
                            LogLevel::Warn,
                            format!("{client_id}: venue never reported an average price; booked at the order's limit"),
                        );
                    }
                    self.unpriced_polls.remove(&client_id);
                }
                // Executed qty we couldn't price yet: keep the order open (and polled)
                // until a snapshot carries an average, even if the venue says it's done.
                let deferred = fill.is_none() && vo.filled_qty > o.filled_qty;
                if let Some(f) = fill {
                    ev.push(ExecEvent::Fill(f));
                }
                if !deferred && vo.status != o.status && !(o.status == OrderStatus::PendingCancel && vo.status.is_open()) {
                    let mut u = o.clone();
                    u.status = vo.status;
                    u.venue_id = Some(vo.venue_id);
                    ev.push(ExecEvent::OrderUpdate(u));
                }
                self.pump(ev, vec![]);
                // A wanted cancel that hasn't taken (e.g. it failed and the order was
                // restored to open) is re-sent on each reconciliation pass.
                let still_open =
                    self.state.read().orders.get(&client_id).map(|o| o.status.is_open() && o.status != OrderStatus::PendingCancel);
                if still_open == Some(true) && self.cancel_wanted.contains(&client_id) {
                    let ev = self.cancel(&client_id);
                    self.pump(ev, vec![]);
                }
            }
            Internal::StatusFailed { client_id } => {
                self.polling.remove(&client_id);
            }
            Internal::CancelFailed { client_id, err } => {
                let mut st = self.state.write();
                if let Some(o) = st.orders.get_mut(&client_id) {
                    if o.status == OrderStatus::PendingCancel {
                        o.status = if o.filled_qty.is_zero() { OrderStatus::New } else { OrderStatus::PartiallyFilled };
                    }
                }
                st.log(LogLevel::Error, format!("cancel {client_id} failed: {err}"));
            }
            Internal::Balances { exchange, res } => match res {
                Ok(b) => self.state.write().portfolio.set_balances(exchange, b),
                Err(e) => self.state.write().log(LogLevel::Error, format!("{exchange} balances: {e}")),
            },
        }
    }

    fn poll_live_orders(&mut self) {
        let open: Vec<Order> =
            self.state.read().open_orders().filter(|o| !o.paper && o.status != OrderStatus::PendingNew).cloned().collect();
        for o in open {
            if !self.polling.insert(o.client_id.clone()) {
                continue;
            }
            let Some(c) = self.live.get(&o.request.exchange).cloned() else { continue };
            let tx = self.int_tx.clone();
            tokio::spawn(async move {
                let msg = match c.order_status(&o.request.instrument, &o.client_id, o.venue_id.as_deref()).await {
                    Ok(vo) => Internal::Status { client_id: o.client_id, vo },
                    Err(e) => {
                        tracing::debug!("status {}: {e:#}", o.client_id);
                        Internal::StatusFailed { client_id: o.client_id }
                    }
                };
                let _ = tx.send(msg);
            });
        }
    }

    fn publish_strategies(&mut self) {
        let info: Vec<StrategyInfo> = self
            .strategies
            .iter()
            .map(|s| StrategyInfo { id: s.s.id().into(), kind: s.s.kind().into(), enabled: s.enabled, status: s.s.status() })
            .collect();
        self.state.write().strategies = info;
    }

    fn on_tick(&mut self) {
        self.ticks += 1;
        let now = tw_core::now_ms();
        let mut actions = vec![];
        {
            let st = self.state.read();
            for slot in self.strategies.iter_mut().filter(|s| s.enabled) {
                let id = slot.s.id().to_string();
                actions.extend(slot.s.on_timer(&st, now).into_iter().map(|a| (id.clone(), a)));
            }
        }
        self.pump(vec![], actions);
        if self.ticks.is_multiple_of(4) {
            {
                let mut st = self.state.write();
                let fee = st.taker_fee_bps;
                let st = &mut *st;
                let msgs = st.alerts.evaluate(&st.market, fee);
                for m in msgs {
                    st.log(LogLevel::Alert, format!("ALERT {m}"));
                }
                let max = st.chart_points;
                st.portfolio.sample_equity(&st.market, max);
            }
            self.check_session_loss();
            self.poll_live_orders();
            self.publish_strategies();
            if let Some(j) = self.journal.as_mut() {
                let _ = j.flush();
            }
        }
        if self.ticks % 120 == 1 && !self.live.is_empty() {
            self.refresh_balances();
        }
    }

    fn check_session_loss(&mut self) {
        let (net, killed) = {
            let st = self.state.read();
            (st.portfolio.summary(&st.market).net, st.kill_switch)
        };
        if !killed && net < -self.cfg.risk.max_session_loss {
            self.state
                .write()
                .log(LogLevel::Error, format!("session loss {} breached limit {}", net.round_dp(2), self.cfg.risk.max_session_loss));
            self.on_command(Command::SetKillSwitch(true));
        }
    }
}

/// Did the venue definitively refuse the order (vs. a transport failure where
/// the order might still have been accepted)?
fn is_definitive_reject(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    // Venue-side internal errors: the order may still have been accepted.
    let server_error = e.starts_with("bybit 10016:") || e.contains("server error") || e.contains("internal error");
    if e.contains("timed out") || e.contains("timeout") || e.contains("connection") || e.contains("http 5") || server_error {
        return false;
    }
    e.contains("http 4")
        || ["bybit ", "okx ", "kraken:", "coinbase rejected", "bitget ", "kucoin ", "limit order without price", "needs"]
            .iter()
            .any(|p| e.starts_with(p))
}

#[cfg(test)]
mod tests {
    #[test]
    fn reject_classification() {
        use super::is_definitive_reject as d;
        assert!(d("HTTP 400 Bad Request: {\"code\":-2010}"));
        assert!(d("okx 51008: insufficient balance"));
        assert!(!d("error sending request: operation timed out"));
        assert!(!d("HTTP 502 Bad Gateway: "));
        assert!(!d("error sending request: connection reset"));
        assert!(!d("bybit 10016: \"Server error.\""));
    }
}
