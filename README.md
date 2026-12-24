# Tradewind

A multi-venue crypto **trading engine and market monitor** written in Rust, with a terminal UI (ratatui) and a native desktop GUI (egui), built for macOS.

It streams normalized order books, trades and tickers from **16 exchanges**, keeps an exact-decimal L2 book per market, shows cross-venue prices and arbitrage in real time, and trades through one order-management system: a realistic **paper exchange** by default, or signed REST clients on **8 venues** when you opt in to live trading.

> **Safety first.** Tradewind starts in **paper mode**. Real orders need `mode = "live"` in the config **and** `--live` on the command line **and** API keys in the environment, and you then have to type `LIVE` to confirm. Every order, manual or from a strategy, passes pre-trade risk checks. A kill switch and a session-loss limit stop everything.

---

## Contents

- [Features](#features)
- [Supported venues](#supported-venues)
- [Quick start](#quick-start)
- [macOS app](#macos-app)
- [Configuration](#configuration)
- [Live trading](#live-trading)
- [Terminal UI](#terminal-ui)
- [Desktop GUI](#desktop-gui)
- [Strategies](#strategies)
- [Record, replay and backtest](#record-replay-and-backtest)
- [Architecture](#architecture)
- [Development](#development)
- [Known limitations and roadmap](#known-limitations-and-roadmap)

## Features

**Market monitor**
- Live L2 books, trades and 24h tickers from 16 venues, normalized to one model (`BTC/USDT`, `ETH/USDT:PERP`)
- Exact `Decimal` prices and sizes end to end; no float drift in books, fills or PnL
- Consolidated top of book (NBBO) per instrument, crossed-market detection, and a ranked table of cross-venue arbitrage opportunities net of fees
- Depth ladder, cumulative depth chart, mid-price chart, trade tape, microprice, book imbalance and liquidity within ±10 bps
- Per-venue health: connection state, messages/s, reconnects, feed latency; automatic reconnect with exponential backoff and stale-feed detection
- Sizes normalized to base units everywhere (OKX swap contracts and Deribit inverse USD sizes are converted), and a venue's quotes are dropped the moment it disconnects so nothing trades against a stale book

**Trading engine**
- Order management with full lifecycle (pending → new → partial → filled / canceled / rejected)
- **Paper exchange** that matches against the live books: market orders sweep real depth, resting orders fill when prints trade through them or the book moves through them, post-only and FOK rules apply, and maker/taker fees are configurable
- **Pre-trade risk counts working orders**: position limits assume every working order on that side fills, reduce-only orders can never flip a position, market orders are valued across the depth they'd sweep, and the session-loss limit blocks new risk before the kill switch trips
- **Live execution** (signed REST) on Binance, Binance USD-M, Coinbase, Kraken, Bybit, OKX, Bitget and KuCoin, with fills reconciled by polling order status
- **Pre-trade risk**: max order notional, max position notional, open-order cap, price band from mid, order-rate limit, reduce-only enforcement, kill switch, and a session-loss limit that trips the kill switch
- **Smart order router** that splits a parent order across venues by best price after fees (IOC legs)
- Portfolio with average-cost accounting: realized and unrealized PnL, fees, exposure, equity curve, live balances
- **Strategies**: market maker, cross-venue arbitrage, TWAP and EMA crossover; enable and disable them at runtime
- Price, spread, arbitrage and venue-down **alerts**
- JSONL **journal** of every order and fill, a market-data **recorder**, and **replay** for backtesting

**Front ends**
- TUI with 8 tabs, an order-ticket popup, filtering and full keyboard control
- Native GUI with a market list, charts, ladder, tape, order ticket, PnL and blotter tabs
- Headless mode for servers and logging

## Supported venues

| Venue | Spot | Perps | Market data | Live execution |
|---|:-:|:-:|---|:-:|
| Binance | ✓ | | depth20@100ms, trades, 24h ticker | ✓ |
| Binance USD-M | | ✓ | depth20@100ms (`/public`), aggTrades + 24h ticker (`/market`) | ✓ |
| Coinbase | ✓ | | level2, market_trades, ticker | ✓ (CDP keys: ES256 or Ed25519) |
| Kraken | ✓ | | WS v2 book/25, trade, ticker | ✓ |
| Bitstamp | ✓ | | order_book (top 100), live_trades | paper |
| Bybit | ✓ | ✓ | v5 orderbook.50, publicTrade, tickers | ✓ |
| OKX | ✓ | ✓ | v5 books, trades, tickers | ✓ |
| Bitfinex | ✓ | | book P0/25, trades, ticker | paper |
| KuCoin | ✓ | | level2Depth50, match, snapshot | ✓ |
| Gate | ✓ | | order_book 20@100ms, trades, tickers | paper |
| Gemini | ✓ | | v2 l2 + trades | paper |
| HTX | ✓ | | depth.step0, trade.detail, detail.merged (gzip) | paper |
| Bitget | ✓ | ✓ | v2 books15, trade, ticker | ✓ (spot) |
| Crypto.com | ✓ | ✓ | book.10, trade, ticker | paper |
| Deribit | | ✓ | book 20@100ms, trades, ticker | paper |
| Hyperliquid | | ✓ | l2Book, trades, activeAssetCtx | paper |

"Paper" means market data is live but orders go to the simulated exchange. Run `tradewind exchanges` for the same list. BitMEX was dropped: it closed on 23 Sept 2026.

## Quick start

```sh
# Rust 1.95+ (https://rustup.rs)
git clone https://github.com/natehouk/websocket.git
cd websocket
cargo run --release              # terminal UI, paper mode, default markets on all 16 venues
cargo run --release -- gui       # desktop GUI
```

Useful variations:

```sh
tradewind -e binance,okx,kraken                  # only these venues
tradewind -m binance:BTC/USDT,okx:BTC/USDT:PERP  # exactly these markets
tradewind headless --every 5                     # no UI, prints a summary line
tradewind init-config                            # writes tradewind.toml (commented example)
tradewind --config tradewind.toml check          # validate a config
```

Logs go to `$TMPDIR/tradewind.log` in UI modes (`--log-file` to change it, `TRADEWIND_LOG=debug` for more detail).

## macOS app

CI builds a **universal (Apple Silicon + Intel)** binary, `Tradewind.app` and a DMG on every push. Download them from the workflow run's **Artifacts** (or from a GitHub Release when a `v*` tag is pushed). To build locally on a Mac:

```sh
./scripts/build-macos.sh      # → dist/Tradewind.app, dist/tradewind, dist/*.dmg, dist/*.zip
```

Launching `Tradewind.app` from Finder opens the GUI. The bundled `tradewind` binary is the full CLI, so the TUI is `dist/tradewind`. The app is ad-hoc signed, not notarized, so the first time you open it, right-click → **Open** (or run `xattr -dr com.apple.quarantine Tradewind.app`).

## Configuration

Tradewind reads `--config <file>`, then `~/.config/tradewind/config.toml`, then falls back to built-in defaults (BTC, ETH and SOL across all 16 venues). `tradewind init-config` writes a fully commented example; [`config/example.toml`](config/example.toml) is the same file.

```toml
mode = "paper"             # or "live" (needs --live too)
testnet = false            # Binance/Bybit testnets, OKX demo trading; other venues can't trade in testnet sessions
taker_fee_bps = 10         # used by arbitrage math and the router

[risk]
max_order_notional = 25000
max_position_notional = 100000
max_open_orders = 200
price_band_pct = 5
max_orders_per_sec = 20
max_session_loss = 5000

[paper]
maker_fee_bps = 1
taker_fee_bps = 5
starting_cash = 100000
fill_ratio = 1.0

[[markets]]
exchange = "okx"
instruments = [{ base = "BTC", quote = "USDT" }, { base = "BTC", quote = "USDT", kind = "perp" }]

[[strategies]]
type = "cross_arb"
id = "arb-btc"
instrument = { base = "BTC", quote = "USDT" }
venues = []
min_net_bps = 5
max_size = 0.01
cooldown_ms = 5000
enabled = false

[[alerts]]
kind = "arb_above_bps"
bps = 10
```

Optional keys: `journal_dir` (order and fill journal), `record_path` (market-data recording), `trade_history` and `chart_points`.

## Live trading

1. Create API keys with **trade** permission only (never withdrawal). Restrict them to your IP where the venue allows it.
2. Export them. Keys are only read from the environment, never from files:

   | Variable | Notes |
   |---|---|
   | `TW_<VENUE>_API_KEY` | e.g. `TW_BINANCE_API_KEY`, `TW_BINANCE_USDM_API_KEY`, `TW_OKX_API_KEY` |
   | `TW_<VENUE>_API_SECRET` | Coinbase: the CDP private key (EC PEM or base64 Ed25519); `\n` escapes are fine |
   | `TW_<VENUE>_PASSPHRASE` | required for OKX, KuCoin and Bitget |

3. Set `mode = "live"` (and ideally `testnet = true` first), then run `tradewind --config live.toml --live`. In a testnet session only Binance, Binance USD-M, Bybit and OKX (demo) can trade; Coinbase, Kraken, Bitget and KuCoin have no test environment wired up, so they stay market-data only rather than reaching production.
4. Type `LIVE` at the prompt. The header turns red and shows `LIVE`. Venues without keys or without an execution client reject orders rather than silently paper-trading.

On exit, Tradewind cancels its open orders. **Use small sizes first.** The connectors follow each venue's documented API, but every exchange has its own rules on symbols, tick and lot sizes and rate limits (see [limitations](#known-limitations-and-roadmap)).

## Terminal UI

```
 ◆ TRADEWIND  PAPER   venues 17/17  4120 msg/s  net PnL 4.57  open 0  22:41:27
 1 Markets │ 2 Book │ 3 Arbitrage │ 4 Orders │ 5 Positions │ 6 Strategies │ 7 Venues │ 8 Log
╭ Binance · BTC/USDT ───────────────╮╭ Mid price ──────────────────╮╭ Trades ─────────────╮
│   97003.0     0.65000 ████        ││        ⣀⡠⠤⠒⠊⠉⠉⠒⠢⣀            ││22:41:27  97000.5 …  │
│   97002.0     0.52500 ████        ││   ⣀⠤⠊          ⠑⠤⣀⡀          ││                     │
│   97001.0     0.40000 ███         ││⠤⠊                 ⠈⠑⠒⠤       ││                     │
│     spread 1.0000 (0.10 bps)      │╰─────────────────────────────╯│                     │
│   97000.0     0.50000 ███         │╭ Stats ──────────────────────╮│                     │
│   96999.0     0.60000 ████        ││microprice 97000.6  imb +0.04 ││                     │
```

| Key | Action |
|---|---|
| `1`–`8`, `Tab`, `←` `→` | switch tabs |
| `↑` `↓` `j` `k` `PgUp` `PgDn` `g` | move selection |
| `Enter` (Markets) | open the book for that market |
| `/` (Markets) | filter by venue or symbol |
| `[` `]` (Book) | previous / next market |
| `b` / `s` | order ticket: buy / sell (limit, market, post-only, or smart route) |
| `c` (Orders) / `C` | cancel selected / cancel all |
| `F` | flatten every position (reduce-only market orders) |
| `K` | kill switch (blocks new orders and cancels all) |
| `Space` (Strategies) | enable / disable a strategy |
| `R` | refresh live balances |
| `?` / `q` | help / quit |

## Desktop GUI

`tradewind gui` (or open `Tradewind.app`): a filterable market list on the left, mid-price and depth charts with a ladder and trade tape in the center, an order ticket with PnL and an equity curve on the right, and a blotter with Orders, Positions, Fills, Arbitrage, Venues, Strategies and Log tabs along the bottom. The header has the kill switch, Cancel all and Flatten all (with confirmation).

## Strategies

All strategies are off by default. Turn them on with `enabled = true` or at runtime (`Space` in the TUI, a checkbox in the GUI). Their orders are tagged with the strategy id and go through the same risk checks as manual orders. Disabling a strategy cancels its open orders.

| Type | What it does |
|---|---|
| `market_maker` | Two-sided post-only quotes around the microprice with an inventory skew and a max inventory; requotes when fair value moves by `requote_bps` |
| `cross_arb` | When one venue's bid exceeds another's ask by more than `min_net_bps` after taker fees on both legs, sends IOC buy and sell legs sized to the top of book |
| `twap` | Splits `total_qty` into `slices` over `duration_secs`; each slice is a marketable IOC limit capped at `limit_bps` through the touch |
| `ema_cross` | Fast/slow EMA on mids sampled every `sample_secs`; targets long, flat or short (`allow_short`) with market orders |

New strategies implement the `Strategy` trait in `crates/tw-engine/src/strategy` (`on_market`, `on_order`, `on_timer`) and return `Action`s.

## Record, replay and backtest

```sh
tradewind --record recordings/md.jsonl headless       # record live market data
tradewind replay recordings/md.jsonl --speed 10       # replay at 10× through the paper exchange (TUI)
tradewind replay recordings/md.jsonl --speed 0 --ui headless   # as fast as possible
```

Replay always runs in paper mode, so strategies and manual orders are tested against the recorded books.

## Architecture

```
crates/
├── tw-core        domain types: ExchangeId, Instrument, orders, fills, positions, events, OrderBook
├── tw-exchanges   generic reconnecting WebSocket runner + 15 protocol modules (16 venues),
│                  signed REST execution clients (8 venues), credentials
├── tw-engine      event loop, market state + NBBO + arbitrage scan, OMS, paper exchange,
│                  risk, portfolio/PnL, smart order router, strategies, alerts,
│                  journal, recorder/replay
├── tw-tui         ratatui terminal UI
├── tw-gui         egui/eframe desktop GUI
└── tw-app         `tradewind` binary (CLI, config, logging, live-trading gate)
```

One engine task owns all state. Feed tasks push normalized `MarketEvent`s into a bounded channel. UI commands, venue responses and a 250 ms timer arrive on their own channels. The TUI and GUI read a shared snapshot under a read lock at about 15 fps and send `Command`s back. Each venue's `WsProtocol` only describes its URL, subscriptions, heartbeat and parsing; the shared runner handles connection, backoff, ping/pong and stale-feed reconnects.

## Development

```sh
cargo test --workspace                                   # 61 tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
TW_DUMP_TUI=1 cargo test -p tw-tui every_tab_renders -- --nocapture   # print every TUI tab
```

The tests cover parsers for every venue (using sample payloads in each venue's documented format), request signing (Binance and Kraken against their published test vectors, and the Coinbase JWT shape), the order book, position and PnL math, risk limits, the paper matching rules, the smart router, strategies, and an end-to-end engine run (order → risk → paper fill → PnL → kill switch, plus an arbitrage strategy and smart routing).

**Adding a venue:** implement `WsProtocol` in `tw-exchanges/src/md/<venue>.rs` (and optionally `ExecutionClient` in `exec/`), add it to `ExchangeId` and `registry.rs`, and add a fixture test.

## Known limitations and roadmap

- **Live connectors haven't been exercised against real accounts yet.** They follow each venue's published API, and the signing schemes are tested against official vectors where those exist. Start on testnet or with tiny sizes.
- **No instrument metadata yet:** prices and sizes aren't rounded to each venue's tick and lot sizes, so a venue can reject an order that's too precise. Next step: load exchange info on startup.
- Live fills come from polling order status about once a second. Private WebSocket user-data streams would make this faster.
- Books come from snapshot-style channels where possible. Checksum validation (Kraken, OKX, Bitget) and REST snapshot plus diff sync aren't implemented yet.
- WebSockets connect directly and don't use an HTTPS proxy.
- Execution on Bitget is spot only. Bitstamp, Bitfinex, Gate, Gemini, HTX, Crypto.com, Deribit, Hyperliquid and BitMEX are market-data plus paper only for now.
- PnL and the session-loss limit add amounts across quote currencies as-is. That's fine when everything is quoted in USD/USDT/USDC; mixing quotes (e.g. BTC-quoted pairs) needs FX conversion, which is next on the list.
- Fees are taken as reported. Venues that charge fees in the base asset or another coin (OKX `feeCcy`, KuCoin, Bybit spot) aren't converted to quote yet.
- Replay drives market data at recorded pace, but strategy timers still use wall-clock time.
- Traditional instruments (equities, futures, FX) are planned. `Instrument` and `ExchangeId` are the extension points.
- The app isn't notarized; Developer ID signing can be added to CI once there's a certificate.

## License

MIT — see [LICENSE](LICENSE).
