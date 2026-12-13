//! Append-only JSONL journals for orders/fills and recorded market data.

use anyhow::Result;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;

pub struct Journal {
    w: BufWriter<File>,
    lines: u64,
}

impl Journal {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let f = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self { w: BufWriter::new(f), lines: 0 })
    }

    pub fn write<T: Serialize>(&mut self, kind: &str, v: &T) -> Result<()> {
        let line = serde_json::json!({"ts": tw_core::now_ms(), "kind": kind, "data": v});
        serde_json::to_writer(&mut self.w, &line)?;
        self.w.write_all(b"\n")?;
        self.lines += 1;
        if self.lines.is_multiple_of(64) {
            self.w.flush()?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> Result<()> {
        Ok(self.w.flush()?)
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        let _ = self.w.flush();
    }
}
