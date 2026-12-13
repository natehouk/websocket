//! Native desktop GUI for Tradewind (egui / eframe).

use eframe::egui::{self, Color32, RichText, Ui};
use egui_plot::{Line, Plot, PlotPoints};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use std::str::FromStr;
use std::time::Duration;
use tw_core::{ConnectionStatus, ExchangeId, Instrument, OrderRequest, OrderStatus, OrderType, Side};
use tw_engine::state::{EngineState, LogLevel};
use tw_engine::{Command, EngineHandle, Mode};

const UP: Color32 = Color32::from_rgb(38, 201, 129);
const DOWN: Color32 = Color32::from_rgb(240, 82, 82);
const ACCENT: Color32 = Color32::from_rgb(122, 162, 247);
const DIM: Color32 = Color32::from_rgb(130, 135, 155);
const WARN: Color32 = Color32::from_rgb(224, 175, 104);

#[derive(PartialEq, Clone, Copy)]
enum BottomTab {
    Orders,
    Positions,
    Fills,
    Arbitrage,
    Venues,
    Strategies,
    Log,
}

struct TicketState {
    side: Side,
    order_type: OrderType,
    qty: String,
    price: String,
    smart: bool,
    msg: Option<String>,
}

pub struct TradewindApp {
    h: EngineHandle,
    selected: Option<(ExchangeId, Instrument)>,
    filter: String,
    tab: BottomTab,
    ticket: TicketState,
    confirm_flatten: bool,
}

fn fpx(d: Option<Decimal>) -> String {
    match d {
        None => "-".into(),
        Some(p) => {
            let dp = if p >= Decimal::from(10_000) {
                1
            } else if p >= Decimal::from(100) {
                2
            } else if p >= Decimal::ONE {
                4
            } else {
                6
            };
            format!("{:.*}", dp as usize, p.round_dp(dp))
        }
    }
}
fn fq(d: Decimal) -> String {
    let dp = if d.abs() >= Decimal::from(1000) {
        0
    } else if d.abs() >= Decimal::ONE {
        3
    } else {
        5
    };
    format!("{:.*}", dp as usize, d.round_dp(dp))
}
fn fm(d: Decimal) -> String {
    format!("{:.2}", d.round_dp(2))
}
fn col(d: Decimal) -> Color32 {
    if d > Decimal::ZERO {
        UP
    } else if d < Decimal::ZERO {
        DOWN
    } else {
        Color32::GRAY
    }
}
fn f64of(d: Decimal) -> f64 {
    d.to_f64().unwrap_or(0.0)
}
fn clock(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local).format("%H:%M:%S").to_string()).unwrap_or_default()
}
fn mono(s: impl Into<String>) -> RichText {
    RichText::new(s.into()).monospace()
}

impl TradewindApp {
    pub fn new(cc: &eframe::CreationContext<'_>, h: EngineHandle) -> Self {
        let mut v = egui::Visuals::dark();
        v.panel_fill = Color32::from_rgb(18, 20, 28);
        v.window_fill = Color32::from_rgb(24, 26, 36);
        v.extreme_bg_color = Color32::from_rgb(12, 13, 18);
        v.faint_bg_color = Color32::from_rgb(26, 28, 40);
        v.selection.bg_fill = Color32::from_rgb(48, 64, 112);
        cc.egui_ctx.set_visuals(v);
        let selected = h.state.read().market.markets.keys().next().cloned();
        Self {
            h,
            selected,
            filter: String::new(),
            tab: BottomTab::Orders,
            ticket: TicketState {
                side: Side::Buy,
                order_type: OrderType::Limit,
                qty: String::new(),
                price: String::new(),
                smart: false,
                msg: None,
            },
            confirm_flatten: false,
        }
    }

    fn header(&mut self, ui: &mut Ui, st: &EngineState) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("◆ TRADEWIND").color(ACCENT).strong().size(16.0));
            let (txt, c) = match st.mode {
                Mode::Paper => (" PAPER ", ACCENT),
                Mode::Live => (if st.testnet { " LIVE · TESTNET " } else { " LIVE " }, DOWN),
            };
            ui.label(RichText::new(txt).background_color(c).color(Color32::BLACK).strong());
            let up = st.market.venues.values().filter(|v| v.status == ConnectionStatus::Connected).count();
            let tot = st.market.venues.len();
            ui.separator();
            ui.label(RichText::new(format!("venues {up}/{tot}")).color(if up == tot { UP } else { WARN }));
            let rate: f64 = st.market.venues.values().map(|v| v.rate).sum();
            ui.label(format!("{rate:.0} msg/s"));
            ui.separator();
            let s = st.portfolio.summary(&st.market);
            ui.label("net PnL");
            ui.label(RichText::new(fm(s.net)).color(col(s.net)).strong().monospace());
            ui.label(format!("open orders {}", st.open_orders().count()));
            if st.recording {
                ui.label(RichText::new("● REC").color(DOWN));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ks = st.kill_switch;
                let b = egui::Button::new(
                    RichText::new(if ks { "⛔ KILL SWITCH ON" } else { "Kill switch" })
                        .color(if ks { Color32::WHITE } else { DOWN })
                        .strong(),
                )
                .fill(if ks { DOWN } else { Color32::TRANSPARENT });
                if ui.add(b).on_hover_text("Blocks new orders and cancels all open orders").clicked() {
                    self.h.send(Command::SetKillSwitch(!ks));
                }
                if ui.button("Flatten all").clicked() {
                    self.confirm_flatten = true;
                }
                if ui.button("Cancel all").clicked() {
                    self.h.send(Command::CancelAll);
                }
                ui.label(RichText::new(clock(tw_core::now_ms())).color(DIM).monospace());
            });
        });
    }

    fn market_list(&mut self, ui: &mut Ui, st: &EngineState) {
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("filter (e.g. BTC, kraken)"));
        ui.add_space(4.0);
        let f = self.filter.to_ascii_uppercase();
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("mkts").num_columns(4).striped(true).spacing([8.0, 3.0]).show(ui, |ui| {
                ui.label(RichText::new("Venue").color(DIM));
                ui.label(RichText::new("Market").color(DIM));
                ui.label(RichText::new("Mid").color(DIM));
                ui.label(RichText::new("24h").color(DIM));
                ui.end_row();
                for ((ex, inst), m) in &st.market.markets {
                    if !f.is_empty() && !inst.to_string().contains(&f) && !ex.display_name().to_ascii_uppercase().contains(&f) {
                        continue;
                    }
                    let key = (*ex, inst.clone());
                    let sel = self.selected.as_ref() == Some(&key);
                    if ui.selectable_label(sel, ex.short()).on_hover_text(ex.display_name()).clicked() {
                        self.selected = Some(key.clone());
                    }
                    if ui.selectable_label(sel, inst.to_string()).clicked() {
                        self.selected = Some(key);
                    }
                    ui.label(mono(fpx(m.mid())));
                    let ch = m.ticker.change_24h_pct;
                    ui.label(mono(ch.map(|c| format!("{:+.2}%", c.round_dp(2))).unwrap_or("-".into())).color(col(ch.unwrap_or_default())));
                    ui.end_row();
                }
            });
        });
    }

    fn center(&mut self, ui: &mut Ui, st: &EngineState) {
        let Some((ex, inst)) = self.selected.clone() else {
            ui.label("Select a market");
            return;
        };
        let Some(m) = st.market.get(ex, &inst) else { return };
        ui.horizontal(|ui| {
            ui.heading(RichText::new(format!("{} · {}", ex.display_name(), inst)).strong());
            ui.label(RichText::new(format!("bid {}", fpx(m.bid()))).color(UP).monospace());
            ui.label(RichText::new(format!("ask {}", fpx(m.ask()))).color(DOWN).monospace());
            ui.label(mono(format!("spread {} bps", m.spread_bps().map(|s| s.round_dp(2).to_string()).unwrap_or("-".into()))));
            ui.label(mono(format!("lat {:.0} ms", m.latency_ms)).color(DIM));
        });
        let h = ui.available_height();
        let chart_h = (h * 0.45).max(160.0);
        let pts: Vec<[f64; 2]> = m.mids.iter().map(|(t, v)| [(*t / 1000) as f64, *v]).collect();
        let up = pts.len() >= 2 && pts[pts.len() - 1][1] >= pts[0][1];
        Plot::new("mid_chart")
            .height(chart_h)
            .show_background(false)
            .allow_scroll(false)
            .x_axis_formatter(|g, _| clock((g.value * 1000.0) as i64))
            .show(ui, |p| {
                p.line(Line::new("mid", PlotPoints::from(pts)).color(if up { UP } else { DOWN }).width(1.5));
            });
        ui.columns(3, |c| {
            // Depth chart (cumulative)
            let mut cum = 0.0;
            let mut bids: Vec<[f64; 2]> = m
                .book
                .bids(50)
                .iter()
                .map(|l| {
                    cum += f64of(l.qty);
                    [f64of(l.price), cum]
                })
                .collect();
            bids.reverse();
            cum = 0.0;
            let asks: Vec<[f64; 2]> = m
                .book
                .asks(50)
                .iter()
                .map(|l| {
                    cum += f64of(l.qty);
                    [f64of(l.price), cum]
                })
                .collect();
            c[0].label(RichText::new("Depth").color(ACCENT).strong());
            Plot::new("depth").show_background(false).allow_scroll(false).show(&mut c[0], |p| {
                p.line(Line::new("bids", PlotPoints::from(bids)).color(UP).fill(0.0));
                p.line(Line::new("asks", PlotPoints::from(asks)).color(DOWN).fill(0.0));
            });
            // Ladder
            c[1].label(RichText::new("Order book").color(ACCENT).strong());
            let n = 14;
            let asks = m.book.asks(n);
            let bids = m.book.bids(n);
            let maxq = asks.iter().chain(bids.iter()).map(|l| l.qty).max().unwrap_or(Decimal::ONE);
            egui::Grid::new("ladder").num_columns(3).spacing([10.0, 1.0]).show(&mut c[1], |ui| {
                for l in asks.iter().rev() {
                    ui.label(mono(fpx(Some(l.price))).color(DOWN));
                    ui.label(mono(fq(l.qty)));
                    bar(ui, f64of(l.qty / maxq), Color32::from_rgb(120, 40, 40));
                    ui.end_row();
                }
                ui.label(mono(m.book.spread().map(|s| format!("Δ {}", fpx(Some(s)))).unwrap_or_default()).color(WARN));
                ui.end_row();
                for l in &bids {
                    ui.label(mono(fpx(Some(l.price))).color(UP));
                    ui.label(mono(fq(l.qty)));
                    bar(ui, f64of(l.qty / maxq), Color32::from_rgb(30, 100, 70));
                    ui.end_row();
                }
            });
            // Trades
            c[2].label(RichText::new("Trades").color(ACCENT).strong());
            egui::ScrollArea::vertical().id_salt("tape").show(&mut c[2], |ui| {
                egui::Grid::new("tape_g").num_columns(3).spacing([10.0, 1.0]).show(ui, |ui| {
                    for t in m.trades.iter().take(60) {
                        let cc = match t.side {
                            Some(Side::Buy) => UP,
                            Some(Side::Sell) => DOWN,
                            None => Color32::GRAY,
                        };
                        ui.label(mono(clock(t.ts_ms)).color(DIM));
                        ui.label(mono(fpx(Some(t.price))).color(cc));
                        ui.label(mono(fq(t.qty)));
                        ui.end_row();
                    }
                });
            });
        });
    }

    fn ticket(&mut self, ui: &mut Ui, st: &EngineState) {
        let Some((ex, inst)) = self.selected.clone() else { return };
        let md = st.market.get(ex, &inst);
        ui.label(RichText::new("Order ticket").color(ACCENT).strong());
        ui.label(format!("{} · {}", if self.ticket.smart { "Smart route" } else { ex.display_name() }, inst));
        let t = &mut self.ticket;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut t.side, Side::Buy, RichText::new("BUY").color(UP).strong());
            ui.selectable_value(&mut t.side, Side::Sell, RichText::new("SELL").color(DOWN).strong());
        });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut t.order_type, OrderType::Limit, "Limit");
            ui.selectable_value(&mut t.order_type, OrderType::Market, "Market");
            ui.selectable_value(&mut t.order_type, OrderType::PostOnly, "Post-only");
        });
        egui::Grid::new("tkt").num_columns(2).show(ui, |ui| {
            ui.label("Qty");
            ui.text_edit_singleline(&mut t.qty);
            ui.end_row();
            if t.order_type != OrderType::Market {
                ui.label("Price");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut t.price).desired_width(110.0));
                    if ui.small_button("bid").clicked() {
                        t.price = md.and_then(|m| m.bid()).map(|p| p.normalize().to_string()).unwrap_or_default();
                    }
                    if ui.small_button("ask").clicked() {
                        t.price = md.and_then(|m| m.ask()).map(|p| p.normalize().to_string()).unwrap_or_default();
                    }
                });
                ui.end_row();
            }
        });
        ui.checkbox(&mut t.smart, "Smart-route across all venues");
        let q = Decimal::from_str(t.qty.trim()).ok().filter(|q| *q > Decimal::ZERO);
        let p = Decimal::from_str(t.price.trim()).ok().filter(|p| *p > Decimal::ZERO);
        // Market orders are valued at mid, not at a stale limit price left in the field.
        let ref_px = if t.order_type == OrderType::Market { None } else { p }.or(md.and_then(|m| m.mid()));
        if let Some(n) = q.zip(ref_px).and_then(|(q, r)| q.checked_mul(r)) {
            ui.label(RichText::new(format!("notional ≈ {}", fm(n))).color(DIM));
        }
        let live = if t.smart { st.mode == Mode::Live } else { st.is_live(ex) };
        let label = format!("{} {}{}", t.side, if live { "LIVE" } else { "paper" }, if t.smart { " · SOR" } else { "" });
        let btn = egui::Button::new(RichText::new(label).strong().color(Color32::BLACK)).fill(if t.side == Side::Buy { UP } else { DOWN });
        if ui.add_sized([ui.available_width(), 28.0], btn).clicked() {
            match q {
                None => t.msg = Some("enter a quantity".into()),
                Some(_) if t.smart && t.order_type == OrderType::PostOnly => {
                    // Smart routing sends IOC taker legs; it cannot rest post-only.
                    t.msg = Some("post-only can't be smart-routed".into());
                }
                Some(_) if t.smart && t.order_type == OrderType::Limit && p.is_none() => {
                    t.msg = Some("enter a limit price".into());
                }
                Some(q) => {
                    if t.smart {
                        self.h.send(Command::SmartOrder {
                            instrument: inst.clone(),
                            side: t.side,
                            qty: q,
                            limit: if t.order_type == OrderType::Market { None } else { p },
                            venues: vec![],
                        });
                        t.msg = Some("smart order routed".into());
                    } else {
                        let req = match (t.order_type, p) {
                            (OrderType::Market, _) => Some(OrderRequest::market(ex, inst.clone(), t.side, q)),
                            (ot, Some(p)) => {
                                let r = OrderRequest::limit(ex, inst.clone(), t.side, q, p);
                                Some(if ot == OrderType::PostOnly { r.post_only() } else { r })
                            }
                            (_, None) => None,
                        };
                        match req {
                            Some(r) => {
                                self.h.send(Command::Place(r.with_tag("manual")));
                                t.msg = Some("order sent".into());
                            }
                            None => t.msg = Some("enter a price".into()),
                        }
                    }
                }
            }
        }
        if let Some(m) = &t.msg {
            ui.label(RichText::new(m).color(DIM));
        }
        ui.separator();
        let s = st.portfolio.summary(&st.market);
        ui.label(RichText::new("PnL").color(ACCENT).strong());
        egui::Grid::new("pnl").num_columns(2).show(ui, |ui| {
            for (k, v) in [
                ("Net", s.net),
                ("Realized", s.realized),
                ("Unrealized", s.unrealized),
                ("Fees", -s.fees),
                ("Gross exp.", s.gross_exposure),
            ] {
                ui.label(k);
                ui.label(mono(fm(v)).color(col(v)));
                ui.end_row();
            }
        });
        let eq: Vec<[f64; 2]> = st.portfolio.equity_curve.iter().map(|(t, v)| [(*t / 1000) as f64, *v]).collect();
        Plot::new("equity").height(120.0).show_axes([false, true]).show_background(false).allow_scroll(false).show(ui, |p| {
            p.line(Line::new("equity", PlotPoints::from(eq)).color(ACCENT));
        });
    }

    fn bottom(&mut self, ui: &mut Ui, st: &EngineState) {
        ui.horizontal(|ui| {
            for (t, name) in [
                (BottomTab::Orders, "Orders"),
                (BottomTab::Positions, "Positions"),
                (BottomTab::Fills, "Fills"),
                (BottomTab::Arbitrage, "Arbitrage"),
                (BottomTab::Venues, "Venues"),
                (BottomTab::Strategies, "Strategies"),
                (BottomTab::Log, "Log"),
            ] {
                ui.selectable_value(&mut self.tab, t, name);
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt("bottom").auto_shrink([false, false]).show(ui, |ui| match self.tab {
            BottomTab::Orders => {
                let mut v: Vec<_> = st.orders.values().collect();
                v.sort_by_key(|o| (o.status.is_terminal(), std::cmp::Reverse(o.updated_ms)));
                grid(
                    ui,
                    "orders",
                    &["Time", "Mode", "Venue", "Market", "Side", "Type", "Price", "Filled", "Avg", "Status", "Tag", ""],
                    |ui| {
                        for o in v.iter().take(300) {
                            let r = &o.request;
                            ui.label(mono(clock(o.created_ms)).color(DIM));
                            ui.label(RichText::new(if o.paper { "paper" } else { "LIVE" }).color(if o.paper { DIM } else { DOWN }));
                            ui.label(r.exchange.display_name());
                            ui.label(r.instrument.to_string());
                            ui.label(RichText::new(r.side.to_string()).color(if r.side == Side::Buy { UP } else { DOWN }));
                            ui.label(format!("{:?}", r.order_type));
                            ui.label(mono(fpx(r.price)));
                            ui.label(mono(format!("{}/{}", fq(o.filled_qty), fq(r.qty))));
                            ui.label(mono(if o.filled_qty.is_zero() { "-".into() } else { fpx(Some(o.avg_price)) }));
                            let c = match o.status {
                                OrderStatus::Filled => UP,
                                OrderStatus::Rejected => DOWN,
                                OrderStatus::Canceled | OrderStatus::Expired => DIM,
                                _ => ACCENT,
                            };
                            ui.label(RichText::new(format!("{:?}", o.status)).color(c))
                                .on_hover_text(o.reject_reason.clone().unwrap_or_default());
                            ui.label(RichText::new(&r.tag).color(DIM));
                            if o.status.is_open() && ui.small_button("cancel").clicked() {
                                self.h.send(Command::Cancel(o.client_id.clone()));
                            } else if !o.status.is_open() {
                                ui.label("");
                            }
                            ui.end_row();
                        }
                    },
                );
            }
            BottomTab::Positions => {
                grid(ui, "pos", &["Venue", "Market", "Qty", "Avg entry", "Mark", "Realized", "Unrealized", "Fees", "Net"], |ui| {
                    for p in st.portfolio.positions.values() {
                        let mark = st.market.get(p.exchange, &p.instrument).and_then(|m| m.mid()).unwrap_or(p.avg_entry);
                        ui.label(p.exchange.display_name());
                        ui.label(p.instrument.to_string());
                        ui.label(mono(fq(p.qty)).color(col(p.qty)));
                        ui.label(mono(fpx(Some(p.avg_entry))));
                        ui.label(mono(fpx(Some(mark))));
                        ui.label(mono(fm(p.realized_pnl)).color(col(p.realized_pnl)));
                        let u = p.unrealized(mark);
                        ui.label(mono(fm(u)).color(col(u)));
                        ui.label(mono(fm(p.fees)));
                        ui.label(mono(fm(p.net_pnl(mark))).color(col(p.net_pnl(mark))).strong());
                        ui.end_row();
                    }
                });
                if !st.portfolio.balances.is_empty() {
                    ui.separator();
                    grid(ui, "bal", &["Venue", "Asset", "Free", "Locked"], |ui| {
                        for b in st.portfolio.balances.values() {
                            ui.label(b.exchange.display_name());
                            ui.label(&b.asset);
                            ui.label(mono(fq(b.free)));
                            ui.label(mono(fq(b.locked)));
                            ui.end_row();
                        }
                    });
                }
            }
            BottomTab::Fills => {
                grid(ui, "fills", &["Time", "Venue", "Market", "Side", "Qty", "Price", "Fee", "Liq"], |ui| {
                    for f in st.portfolio.fills.iter().take(300) {
                        ui.label(mono(clock(f.ts_ms)).color(DIM));
                        ui.label(f.exchange.display_name());
                        ui.label(f.instrument.to_string());
                        ui.label(RichText::new(f.side.to_string()).color(if f.side == Side::Buy { UP } else { DOWN }));
                        ui.label(mono(fq(f.qty)));
                        ui.label(mono(fpx(Some(f.price))));
                        ui.label(mono(format!("{:.4}", f.fee)));
                        ui.label(format!("{:?}", f.liquidity));
                        ui.end_row();
                    }
                });
            }
            BottomTab::Arbitrage => {
                grid(ui, "arb", &["Instrument", "Buy", "Sell", "Gross bps", "Net bps", "Size"], |ui| {
                    for a in st.market.arbs(st.taker_fee_bps).iter().take(100) {
                        ui.label(a.instrument.to_string());
                        ui.label(mono(format!("{} @ {}", a.buy_ex.short(), fpx(Some(a.buy_px)))));
                        ui.label(mono(format!("{} @ {}", a.sell_ex.short(), fpx(Some(a.sell_px)))));
                        ui.label(mono(a.gross_bps.to_string()));
                        ui.label(mono(a.net_bps.to_string()).color(col(a.net_bps)).strong());
                        ui.label(mono(fq(a.size)));
                        ui.end_row();
                    }
                });
            }
            BottomTab::Venues => {
                grid(ui, "venues", &["Venue", "Status", "msg/s", "Messages", "Reconnects", "Execution", "Detail"], |ui| {
                    for (ex, v) in &st.market.venues {
                        ui.label(RichText::new(ex.display_name()).strong());
                        let (s, c) = match v.status {
                            ConnectionStatus::Connected => ("● connected", UP),
                            ConnectionStatus::Connecting => ("◌ connecting", WARN),
                            ConnectionStatus::Reconnecting => ("↻ reconnecting", WARN),
                            _ => ("○ down", DOWN),
                        };
                        ui.label(RichText::new(s).color(c));
                        ui.label(mono(format!("{:.1}", v.rate)));
                        ui.label(mono(v.msgs.to_string()));
                        ui.label(mono(v.reconnects.to_string()));
                        ui.label(if st.is_live(*ex) {
                            "LIVE"
                        } else if tw_exchanges::supports_execution(*ex) {
                            "paper · live-capable"
                        } else {
                            "paper"
                        });
                        ui.label(RichText::new(&v.detail).color(DIM));
                        ui.end_row();
                    }
                });
            }
            BottomTab::Strategies => {
                if st.strategies.is_empty() {
                    ui.label(RichText::new("No strategies configured. Add [[strategies]] to your config.").color(DIM));
                }
                grid(ui, "strats", &["", "Id", "Kind", "Status"], |ui| {
                    for s in &st.strategies {
                        let mut on = s.enabled;
                        if ui.checkbox(&mut on, "").changed() {
                            self.h.send(Command::ToggleStrategy(s.id.clone()));
                        }
                        ui.label(RichText::new(&s.id).strong());
                        ui.label(&s.kind);
                        ui.label(&s.status);
                        ui.end_row();
                    }
                });
            }
            BottomTab::Log => {
                for l in st.logs.iter().take(500) {
                    let (tag, c) = match l.level {
                        LogLevel::Info => ("INFO ", Color32::GRAY),
                        LogLevel::Warn => ("WARN ", WARN),
                        LogLevel::Error => ("ERROR", DOWN),
                        LogLevel::Trade => ("TRADE", UP),
                        LogLevel::Alert => ("ALERT", Color32::from_rgb(200, 120, 220)),
                    };
                    ui.horizontal(|ui| {
                        ui.label(mono(clock(l.ts_ms)).color(DIM));
                        ui.label(mono(tag).color(c).strong());
                        ui.label(&l.msg);
                    });
                }
            }
        });
    }
}

fn bar(ui: &mut Ui, frac: f64, c: Color32) {
    let w = 80.0;
    let (r, _) = ui.allocate_exact_size(egui::vec2(w, 12.0), egui::Sense::hover());
    let mut fill = r;
    fill.set_width((frac.clamp(0.0, 1.0) * w as f64) as f32);
    ui.painter().rect_filled(fill, 1.0, c);
}

fn grid(ui: &mut Ui, id: &str, headers: &[&str], body: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id).num_columns(headers.len()).striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
        for h in headers {
            ui.label(RichText::new(*h).color(DIM).strong());
        }
        ui.end_row();
        body(ui);
    });
}

impl eframe::App for TradewindApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
        let h = self.h.clone();
        let st = h.state.read();
        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(4.0);
            self.header(ui, &st);
            ui.add_space(4.0);
        });
        egui::Panel::left("markets").default_size(290.0).resizable(true).show(ui, |ui| self.market_list(ui, &st));
        egui::Panel::right("ticket").default_size(270.0).resizable(true).show(ui, |ui| self.ticket(ui, &st));
        egui::Panel::bottom("blotter").default_size(240.0).resizable(true).show(ui, |ui| self.bottom(ui, &st));
        egui::CentralPanel::default().show(ui, |ui| self.center(ui, &st));
        if self.confirm_flatten {
            egui::Window::new("Flatten all positions?").collapsible(false).resizable(false).show(ui.ctx(), |ui| {
                ui.label("Sends reduce-only market orders for every open position.");
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Flatten").color(DOWN)).clicked() {
                        self.h.send(Command::FlattenAll);
                        self.confirm_flatten = false;
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_flatten = false;
                    }
                });
            });
        }
    }

    fn on_exit(&mut self) {
        self.h.shutdown();
    }
}

/// Open the desktop window. Blocks until it is closed; must run on the main thread on macOS.
pub fn run(h: EngineHandle) -> anyhow::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Tradewind")
            .with_inner_size([1480.0, 920.0])
            .with_min_inner_size([1000.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native("Tradewind", opts, Box::new(move |cc| Ok(Box::new(TradewindApp::new(cc, h)))))
        .map_err(|e| anyhow::anyhow!("gui: {e}"))
}
