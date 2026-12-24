//! Terminal UI for Tradewind (ratatui + crossterm).

pub mod fmt;
mod ui;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use rust_decimal::Decimal;
use std::str::FromStr;
use std::time::{Duration, Instant};
use tw_core::{ExchangeId, Instrument, OrderRequest, OrderType, Side, TimeInForce};
use tw_engine::{Command, EngineHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Markets,
    Book,
    Arb,
    Orders,
    Positions,
    Strategies,
    Venues,
    Log,
}

impl Tab {
    pub const ALL: [Tab; 8] = [Tab::Markets, Tab::Book, Tab::Arb, Tab::Orders, Tab::Positions, Tab::Strategies, Tab::Venues, Tab::Log];
    pub fn title(&self) -> &'static str {
        match self {
            Tab::Markets => "Markets",
            Tab::Book => "Book",
            Tab::Arb => "Arbitrage",
            Tab::Orders => "Orders",
            Tab::Positions => "Positions",
            Tab::Strategies => "Strategies",
            Tab::Venues => "Venues",
            Tab::Log => "Log",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Side,
    Type,
    Qty,
    Price,
    Route,
}

#[derive(Debug, Clone)]
pub struct Ticket {
    pub exchange: ExchangeId,
    pub instrument: Instrument,
    pub side: Side,
    pub order_type: OrderType,
    pub qty: String,
    pub price: String,
    /// Smart-route across venues instead of this venue only.
    pub smart: bool,
    pub field: Field,
    pub error: Option<String>,
}

pub struct App {
    pub h: EngineHandle,
    pub tab: Tab,
    pub sel: [usize; 8],
    pub selected_market: Option<(ExchangeId, Instrument)>,
    pub ticket: Option<Ticket>,
    pub help: bool,
    pub confirm_quit: bool,
    pub filter: String,
    pub filtering: bool,
    pub quit: bool,
    pub fps: f64,
    /// Client id of the row highlighted on the Orders tab at the last draw.
    pub selected_order: Option<String>,
}

impl App {
    pub fn new(h: EngineHandle) -> Self {
        Self {
            h,
            tab: Tab::Markets,
            sel: [0; 8],
            selected_market: None,
            ticket: None,
            help: false,
            confirm_quit: false,
            filter: String::new(),
            filtering: false,
            quit: false,
            fps: 0.0,
            selected_order: None,
        }
    }

    fn tab_idx(&self) -> usize {
        Tab::ALL.iter().position(|t| *t == self.tab).unwrap_or(0)
    }

    /// Markets visible on the Markets tab (respects filter).
    pub fn market_rows(&self) -> Vec<(ExchangeId, Instrument)> {
        let st = self.h.state.read();
        let f = self.filter.to_ascii_uppercase();
        st.market
            .markets
            .keys()
            .filter(|(e, i)| f.is_empty() || i.to_string().contains(&f) || e.display_name().to_ascii_uppercase().contains(&f))
            .cloned()
            .collect()
    }

    fn rows_in_tab(&self) -> usize {
        let st = self.h.state.read();
        match self.tab {
            Tab::Markets => drop(st),
            Tab::Arb => return st.market.arbs(st.taker_fee_bps).len().max(1),
            Tab::Orders => return st.orders.len().max(1),
            Tab::Positions => return st.portfolio.positions.len().max(1),
            Tab::Strategies => return st.strategies.len().max(1),
            Tab::Venues => return st.market.venues.len().max(1),
            Tab::Log => return st.logs.len().max(1),
            Tab::Book => return 1,
        }
        self.market_rows().len().max(1)
    }

    fn current_market(&self) -> Option<(ExchangeId, Instrument)> {
        if self.tab == Tab::Markets {
            return self.market_rows().get(self.sel[0]).cloned();
        }
        self.selected_market.clone().or_else(|| self.market_rows().first().cloned())
    }

    fn open_ticket(&mut self, side: Side) {
        let Some((ex, inst)) = self.current_market() else { return };
        let price = {
            let st = self.h.state.read();
            let md = st.market.get(ex, &inst);
            match side {
                Side::Buy => md.and_then(|m| m.bid()),
                Side::Sell => md.and_then(|m| m.ask()),
            }
            .map(|p| p.normalize().to_string())
            .unwrap_or_default()
        };
        self.ticket = Some(Ticket {
            exchange: ex,
            instrument: inst,
            side,
            order_type: OrderType::Limit,
            qty: String::new(),
            price,
            smart: false,
            field: Field::Qty,
            error: None,
        });
    }

    fn selected_order_id(&self) -> Option<String> {
        self.selected_order.clone()
    }

    fn handle_ticket_key(&mut self, k: KeyEvent) {
        let Some(t) = self.ticket.as_mut() else { return };
        match k.code {
            KeyCode::Esc => self.ticket = None,
            KeyCode::Tab | KeyCode::Down => {
                t.field = match t.field {
                    Field::Side => Field::Type,
                    Field::Type => Field::Qty,
                    Field::Qty => Field::Price,
                    Field::Price => Field::Route,
                    Field::Route => Field::Side,
                };
            }
            KeyCode::BackTab | KeyCode::Up => {
                t.field = match t.field {
                    Field::Side => Field::Route,
                    Field::Type => Field::Side,
                    Field::Qty => Field::Type,
                    Field::Price => Field::Qty,
                    Field::Route => Field::Price,
                };
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if matches!(t.field, Field::Side | Field::Type | Field::Route) => {
                match t.field {
                    Field::Side => t.side = t.side.opposite(),
                    Field::Type => {
                        t.order_type = match (t.order_type, k.code) {
                            (OrderType::Limit, KeyCode::Left) => OrderType::PostOnly,
                            (OrderType::Limit, _) => OrderType::Market,
                            (OrderType::Market, KeyCode::Left) => OrderType::Limit,
                            (OrderType::Market, _) => OrderType::PostOnly,
                            (OrderType::PostOnly, KeyCode::Left) => OrderType::Market,
                            (OrderType::PostOnly, _) => OrderType::Limit,
                        }
                    }
                    _ => t.smart = !t.smart,
                }
            }
            KeyCode::Char(c) if matches!(t.field, Field::Qty | Field::Price) && (c.is_ascii_digit() || c == '.') => {
                if t.field == Field::Qty {
                    t.qty.push(c)
                } else {
                    t.price.push(c)
                }
            }
            KeyCode::Backspace => {
                if t.field == Field::Qty {
                    t.qty.pop();
                } else if t.field == Field::Price {
                    t.price.pop();
                }
            }
            KeyCode::Enter => {
                let qty = Decimal::from_str(&t.qty).ok().filter(|q| *q > Decimal::ZERO);
                let price = Decimal::from_str(&t.price).ok().filter(|p| *p > Decimal::ZERO);
                let Some(qty) = qty else {
                    t.error = Some("enter a quantity".into());
                    return;
                };
                if t.smart && t.order_type == OrderType::PostOnly {
                    // Smart routing sends IOC taker legs; it cannot rest post-only.
                    t.error = Some("post-only can't be smart-routed".into());
                    return;
                }
                if t.smart && t.order_type == OrderType::Limit && price.is_none() {
                    t.error = Some("enter a limit price".into());
                    return;
                }
                if t.smart {
                    self.h.send(Command::SmartOrder {
                        instrument: t.instrument.clone(),
                        side: t.side,
                        qty,
                        limit: if t.order_type == OrderType::Market { None } else { price },
                        venues: vec![],
                    });
                } else {
                    let req = match t.order_type {
                        OrderType::Market => OrderRequest::market(t.exchange, t.instrument.clone(), t.side, qty),
                        ot => {
                            let Some(p) = price else {
                                t.error = Some("enter a price".into());
                                return;
                            };
                            let r = OrderRequest::limit(t.exchange, t.instrument.clone(), t.side, qty, p).with_tif(TimeInForce::Gtc);
                            if ot == OrderType::PostOnly {
                                r.post_only()
                            } else {
                                r
                            }
                        }
                    };
                    self.h.send(Command::Place(req.with_tag("manual")));
                }
                self.ticket = None;
            }
            _ => {}
        }
    }

    pub fn on_key(&mut self, k: KeyEvent) {
        if k.kind != KeyEventKind::Press {
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.ticket.is_some() {
            return self.handle_ticket_key(k);
        }
        if self.filtering {
            match k.code {
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) => {
                    self.filter.push(c);
                    self.sel[0] = 0;
                }
                _ => {}
            }
            return;
        }
        if self.confirm_quit {
            self.quit = matches!(k.code, KeyCode::Char('y') | KeyCode::Char('q') | KeyCode::Enter);
            self.confirm_quit = false;
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        let ti = self.tab_idx();
        match k.code {
            KeyCode::Char('q') => self.confirm_quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char(c @ '1'..='8') => self.tab = Tab::ALL[(c as u8 - b'1') as usize],
            KeyCode::Tab | KeyCode::Right if self.tab != Tab::Book || k.code == KeyCode::Tab => self.tab = Tab::ALL[(ti + 1) % 8],
            KeyCode::BackTab | KeyCode::Left => self.tab = Tab::ALL[(ti + 7) % 8],
            KeyCode::Down | KeyCode::Char('j') => self.sel[ti] = (self.sel[ti] + 1).min(self.rows_in_tab() - 1),
            KeyCode::Up | KeyCode::Char('k') => self.sel[ti] = self.sel[ti].saturating_sub(1),
            KeyCode::PageDown => self.sel[ti] = (self.sel[ti] + 20).min(self.rows_in_tab() - 1),
            KeyCode::PageUp => self.sel[ti] = self.sel[ti].saturating_sub(20),
            KeyCode::Home | KeyCode::Char('g') => self.sel[ti] = 0,
            KeyCode::Char('/') if self.tab == Tab::Markets => self.filtering = true,
            KeyCode::Enter if self.tab == Tab::Markets => {
                self.selected_market = self.current_market();
                self.tab = Tab::Book;
            }
            KeyCode::Char('b') => self.open_ticket(Side::Buy),
            KeyCode::Char('s') => self.open_ticket(Side::Sell),
            KeyCode::Char('c') if self.tab == Tab::Orders => {
                if let Some(id) = self.selected_order_id() {
                    self.h.send(Command::Cancel(id));
                }
            }
            KeyCode::Char('C') => self.h.send(Command::CancelAll),
            KeyCode::Char('F') => self.h.send(Command::FlattenAll),
            KeyCode::Char('K') => {
                let on = self.h.state.read().kill_switch;
                self.h.send(Command::SetKillSwitch(!on));
            }
            KeyCode::Char(' ') if self.tab == Tab::Strategies => {
                let id = self.h.state.read().strategies.get(self.sel[5]).map(|s| s.id.clone());
                if let Some(id) = id {
                    self.h.send(Command::ToggleStrategy(id));
                }
            }
            KeyCode::Char('R') => self.h.send(Command::RefreshBalances),
            KeyCode::Char('[') | KeyCode::Char(']') if self.tab == Tab::Book => {
                let rows = self.market_rows();
                if rows.is_empty() {
                    return;
                }
                let cur = self.current_market().and_then(|m| rows.iter().position(|r| *r == m)).unwrap_or(0);
                let n = rows.len();
                let next = if k.code == KeyCode::Char(']') { (cur + 1) % n } else { (cur + n - 1) % n };
                self.selected_market = Some(rows[next].clone());
            }
            _ => {}
        }
    }
}

/// Run the TUI until the user quits. Blocking; call from a dedicated thread.
pub fn run(h: EngineHandle) -> Result<()> {
    let mut terminal = ratatui::init();
    let res = (|| -> Result<()> {
        let mut app = App::new(h);
        let frame_time = Duration::from_millis(66);
        let mut last = Instant::now();
        while !app.quit {
            let start = Instant::now();
            terminal.draw(|f| ui::draw(f, &mut app))?;
            let dt = last.elapsed().as_secs_f64();
            last = Instant::now();
            if dt > 0.0 {
                app.fps = app.fps * 0.9 + (1.0 / dt) * 0.1;
            }
            let timeout = frame_time.saturating_sub(start.elapsed());
            if event::poll(timeout)? {
                if let Event::Key(k) = event::read()? {
                    app.on_key(k);
                }
                while event::poll(Duration::ZERO)? {
                    if let Event::Key(k) = event::read()? {
                        app.on_key(k);
                    }
                }
            }
        }
        Ok(())
    })();
    ratatui::restore();
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use rust_decimal_macros::dec;
    use tw_core::*;
    use tw_engine::{Config, Engine};

    fn seeded() -> App {
        let (_engine, h) = Engine::new(Config::default(), false);
        {
            let mut st = h.state.write();
            for (i, ex) in [ExchangeId::Binance, ExchangeId::Okx, ExchangeId::Bybit].iter().enumerate() {
                let off = Decimal::from(i as i64 * 7);
                st.market.apply(&MarketEvent::Book {
                    exchange: *ex,
                    instrument: Instrument::spot("BTC", "USDT"),
                    update: BookUpdate {
                        kind: BookUpdateKind::Snapshot,
                        bids: (0..20)
                            .map(|k| Level::new(dec!(97000) + off - Decimal::from(k), dec!(0.5) + Decimal::from(k) / dec!(10)))
                            .collect(),
                        asks: (0..20)
                            .map(|k| Level::new(dec!(97001) + off + Decimal::from(k), dec!(0.4) + Decimal::from(k) / dec!(8)))
                            .collect(),
                        seq: Some(1),
                        ts_ms: now_ms(),
                    },
                });
                st.market.apply(&MarketEvent::Trade(Trade {
                    exchange: *ex,
                    instrument: Instrument::spot("BTC", "USDT"),
                    price: dec!(97000.5) + off,
                    qty: dec!(0.012),
                    side: Some(Side::Buy),
                    ts_ms: now_ms(),
                    id: None,
                }));
                st.market.apply(&MarketEvent::Ticker {
                    exchange: *ex,
                    instrument: Instrument::spot("BTC", "USDT"),
                    ticker: Ticker { change_24h_pct: Some(dec!(1.84)), volume_24h: Some(dec!(18234.5)), ..Default::default() },
                });
            }
            let f = Fill {
                client_id: "x".into(),
                exchange: ExchangeId::Binance,
                instrument: Instrument::spot("BTC", "USDT"),
                side: Side::Buy,
                price: dec!(96950),
                qty: dec!(0.1),
                fee: dec!(0.48),
                liquidity: Liquidity::Taker,
                ts_ms: now_ms(),
                trade_id: None,
            };
            st.portfolio.apply_fill(&f);
            st.log(tw_engine::LogLevel::Trade, "PAPER fill binance BUY 0.1 BTC/USDT @ 96950");
        }
        App::new(h)
    }

    fn render(app: &mut App, w: u16, hgt: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, hgt)).unwrap();
        t.draw(|f| ui::draw(f, app)).unwrap();
        let buf = t.backend().buffer().clone();
        let mut s = String::new();
        for y in 0..hgt {
            for x in 0..w {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        s
    }

    #[test]
    fn every_tab_renders() {
        let mut app = seeded();
        let dump = std::env::var("TW_DUMP_TUI").is_ok();
        for tab in Tab::ALL {
            app.tab = tab;
            app.selected_market = Some((ExchangeId::Binance, Instrument::spot("BTC", "USDT")));
            let s = render(&mut app, 160, 42);
            assert!(s.contains("TRADEWIND"), "{tab:?}");
            if dump {
                println!("===== {:?} =====\n{s}", tab);
            }
        }
        app.tab = Tab::Arb;
        assert!(render(&mut app, 160, 42).contains("CROSSED"));
        app.open_ticket(Side::Buy);
        let s = render(&mut app, 160, 42);
        assert!(s.contains("New order"));
        if dump {
            println!("===== Ticket =====\n{s}");
        }
    }
}
