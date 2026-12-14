//! `tradewind` — multi-venue crypto trading engine and market monitor.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;
use tw_core::{ExchangeId, Instrument};
use tw_engine::config::MarketConfig;
use tw_engine::{Config, Engine, Mode};

const EXAMPLE_CONFIG: &str = include_str!("../../../config/example.toml");

#[derive(Parser)]
#[command(name = "tradewind", version, about = "Multi-venue crypto trading engine and market monitor (TUI + GUI)")]
struct Cli {
    /// Config file (default: ~/.config/tradewind/config.toml if present, else built-in defaults).
    #[arg(short, long, global = true, env = "TRADEWIND_CONFIG")]
    config: Option<PathBuf>,
    /// Only connect to these venues (comma separated), e.g. binance,okx,kraken.
    #[arg(short, long, global = true, value_delimiter = ',')]
    exchanges: Vec<String>,
    /// Override markets: venue:SYMBOL pairs, e.g. binance:BTC/USDT,okx:ETH/USDT:PERP.
    #[arg(short, long, global = true, value_delimiter = ',')]
    markets: Vec<String>,
    /// Allow live trading (also requires mode = "live" in the config).
    #[arg(long, global = true)]
    live: bool,
    /// Skip the interactive live-trading confirmation.
    #[arg(long, global = true)]
    yes: bool,
    /// Record all market data to this JSONL file.
    #[arg(long, global = true)]
    record: Option<PathBuf>,
    /// Log file (UI modes never log to the terminal).
    #[arg(long, global = true)]
    log_file: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Ui {
    Tui,
    Gui,
    Headless,
}

#[derive(Subcommand)]
enum Cmd {
    /// Terminal UI (default).
    Tui,
    /// Native desktop GUI.
    Gui,
    /// No UI: run the engine and print a periodic summary.
    Headless {
        /// Summary interval in seconds.
        #[arg(long, default_value_t = 5)]
        every: u64,
    },
    /// Replay a recording through the paper exchange (backtest).
    Replay {
        file: PathBuf,
        /// 1.0 = real time, 0 = as fast as possible.
        #[arg(long, default_value_t = 1.0)]
        speed: f64,
        #[arg(long, value_enum, default_value_t = Ui::Tui)]
        ui: Ui,
    },
    /// List supported venues and capabilities.
    Exchanges,
    /// Write an example config file.
    InitConfig {
        #[arg(default_value = "tradewind.toml")]
        path: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Validate the config and print the resolved markets.
    Check,
}

fn launched_from_app_bundle() -> bool {
    std::env::current_exe().map(|p| p.to_string_lossy().contains(".app/Contents/MacOS/")).unwrap_or(false)
}

fn default_config_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let p = PathBuf::from(home).join(".config/tradewind/config.toml");
    p.exists().then_some(p)
}

fn load_config(cli: &Cli) -> Result<Config> {
    let mut cfg = match cli.config.clone().or_else(default_config_path) {
        Some(p) => Config::load(&p)?,
        None => Config::default(),
    };
    if !cli.markets.is_empty() {
        let mut by_ex: Vec<MarketConfig> = vec![];
        for m in &cli.markets {
            let (ex, sym) = m.split_once(':').with_context(|| format!("market {m:?} should look like binance:BTC/USDT"))?;
            let ex: ExchangeId = ex.parse()?;
            let inst: Instrument = sym.parse()?;
            match by_ex.iter_mut().find(|c| c.exchange == ex) {
                Some(c) => c.instruments.push(inst),
                None => by_ex.push(MarketConfig { exchange: ex, instruments: vec![inst] }),
            }
        }
        cfg.markets = by_ex;
    }
    if !cli.exchanges.is_empty() {
        let keep: Vec<ExchangeId> = cli.exchanges.iter().map(|e| e.parse()).collect::<Result<_, _>>()?;
        cfg.markets.retain(|m| keep.contains(&m.exchange));
        if cfg.markets.is_empty() {
            bail!("no configured markets on {:?}", cli.exchanges);
        }
    }
    if cli.record.is_some() {
        cfg.record_path = cli.record.clone();
    }
    cfg.validate()?;
    Ok(cfg)
}

fn init_logging(cli: &Cli, to_stderr: bool) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_env("TRADEWIND_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    if to_stderr && cli.log_file.is_none() {
        tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
        return None;
    }
    let path = cli.log_file.clone().unwrap_or_else(|| std::env::temp_dir().join("tradewind.log"));
    let dir = path.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "tradewind.log".into());
    let appender = tracing_appender::rolling::never(dir, name);
    let (nb, guard) = tracing_appender::non_blocking(appender);
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(nb).init();
    Some(guard)
}

fn confirm_live(cfg: &Config, cli: &Cli) -> Result<()> {
    if cfg.mode != Mode::Live {
        if cli.live {
            eprintln!("--live given but config mode is \"paper\"; running in paper mode.");
        }
        return Ok(());
    }
    if !cli.live {
        eprintln!("config mode is \"live\" but --live was not given; running in PAPER mode.");
        return Ok(());
    }
    if cli.yes {
        return Ok(());
    }
    eprintln!("\n  ⚠  LIVE TRADING{}: real orders will be sent to venues with API keys set.", if cfg.testnet { " (testnet)" } else { "" });
    eprintln!(
        "     Risk limits: max order {} / max position {} / session loss {}",
        cfg.risk.max_order_notional, cfg.risk.max_position_notional, cfg.risk.max_session_loss
    );
    eprint!("     Type LIVE to continue: ");
    std::io::stderr().flush()?;
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    if s.trim() != "LIVE" {
        bail!("aborted");
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match &cli.cmd {
        Some(Cmd::Exchanges) => {
            println!("{:<14} {:<14} {:<6} {:<6} execution", "id", "name", "spot", "perp");
            for ex in ExchangeId::ALL {
                println!(
                    "{:<14} {:<14} {:<6} {:<6} {}",
                    ex.as_str(),
                    ex.display_name(),
                    if tw_exchanges::supports_kind(ex, tw_core::InstrumentKind::Spot) { "yes" } else { "-" },
                    if tw_exchanges::supports_kind(ex, tw_core::InstrumentKind::Perp) { "yes" } else { "-" },
                    if tw_exchanges::supports_execution(ex) { "live + paper" } else { "paper" }
                );
            }
            return Ok(());
        }
        Some(Cmd::InitConfig { path, force }) => {
            if path.exists() && !force {
                bail!("{} exists (use --force to overwrite)", path.display());
            }
            std::fs::write(path, EXAMPLE_CONFIG)?;
            println!("wrote {}", path.display());
            return Ok(());
        }
        Some(Cmd::Check) => {
            let cfg = load_config(&cli)?;
            println!("mode: {:?}{}", cfg.mode, if cfg.testnet { " (testnet)" } else { "" });
            for (ex, i) in cfg.all_markets() {
                println!("  {:<14} {i}", ex.display_name());
            }
            println!("{} strategies, {} alerts — config OK", cfg.strategies.len(), cfg.alerts.len());
            return Ok(());
        }
        _ => {}
    }

    let mut cfg = load_config(&cli)?;
    let ui = match &cli.cmd {
        // Launched from Tradewind.app (Finder/Dock): open the GUI.
        None if launched_from_app_bundle() => Ui::Gui,
        None | Some(Cmd::Tui) => Ui::Tui,
        Some(Cmd::Gui) => Ui::Gui,
        Some(Cmd::Headless { .. }) => Ui::Headless,
        Some(Cmd::Replay { ui, .. }) => *ui,
        _ => unreachable!(),
    };
    let replay = match &cli.cmd {
        Some(Cmd::Replay { file, speed, .. }) => {
            cfg.mode = Mode::Paper; // backtests never trade live
            Some((file.clone(), *speed))
        }
        _ => None,
    };
    confirm_live(&cfg, &cli)?;
    let _guard = init_logging(&cli, matches!(ui, Ui::Headless));

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(4).thread_name("tw-rt").build()?;
    let (mut engine, handle) = Engine::new(cfg, cli.live);
    let engine_task = rt.spawn(async move {
        match replay {
            Some((f, s)) => engine.spawn_replay(f, s),
            None => engine.spawn_feeds(),
        }
        engine.run().await;
    });

    let result = match ui {
        Ui::Tui => tw_tui::run(handle.clone()),
        Ui::Gui => tw_gui::run(handle.clone()),
        Ui::Headless => {
            let every = match &cli.cmd {
                Some(Cmd::Headless { every }) => *every,
                _ => 5,
            };
            rt.block_on(headless(handle.clone(), every))
        }
    };
    handle.shutdown();
    let _ = rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), engine_task).await });
    rt.shutdown_timeout(Duration::from_secs(2));
    result
}

async fn headless(h: tw_engine::EngineHandle, every: u64) -> Result<()> {
    let mut iv = tokio::time::interval(Duration::from_secs(every.max(1)));
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = iv.tick() => {
                let st = h.state.read();
                let up = st.market.venues.values().filter(|v| v.status == tw_core::ConnectionStatus::Connected).count();
                let s = st.portfolio.summary(&st.market);
                let best = st.market.arbs(st.taker_fee_bps).into_iter().next();
                println!(
                    "[{}] venues {up}/{} · msgs {} · open {} · net {} · best arb {}",
                    chrono::Local::now().format("%H:%M:%S"),
                    st.market.venues.len(),
                    st.market.total_msgs,
                    st.open_orders().count(),
                    s.net.round_dp(2),
                    best.map(|a| format!("{} {}→{} {}bps", a.instrument, a.buy_ex.short(), a.sell_ex.short(), a.net_bps)).unwrap_or("-".into())
                );
            }
        }
    }
    Ok(())
}
