//! Replay recorded market data (JSONL written by the recorder) into the engine,
//! for backtesting strategies against the paper exchange.

use anyhow::Result;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tw_core::MarketEvent;

/// Stream a recording. `speed` 1.0 = real time, 0 = as fast as possible.
pub fn spawn_replay(
    path: PathBuf,
    speed: f64,
    tx: mpsc::Sender<MarketEvent>,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<Result<u64>> {
    tokio::spawn(async move {
        let f = std::fs::File::open(&path)?;
        let mut n = 0u64;
        let mut prev_ts: Option<i64> = None;
        for line in BufReader::new(f).lines() {
            if *shutdown.borrow() {
                break;
            }
            let line = line?;
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if v["kind"] != "md" {
                continue;
            }
            let ts = v["ts"].as_i64().unwrap_or(0);
            let Ok(ev) = serde_json::from_value::<MarketEvent>(v["data"].clone()) else { continue };
            if speed > 0.0 {
                if let Some(p) = prev_ts {
                    let wait = ((ts - p).max(0) as f64 / speed) as u64;
                    if wait > 0 {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_millis(wait.min(5_000))) => {}
                            _ = shutdown.changed() => break,
                        }
                    }
                }
            }
            prev_ts = Some(ts);
            if tx.send(ev).await.is_err() {
                break;
            }
            n += 1;
        }
        Ok(n)
    })
}
