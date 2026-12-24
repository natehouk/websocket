//! Generic reconnecting WebSocket runner. Each venue implements [`WsProtocol`];
//! the runner owns connection lifecycle, heartbeats, backoff and staleness.

use anyhow::Result;
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};
use tw_core::{ConnectionStatus, ExchangeId, MarketEvent};

#[async_trait]
pub trait WsProtocol: Send + 'static {
    fn exchange(&self) -> ExchangeId;
    /// Human label for this connection (e.g. "binance spot").
    fn label(&self) -> String {
        self.exchange().to_string()
    }
    /// Endpoint to connect to. Async because some venues (KuCoin) hand out tokens over REST.
    async fn url(&mut self) -> Result<String>;
    /// Messages to send right after connecting.
    fn subscriptions(&mut self) -> Vec<String>;
    /// Delay between connect and the first subscription (Crypto.com asks for ~1s).
    fn subscribe_delay(&self) -> Duration {
        Duration::ZERO
    }
    /// Parse one text frame. Push normalized events to `out`; return frames to send back.
    fn handle_text(&mut self, text: &str, out: &mut Vec<MarketEvent>) -> Result<Vec<String>>;
    /// Binary frames (HTX sends gzip). Default: treat as UTF-8.
    fn handle_binary(&mut self, data: &[u8], out: &mut Vec<MarketEvent>) -> Result<Vec<String>> {
        let s = String::from_utf8_lossy(data).into_owned();
        self.handle_text(&s, out)
    }
    /// Application-level keepalive: (interval, frame).
    fn heartbeat(&self) -> Option<(Duration, String)> {
        None
    }
    /// Reset any per-connection state (channel ids, snapshot flags).
    fn on_connect(&mut self) {}
    /// Reconnect when nothing arrives for this long.
    fn stale_after(&self) -> Duration {
        Duration::from_secs(45)
    }
}

/// Return this from `handle_text` to end the session and reconnect
/// (venue asked us to, or the stream is unrecoverable).
#[derive(Debug)]
pub struct ReconnectRequested(pub String);

impl std::fmt::Display for ReconnectRequested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "reconnect requested: {}", self.0)
    }
}
impl std::error::Error for ReconnectRequested {}

pub struct FeedHandle {
    pub exchange: ExchangeId,
    pub label: String,
    pub task: JoinHandle<()>,
}

/// Spawn a feed. It runs until `shutdown` flips to true.
pub fn run_feed<P: WsProtocol>(
    mut proto: P,
    scope: Vec<tw_core::Instrument>,
    tx: mpsc::Sender<MarketEvent>,
    mut shutdown: watch::Receiver<bool>,
) -> FeedHandle {
    let exchange = proto.exchange();
    let label = proto.label();
    let lbl = label.clone();
    let conn = format!("{label} [{}]", scope.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(","));
    let status = move |status: ConnectionStatus, detail: String| MarketEvent::Status {
        exchange,
        status,
        detail,
        conn: conn.clone(),
        scope: scope.clone(),
    };
    let task = tokio::spawn(async move {
        let mut backoff = Duration::from_millis(500);
        loop {
            if *shutdown.borrow() {
                break;
            }
            let _ = tx.send(status(ConnectionStatus::Connecting, lbl.clone())).await;
            let started = std::time::Instant::now();
            let res = session(&mut proto, &tx, &mut shutdown, &status).await;
            if *shutdown.borrow() {
                break;
            }
            let detail = match res {
                Ok(()) => "connection closed".to_string(),
                Err(e) => format!("{e:#}"),
            };
            warn!(target: "feed", "{lbl}: {detail}");
            // A session that lived a while resets the backoff.
            if started.elapsed() > Duration::from_secs(60) {
                backoff = Duration::from_millis(500);
            }
            let _ = tx.send(status(ConnectionStatus::Reconnecting, detail)).await;
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = shutdown.changed() => {}
            }
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
        let _ = tx.send(status(ConnectionStatus::Disconnected, lbl)).await;
    });
    FeedHandle { exchange, label, task }
}

async fn session<P: WsProtocol>(
    proto: &mut P,
    tx: &mpsc::Sender<MarketEvent>,
    shutdown: &mut watch::Receiver<bool>,
    status: &(impl Fn(ConnectionStatus, String) -> MarketEvent + Send + Sync),
) -> Result<()> {
    let url = proto.url().await?;
    debug!(target: "feed", "{} connecting {url}", proto.label());
    let (ws, _) = tokio::time::timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(url.as_str()))
        .await
        .map_err(|_| anyhow::anyhow!("connect timeout"))??;
    let (mut sink, mut stream) = ws.split();
    proto.on_connect();
    let delay = proto.subscribe_delay();
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    for sub in proto.subscriptions() {
        sink.send(Message::Text(sub.into())).await?;
    }
    info!(target: "feed", "{} connected", proto.label());
    let _ = tx.send(status(ConnectionStatus::Connected, proto.label())).await;

    let hb = proto.heartbeat();
    let mut hb_timer = tokio::time::interval(hb.as_ref().map(|h| h.0).unwrap_or(Duration::from_secs(3600)));
    hb_timer.tick().await;
    let stale = proto.stale_after();
    // Absolute deadline: heartbeat ticks must not extend it, only received data.
    let mut deadline = tokio::time::Instant::now() + stale;
    let mut out = Vec::with_capacity(64);
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                let _ = sink.send(Message::Close(None)).await;
                return Ok(());
            }
            _ = hb_timer.tick() => {
                if let Some((_, frame)) = &hb {
                    sink.send(Message::Text(frame.clone().into())).await?;
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                anyhow::bail!("no data for {}s", stale.as_secs());
            }
            msg = stream.next() => {
                let msg = match msg {
                    None => return Ok(()),
                    Some(m) => m?,
                };
                deadline = tokio::time::Instant::now() + stale;
                let replies = match msg {
                    Message::Text(t) => proto.handle_text(t.as_str(), &mut out),
                    Message::Binary(b) => proto.handle_binary(&b, &mut out),
                    Message::Ping(p) => { sink.send(Message::Pong(p)).await?; Ok(vec![]) }
                    Message::Close(f) => anyhow::bail!("closed by server: {f:?}"),
                    _ => Ok(vec![]),
                };
                match replies {
                    Ok(r) => for frame in r { sink.send(Message::Text(frame.into())).await?; },
                    Err(e) if e.is::<ReconnectRequested>() => return Err(e),
                    Err(e) => debug!(target: "feed", "{} parse error: {e:#}", proto.label()),
                }
                for ev in out.drain(..) {
                    if tx.send(ev).await.is_err() {
                        return Ok(()); // engine gone
                    }
                }
            }
        }
    }
}
