use crate::fmt::*;
use crate::{App, Field, Tab};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::symbols;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Axis, Block, BorderType, Cell, Chart, Clear, Dataset, GraphType, Paragraph, Row, Table, TableState, Tabs, Wrap};
use ratatui::Frame;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use tw_core::{ConnectionStatus, Order, OrderStatus, OrderType, Side};
use tw_engine::state::{EngineState, LogLevel};
use tw_engine::Mode;

const UP: Color = Color::Rgb(38, 201, 129);
const DOWN: Color = Color::Rgb(240, 82, 82);
const ACCENT: Color = Color::Rgb(122, 162, 247);
const DIM: Color = Color::Rgb(110, 115, 135);
const WARN: Color = Color::Rgb(224, 175, 104);
const PANEL: Color = Color::Rgb(60, 64, 82);

fn block(title: impl std::fmt::Display) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(PANEL))
        .title(Span::styled(format!(" {title} "), Style::new().fg(ACCENT).bold()))
}

fn signed(d: Decimal) -> Style {
    if d > Decimal::ZERO {
        Style::new().fg(UP)
    } else if d < Decimal::ZERO {
        Style::new().fg(DOWN)
    } else {
        Style::new()
    }
}

fn hl() -> Style {
    Style::new().bg(Color::Rgb(40, 44, 62)).add_modifier(Modifier::BOLD)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(5), Constraint::Length(1)]).split(area);
    {
        let st = app.h.state.read();
        header(f, rows[0], &st, app.fps);
    }
    let titles: Vec<Line> = Tab::ALL.iter().enumerate().map(|(i, t)| Line::from(format!("{} {}", i + 1, t.title()))).collect();
    let idx = Tab::ALL.iter().position(|t| *t == app.tab).unwrap_or(0);
    f.render_widget(
        Tabs::new(titles).select(idx).style(Style::new().fg(DIM)).highlight_style(Style::new().fg(ACCENT).bold().underlined()).divider("│"),
        rows[1],
    );
    let body = rows[2];
    match app.tab {
        Tab::Markets => markets(f, body, app),
        Tab::Book => book(f, body, app),
        Tab::Arb => arb(f, body, app),
        Tab::Orders => orders(f, body, app),
        Tab::Positions => positions(f, body, app),
        Tab::Strategies => strategies(f, body, app),
        Tab::Venues => venues(f, body, app),
        Tab::Log => log(f, body, app),
    }
    footer(f, rows[3], app);
    if app.ticket.is_some() {
        ticket(f, area, app);
    }
    if app.help {
        help(f, area);
    }
    if app.confirm_quit {
        let r = centered(area, 44, 5);
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(vec![Line::from(""), Line::from("Quit Tradewind? Open orders will be cancelled. (y/n)").centered()])
                .block(block("Quit")),
            r,
        );
    }
}

fn header(f: &mut Frame, r: Rect, st: &EngineState, fps: f64) {
    let up = st.market.venues.values().filter(|v| v.status == ConnectionStatus::Connected).count();
    let total = st.market.venues.len();
    let rate: f64 = st.market.venues.values().map(|v| v.rate).sum();
    let pnl = st.portfolio.summary(&st.market);
    let mode = match st.mode {
        Mode::Paper => Span::styled(" PAPER ", Style::new().bg(ACCENT).fg(Color::Black).bold()),
        Mode::Live => Span::styled(if st.testnet { " LIVE·TESTNET " } else { " LIVE " }, Style::new().bg(DOWN).fg(Color::White).bold()),
    };
    let mut spans = vec![
        Span::styled(" ◆ TRADEWIND ", Style::new().fg(ACCENT).bold()),
        mode,
        Span::raw("  venues "),
        Span::styled(format!("{up}/{total}"), Style::new().fg(if up == total { UP } else { WARN })),
        Span::raw(format!("  {:.0} msg/s", rate)),
        Span::raw("  net PnL "),
        Span::styled(money(pnl.net), signed(pnl.net).bold()),
        Span::raw(format!("  open {}", st.open_orders().count())),
    ];
    if st.kill_switch {
        spans.push(Span::styled("  ⛔ KILL SWITCH ", Style::new().fg(Color::White).bg(DOWN).bold()));
    }
    if st.recording {
        spans.push(Span::styled("  ● REC", Style::new().fg(DOWN)));
    }
    spans.push(Span::styled(format!("  {} · {:.0}fps", clock(tw_core::now_ms()), fps), Style::new().fg(DIM)));
    f.render_widget(Paragraph::new(Line::from(spans)), r);
}

fn footer(f: &mut Frame, r: Rect, app: &App) {
    let hint = match app.tab {
        Tab::Markets if app.filtering => format!("filter: {}▏ (Enter apply, Esc clear)", app.filter),
        Tab::Markets => "↑↓ select · Enter book · / filter · b/s order ticket · ? help · q quit".into(),
        Tab::Book => "[ ] prev/next market · b/s order ticket · ? help".into(),
        Tab::Orders => "c cancel selected · C cancel all · ? help".into(),
        Tab::Positions => "F flatten all · R refresh balances · ? help".into(),
        Tab::Strategies => "Space enable/disable · ? help".into(),
        _ => "1-8 tabs · K kill switch · C cancel all · F flatten · ? help · q quit".into(),
    };
    f.render_widget(Paragraph::new(Span::styled(hint, Style::new().fg(DIM))), r);
}

fn markets(f: &mut Frame, r: Rect, app: &mut App) {
    let rows_k = app.market_rows();
    let st = app.h.state.read();
    let header = Row::new(["Venue", "Market", "Bid", "Ask", "Last", "Spread bps", "24h", "24h Vol", "Depth", "Lat ms", "Upd"])
        .style(Style::new().fg(DIM).bold());
    let rows: Vec<Row> = rows_k
        .iter()
        .map(|(ex, inst)| {
            let m = st.market.get(*ex, inst).cloned().unwrap_or_default();
            let ch = m.ticker.change_24h_pct;
            let (bd, ad) = m.book.depth();
            Row::new(vec![
                Cell::from(ex.display_name()),
                Cell::from(inst.to_string()).bold(),
                Cell::from(px(m.bid())).fg(UP),
                Cell::from(px(m.ask())).fg(DOWN),
                Cell::from(px(m.last())),
                Cell::from(bps(m.spread_bps())),
                Cell::from(pct(ch)).style(signed(ch.unwrap_or_default())),
                Cell::from(m.ticker.volume_24h.map(qty).unwrap_or_else(|| "-".into())),
                Cell::from(format!("{bd}/{ad}")),
                Cell::from(if m.latency_ms > 0.0 { format!("{:.0}", m.latency_ms) } else { "-".into() }),
                Cell::from(ago(m.last_update_ms)).fg(DIM),
            ])
        })
        .collect();
    let n = rows.len();
    let widths = [
        Constraint::Length(14),
        Constraint::Length(15),
        Constraint::Length(13),
        Constraint::Length(13),
        Constraint::Length(13),
        Constraint::Length(10),
        Constraint::Length(8),
        Constraint::Length(12),
        Constraint::Length(8),
        Constraint::Length(7),
        Constraint::Length(5),
    ];
    let t = Table::new(rows, widths).header(header).block(block(format!("Markets ({n})"))).row_highlight_style(hl()).highlight_symbol("▶ ");
    let mut ts = TableState::default().with_selected(Some(app.sel[0].min(n.saturating_sub(1))));
    f.render_stateful_widget(t, r, &mut ts);
}

fn book(f: &mut Frame, r: Rect, app: &mut App) {
    let Some((ex, inst)) = app.current_market() else {
        f.render_widget(Paragraph::new("No markets configured").block(block("Book")), r);
        return;
    };
    let st = app.h.state.read();
    let Some(m) = st.market.get(ex, &inst) else { return };
    let cols = Layout::horizontal([Constraint::Length(46), Constraint::Min(30), Constraint::Length(40)]).split(r);
    // Depth ladder
    let rows_avail = cols[0].height.saturating_sub(4) as usize;
    let half = (rows_avail / 2).max(1);
    let asks = m.book.asks(half);
    let bids = m.book.bids(half);
    let maxq = asks.iter().chain(bids.iter()).map(|l| l.qty).max().unwrap_or(Decimal::ONE).max(Decimal::new(1, 8));
    let bar = |q: Decimal, w: usize| -> String {
        let n = ((q / maxq).to_f64().unwrap_or(0.0) * w as f64).round() as usize;
        "█".repeat(n.min(w))
    };
    let mut lines: Vec<Line> = vec![];
    for _ in asks.len()..half {
        lines.push(Line::from(""));
    }
    let mut cum = Decimal::ZERO;
    let mut ask_lines = vec![];
    for l in &asks {
        cum += l.qty;
        ask_lines.push(Line::from(vec![
            Span::styled(format!("{:>13}", px(Some(l.price))), Style::new().fg(DOWN)),
            Span::raw(format!(" {:>11} ", qty(l.qty))),
            Span::styled(format!("{:<16}", bar(l.qty, 16)), Style::new().fg(Color::Rgb(120, 40, 40))),
        ]));
    }
    ask_lines.reverse();
    lines.extend(ask_lines);
    let spread =
        m.book.spread().map(|s| format!("spread {} ({} bps)", px(Some(s)), bps(m.book.spread_bps()))).unwrap_or_else(|| "—".into());
    lines.push(Line::from(Span::styled(format!("{:^44}", spread), Style::new().fg(WARN).bold())));
    for l in &bids {
        lines.push(Line::from(vec![
            Span::styled(format!("{:>13}", px(Some(l.price))), Style::new().fg(UP)),
            Span::raw(format!(" {:>11} ", qty(l.qty))),
            Span::styled(format!("{:<16}", bar(l.qty, 16)), Style::new().fg(Color::Rgb(30, 100, 70))),
        ]));
    }
    f.render_widget(Paragraph::new(lines).block(block(format!("{} · {}", ex.display_name(), inst))), cols[0]);

    // Chart + stats
    let mid = Layout::vertical([Constraint::Min(8), Constraint::Length(7)]).split(cols[1]);
    let data: Vec<(f64, f64)> = m.mids.iter().map(|(t, v)| ((*t / 1000) as f64, *v)).collect();
    if data.len() >= 2 {
        let (x0, x1) = (data[0].0, data[data.len() - 1].0);
        let (lo, hi) = data.iter().fold((f64::MAX, f64::MIN), |(a, b), (_, v)| (a.min(*v), b.max(*v)));
        let pad = ((hi - lo) * 0.1).max(hi * 1e-5);
        let color = if data[data.len() - 1].1 >= data[0].1 { UP } else { DOWN };
        let ds = Dataset::default().marker(symbols::Marker::Braille).graph_type(GraphType::Line).style(Style::new().fg(color)).data(&data);
        let chart = Chart::new(vec![ds])
            .block(block("Mid price"))
            .x_axis(
                Axis::default()
                    .bounds([x0, x1.max(x0 + 1.0)])
                    .style(Style::new().fg(DIM))
                    .labels([clock((x0 * 1000.0) as i64), clock((x1 * 1000.0) as i64)]),
            )
            .y_axis(Axis::default().bounds([lo - pad, hi + pad]).style(Style::new().fg(DIM)).labels([
                format!("{:.2}", lo - pad),
                format!("{:.2}", (lo + hi) / 2.0),
                format!("{:.2}", hi + pad),
            ]));
        f.render_widget(chart, mid[0]);
    } else {
        f.render_widget(Paragraph::new("collecting data…").fg(DIM).block(block("Mid price")), mid[0]);
    }
    let ten = Decimal::from(10);
    let pos = st.portfolio.position(ex, &inst);
    let stats = vec![
        Line::from(vec![
            Span::raw("microprice "),
            Span::styled(px(m.book.microprice()), Style::new().bold()),
            Span::raw("   imbalance(5) "),
            Span::styled(
                m.book.imbalance(5).map(|x| format!("{:+.3}", x)).unwrap_or("-".into()),
                signed(m.book.imbalance(5).unwrap_or_default()),
            ),
        ]),
        Line::from(format!(
            "liq ±10bps  bid {}  ask {}",
            qty(m.book.liquidity_within_bps(tw_core::BookSide::Bid, ten)),
            qty(m.book.liquidity_within_bps(tw_core::BookSide::Ask, ten))
        )),
        Line::from(format!("24h  hi {}  lo {}  chg {}", px(m.ticker.high_24h), px(m.ticker.low_24h), pct(m.ticker.change_24h_pct))),
        Line::from(format!("session vol {}  msgs {}  latency {:.0}ms", qty(m.volume_session), m.msgs, m.latency_ms)),
        Line::from(match pos {
            Some(p) if !p.qty.is_zero() => {
                format!("position {} @ {}  uPnL {}", qty(p.qty), px(Some(p.avg_entry)), money(p.unrealized(m.mid().unwrap_or(p.avg_entry))))
            }
            _ => "position flat".into(),
        }),
    ];
    f.render_widget(Paragraph::new(stats).block(block("Stats")), mid[1]);

    // Trade tape
    let rows: Vec<Row> = m
        .trades
        .iter()
        .take(cols[2].height as usize)
        .map(|t| {
            let c = match t.side {
                Some(Side::Buy) => UP,
                Some(Side::Sell) => DOWN,
                None => Color::Gray,
            };
            Row::new(vec![Cell::from(clock(t.ts_ms)).fg(DIM), Cell::from(px(Some(t.price))).fg(c), Cell::from(qty(t.qty))])
        })
        .collect();
    f.render_widget(
        Table::new(rows, [Constraint::Length(9), Constraint::Length(14), Constraint::Min(8)])
            .header(Row::new(["Time", "Price", "Size"]).fg(DIM))
            .block(block("Trades")),
        cols[2],
    );
}

fn arb(f: &mut Frame, r: Rect, app: &mut App) {
    let st = app.h.state.read();
    let parts = Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)]).split(r);
    // NBBO per instrument
    let rows: Vec<Row> = st
        .market
        .instruments()
        .iter()
        .map(|i| {
            let (bb, ba) = st.market.nbbo(i);
            let n = st.market.venues_for(i).len();
            let crossed = matches!((bb, ba), (Some((_, b)), Some((_, a))) if b > a);
            Row::new(vec![
                Cell::from(i.to_string()).bold(),
                Cell::from(n.to_string()),
                Cell::from(bb.map(|(e, p)| format!("{} {}", px(Some(p)), e.short())).unwrap_or("-".into())).fg(UP),
                Cell::from(ba.map(|(e, p)| format!("{} {}", px(Some(p)), e.short())).unwrap_or("-".into())).fg(DOWN),
                Cell::from(if crossed { "CROSSED" } else { "" }).fg(WARN).bold(),
            ])
        })
        .collect();
    f.render_widget(
        Table::new(
            rows,
            [Constraint::Length(16), Constraint::Length(7), Constraint::Length(22), Constraint::Length(22), Constraint::Min(8)],
        )
        .header(Row::new(["Instrument", "Venues", "Best bid", "Best ask", ""]).fg(DIM).bold())
        .block(block("Consolidated top of book (NBBO)")),
        parts[0],
    );
    let arbs = st.market.arbs(st.taker_fee_bps);
    let rows: Vec<Row> = arbs
        .iter()
        .map(|a| {
            Row::new(vec![
                Cell::from(a.instrument.to_string()),
                Cell::from(format!("{} @ {}", a.buy_ex.display_name(), px(Some(a.buy_px)))),
                Cell::from(format!("{} @ {}", a.sell_ex.display_name(), px(Some(a.sell_px)))),
                Cell::from(bps(Some(a.gross_bps))),
                Cell::from(bps(Some(a.net_bps))).style(signed(a.net_bps).bold()),
                Cell::from(qty(a.size)),
            ])
        })
        .collect();
    let n = rows.len();
    let t = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Length(26),
            Constraint::Length(26),
            Constraint::Length(10),
            Constraint::Length(10),
            Constraint::Min(8),
        ],
    )
    .header(Row::new(["Instrument", "Buy", "Sell", "Gross bps", "Net bps", "Size"]).fg(DIM).bold())
    .block(block(format!("Cross-venue opportunities ({n}) · net of {} bps taker per leg", st.taker_fee_bps)))
    .row_highlight_style(hl());
    let mut ts = TableState::default().with_selected(Some(app.sel[2].min(n.saturating_sub(1))));
    f.render_stateful_widget(t, parts[1], &mut ts);
}

pub fn orders_sorted(st: &EngineState) -> Vec<&Order> {
    let mut v: Vec<&Order> = st.orders.values().collect();
    v.sort_by_key(|o| (o.status.is_terminal(), std::cmp::Reverse(o.updated_ms)));
    v
}

fn status_style(s: OrderStatus) -> Style {
    match s {
        OrderStatus::Filled => Style::new().fg(UP),
        OrderStatus::Rejected => Style::new().fg(DOWN),
        OrderStatus::Canceled | OrderStatus::Expired => Style::new().fg(DIM),
        OrderStatus::PartiallyFilled => Style::new().fg(WARN),
        _ => Style::new().fg(ACCENT),
    }
}

fn orders(f: &mut Frame, r: Rect, app: &mut App) {
    let st = app.h.state.read();
    let list = orders_sorted(&st);
    app.selected_order = list.get(app.sel[3].min(list.len().saturating_sub(1))).map(|o| o.client_id.clone());
    let rows: Vec<Row> = list
        .iter()
        .map(|o| {
            let rq = &o.request;
            Row::new(vec![
                Cell::from(clock(o.created_ms)).fg(DIM),
                Cell::from(if o.paper { "paper" } else { "LIVE" }).fg(if o.paper { DIM } else { DOWN }),
                Cell::from(rq.exchange.display_name()),
                Cell::from(rq.instrument.to_string()),
                Cell::from(rq.side.to_string()).fg(if rq.side == Side::Buy { UP } else { DOWN }),
                Cell::from(match rq.order_type {
                    OrderType::Market => "MKT",
                    OrderType::Limit => "LMT",
                    OrderType::PostOnly => "POST",
                }),
                Cell::from(px(rq.price)),
                Cell::from(format!("{}/{}", qty(o.filled_qty), qty(rq.qty))),
                Cell::from(if o.filled_qty.is_zero() { "-".into() } else { px(Some(o.avg_price)) }),
                Cell::from(format!("{:?}", o.status)).style(status_style(o.status)),
                Cell::from(rq.tag.clone()).fg(DIM),
                Cell::from(o.reject_reason.clone().unwrap_or_default()).fg(DIM),
            ])
        })
        .collect();
    let n = rows.len();
    let t = Table::new(
        rows,
        [
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Length(13),
            Constraint::Length(14),
            Constraint::Length(5),
            Constraint::Length(5),
            Constraint::Length(12),
            Constraint::Length(17),
            Constraint::Length(12),
            Constraint::Length(16),
            Constraint::Length(10),
            Constraint::Min(10),
        ],
    )
    .header(Row::new(["Time", "Mode", "Venue", "Market", "Side", "Type", "Price", "Filled", "Avg", "Status", "Tag", "Note"]).fg(DIM).bold())
    .block(block(format!("Orders ({} open / {n})", st.open_orders().count())))
    .row_highlight_style(hl())
    .highlight_symbol("▶ ");
    let mut ts = TableState::default().with_selected(Some(app.sel[3].min(n.saturating_sub(1))));
    f.render_stateful_widget(t, r, &mut ts);
}

fn positions(f: &mut Frame, r: Rect, app: &mut App) {
    let st = app.h.state.read();
    let parts = Layout::vertical([Constraint::Length(4), Constraint::Min(6), Constraint::Length(12)]).split(r);
    let s = st.portfolio.summary(&st.market);
    let summary = vec![
        Line::from(vec![
            Span::raw("net "),
            Span::styled(money(s.net), signed(s.net).bold()),
            Span::raw("   realized "),
            Span::styled(money(s.realized), signed(s.realized)),
            Span::raw("   unrealized "),
            Span::styled(money(s.unrealized), signed(s.unrealized)),
            Span::raw(format!("   fees {}", money(s.fees))),
        ]),
        Line::from(format!(
            "gross exposure {}   net exposure {}   volume {}   fills {}",
            money(s.gross_exposure),
            money(s.net_exposure),
            money(s.volume),
            st.portfolio.fill_count
        )),
    ];
    f.render_widget(Paragraph::new(summary).block(block("PnL")), parts[0]);
    let rows: Vec<Row> = st
        .portfolio
        .positions
        .values()
        .map(|p| {
            let mark = st.market.get(p.exchange, &p.instrument).and_then(|m| m.mid()).unwrap_or(p.avg_entry);
            let u = p.unrealized(mark);
            Row::new(vec![
                Cell::from(p.exchange.display_name()),
                Cell::from(p.instrument.to_string()),
                Cell::from(qty(p.qty)).style(signed(p.qty)),
                Cell::from(px(Some(p.avg_entry))),
                Cell::from(px(Some(mark))),
                Cell::from(money(p.realized_pnl)).style(signed(p.realized_pnl)),
                Cell::from(money(u)).style(signed(u)),
                Cell::from(money(p.fees)),
                Cell::from(money(p.net_pnl(mark))).style(signed(p.net_pnl(mark)).bold()),
            ])
        })
        .collect();
    let n = rows.len();
    let t = Table::new(
        rows,
        [
            Constraint::Length(14),
            Constraint::Length(15),
            Constraint::Length(12),
            Constraint::Length(13),
            Constraint::Length(13),
            Constraint::Length(13),
            Constraint::Length(13),
            Constraint::Length(10),
            Constraint::Min(12),
        ],
    )
    .header(Row::new(["Venue", "Market", "Qty", "Avg entry", "Mark", "Realized", "Unrealized", "Fees", "Net"]).fg(DIM).bold())
    .block(block("Positions"))
    .row_highlight_style(hl());
    let mut ts = TableState::default().with_selected(Some(app.sel[4].min(n.saturating_sub(1))));
    f.render_stateful_widget(t, parts[1], &mut ts);
    let bottom = Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)]).split(parts[2]);
    let eq: Vec<(f64, f64)> = st.portfolio.equity_curve.iter().map(|(t, v)| ((*t / 1000) as f64, *v)).collect();
    if eq.len() >= 2 {
        let (lo, hi) = eq.iter().fold((f64::MAX, f64::MIN), |(a, b), (_, v)| (a.min(*v), b.max(*v)));
        let pad = ((hi - lo) * 0.1).max(1.0);
        let ds = Dataset::default().marker(symbols::Marker::Braille).graph_type(GraphType::Line).style(Style::new().fg(ACCENT)).data(&eq);
        f.render_widget(
            Chart::new(vec![ds]).block(block("Equity")).x_axis(Axis::default().bounds([eq[0].0, eq[eq.len() - 1].0])).y_axis(
                Axis::default()
                    .bounds([lo - pad, hi + pad])
                    .labels([format!("{:.0}", lo - pad), format!("{:.0}", hi + pad)])
                    .style(Style::new().fg(DIM)),
            ),
            bottom[0],
        );
    } else {
        f.render_widget(Paragraph::new("collecting…").fg(DIM).block(block("Equity")), bottom[0]);
    }
    let bals: Vec<Row> = st
        .portfolio
        .balances
        .values()
        .map(|b| Row::new(vec![b.exchange.short().to_string(), b.asset.clone(), qty(b.free), qty(b.locked)]))
        .collect();
    let title = if st.mode == Mode::Paper { "Balances (live venues only)" } else { "Balances" };
    f.render_widget(
        Table::new(bals, [Constraint::Length(5), Constraint::Length(8), Constraint::Length(14), Constraint::Min(10)])
            .header(Row::new(["Venue", "Asset", "Free", "Locked"]).fg(DIM))
            .block(block(title)),
        bottom[1],
    );
}

fn strategies(f: &mut Frame, r: Rect, app: &mut App) {
    let st = app.h.state.read();
    if st.strategies.is_empty() {
        f.render_widget(
            Paragraph::new("No strategies configured.\n\nAdd [[strategies]] entries to your config (see `tradewind init-config`): market_maker, cross_arb, twap, ema_cross.")
                .wrap(Wrap { trim: true }).fg(DIM).block(block("Strategies")),
            r,
        );
        return;
    }
    let rows: Vec<Row> = st
        .strategies
        .iter()
        .map(|s| {
            let open = st.open_orders().filter(|o| o.request.tag == s.id).count();
            Row::new(vec![
                Cell::from(if s.enabled { "● ON" } else { "○ off" }).fg(if s.enabled { UP } else { DIM }),
                Cell::from(s.id.clone()).bold(),
                Cell::from(s.kind.clone()),
                Cell::from(open.to_string()),
                Cell::from(s.status.clone()),
            ])
        })
        .collect();
    let n = rows.len();
    let t = Table::new(
        rows,
        [Constraint::Length(7), Constraint::Length(16), Constraint::Length(14), Constraint::Length(6), Constraint::Min(20)],
    )
    .header(Row::new(["", "Id", "Kind", "Open", "Status"]).fg(DIM).bold())
    .block(block("Strategies"))
    .row_highlight_style(hl())
    .highlight_symbol("▶ ");
    let mut ts = TableState::default().with_selected(Some(app.sel[5].min(n.saturating_sub(1))));
    f.render_stateful_widget(t, r, &mut ts);
}

fn venues(f: &mut Frame, r: Rect, app: &mut App) {
    let st = app.h.state.read();
    let rows: Vec<Row> = st
        .market
        .venues
        .iter()
        .map(|(ex, v)| {
            let (sym, c) = match v.status {
                ConnectionStatus::Connected => ("● connected", UP),
                ConnectionStatus::Connecting => ("◌ connecting", WARN),
                ConnectionStatus::Reconnecting => ("↻ reconnecting", WARN),
                _ => ("○ down", DOWN),
            };
            let live = if st.is_live(*ex) {
                "LIVE"
            } else if tw_exchanges::supports_execution(*ex) {
                "paper (live-capable)"
            } else {
                "paper"
            };
            Row::new(vec![
                Cell::from(ex.display_name()).bold(),
                Cell::from(sym).fg(c),
                Cell::from(format!("{:.1}", v.rate)),
                Cell::from(v.msgs.to_string()),
                Cell::from(v.reconnects.to_string()),
                Cell::from(v.connected_since_ms.map(ago).unwrap_or("-".into())),
                Cell::from(ago(v.last_msg_ms)),
                Cell::from(live),
                Cell::from(v.detail.clone()).fg(DIM),
            ])
        })
        .collect();
    let n = rows.len();
    let t = Table::new(
        rows,
        [
            Constraint::Length(14),
            Constraint::Length(16),
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Length(6),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Length(21),
            Constraint::Min(10),
        ],
    )
    .header(Row::new(["Venue", "Status", "msg/s", "Msgs", "Recon", "Up", "Last", "Execution", "Detail"]).fg(DIM).bold())
    .block(block(format!("Venues · {} msgs total", st.market.total_msgs)))
    .row_highlight_style(hl());
    let mut ts = TableState::default().with_selected(Some(app.sel[6].min(n.saturating_sub(1))));
    f.render_stateful_widget(t, r, &mut ts);
}

fn log(f: &mut Frame, r: Rect, app: &mut App) {
    let st = app.h.state.read();
    let skip = app.sel[7];
    let lines: Vec<Line> = st
        .logs
        .iter()
        .skip(skip)
        .take(r.height as usize)
        .map(|l| {
            let (tag, c) = match l.level {
                LogLevel::Info => ("INFO ", Color::Gray),
                LogLevel::Warn => ("WARN ", WARN),
                LogLevel::Error => ("ERROR", DOWN),
                LogLevel::Trade => ("TRADE", UP),
                LogLevel::Alert => ("ALERT", Color::Magenta),
            };
            Line::from(vec![
                Span::styled(format!("{} ", clock(l.ts_ms)), Style::new().fg(DIM)),
                Span::styled(format!("{tag} "), Style::new().fg(c).bold()),
                Span::raw(l.msg.clone()),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines).block(block(format!("Log ({})", st.logs.len()))), r);
}

fn centered(r: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(r.width);
    let h = h.min(r.height);
    Rect { x: r.x + (r.width - w) / 2, y: r.y + (r.height - h) / 2, width: w, height: h }
}

fn ticket(f: &mut Frame, area: Rect, app: &App) {
    let Some(t) = &app.ticket else { return };
    let r = centered(area, 60, 14);
    f.render_widget(Clear, r);
    let st = app.h.state.read();
    let md = st.market.get(t.exchange, &t.instrument);
    let field = |fld: Field, label: &str, val: String| -> Line {
        let focused = t.field == fld;
        Line::from(vec![
            Span::styled(format!("{} {label:<8}", if focused { "▶" } else { " " }), Style::new().fg(if focused { ACCENT } else { DIM })),
            Span::styled(val, if focused { Style::new().bold().underlined() } else { Style::new() }),
        ])
    };
    let side_c = if t.side == Side::Buy { UP } else { DOWN };
    let ty = match t.order_type {
        OrderType::Limit => "LIMIT (GTC)",
        OrderType::Market => "MARKET",
        OrderType::PostOnly => "POST-ONLY",
    };
    let venue_label = if t.smart { "SMART ROUTE (all venues)".to_string() } else { t.exchange.display_name().to_string() };
    let mode = if t.smart {
        if st.mode == Mode::Live {
            "LIVE venues only"
        } else {
            "paper"
        }
    } else if st.is_live(t.exchange) {
        "LIVE"
    } else {
        "paper"
    };
    // Market orders are valued at mid, never at a stale limit price left in the field.
    let typed_px = if t.order_type == OrderType::Market { None } else { rust_decimal::Decimal::from_str_exact(&t.price).ok() };
    let notional = rust_decimal::Decimal::from_str_exact(&t.qty)
        .ok()
        .zip(typed_px.or(md.and_then(|m| m.mid())))
        .and_then(|(q, p)| q.checked_mul(p))
        .map(money)
        .unwrap_or("-".into());
    let mut lines = vec![
        Line::from(vec![
            Span::raw("  "),
            Span::styled(t.instrument.to_string(), Style::new().bold()),
            Span::raw(format!("   bid {}  ask {}", px(md.and_then(|m| m.bid())), px(md.and_then(|m| m.ask())))),
        ]),
        Line::from(""),
        field(Field::Side, "Side", format!("◀ {} ▶", t.side)).patch_style(Style::new().fg(side_c)),
        field(Field::Type, "Type", format!("◀ {ty} ▶")),
        field(Field::Qty, "Qty", format!("{}▏", t.qty)),
        field(Field::Price, "Price", if t.order_type == OrderType::Market { "market".into() } else { format!("{}▏", t.price) }),
        field(Field::Route, "Venue", format!("◀ {venue_label} ▶")),
        Line::from(""),
        Line::from(format!("  notional ≈ {notional}   mode {mode}")),
    ];
    if let Some(e) = &t.error {
        lines.push(Line::from(Span::styled(format!("  {e}"), Style::new().fg(DOWN))));
    }
    lines.push(Line::from(Span::styled("  Tab/↑↓ field · ←→ change · Enter submit · Esc close", Style::new().fg(DIM))));
    let title = format!("New order — {}", t.side);
    f.render_widget(Paragraph::new(lines).block(block(&title).border_style(Style::new().fg(side_c))), r);
}

fn help(f: &mut Frame, area: Rect) {
    let r = centered(area, 64, 24);
    f.render_widget(Clear, r);
    let keys = [
        ("1-8 / Tab / ←→", "switch tabs"),
        ("↑↓ j k PgUp PgDn g", "move selection"),
        ("Enter (Markets)", "open book for market"),
        ("/ (Markets)", "filter by venue or symbol"),
        ("[ ] (Book)", "previous / next market"),
        ("b / s", "order ticket: buy / sell selected market"),
        ("c (Orders)", "cancel selected order"),
        ("C", "cancel ALL open orders"),
        ("F", "flatten all positions (market, reduce-only)"),
        ("K", "toggle kill switch (blocks new orders, cancels all)"),
        ("Space (Strategies)", "enable / disable strategy"),
        ("R", "refresh live balances"),
        ("?", "this help"),
        ("q / Ctrl-C", "quit"),
    ];
    let mut lines = vec![Line::from("")];
    for (k, d) in keys {
        lines.push(Line::from(vec![Span::styled(format!("  {k:<22}"), Style::new().fg(ACCENT).bold()), Span::raw(d)]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("  press any key to close", Style::new().fg(DIM))).alignment(Alignment::Center));
    f.render_widget(Paragraph::new(lines).block(block("Keys")), r);
}

#[allow(dead_code)]
fn _dir() -> Direction {
    Direction::Horizontal
}
