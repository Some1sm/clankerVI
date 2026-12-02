//! One log line per XGameSave call (`save call api=... hr=... ms=...`), so a
//! run shows which save path the title takes and which call fails or never
//! completes: the API, the container, the blobs with their sizes, the
//! HRESULT, how long the call took, and for async calls the block's queue.
//!
//! Written by a thread of its own (AGENTS.md rule 31): the title's thread
//! only formats its line and hands it over; when the writer falls behind,
//! lines are dropped and counted (the next line written says how many), the
//! caller never waits. The writer emits through `tracing`, so the lines land
//! in the run's log.txt with everything else.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::Instant;

use super::xgameruntime::HRESULT;

/// Lines the writer may hold before callers' lines are dropped. Save calls
/// come a few per second at most, so this only fills if stderr stalls.
const BACKLOG: usize = 1024;

/// Lines dropped because the writer fell behind, since the start.
static DROPPED: AtomicU64 = AtomicU64::new(0);

enum Line {
    Info(String),
    /// Rule 32: the title called something we do not answer.
    Error(String),
}

fn writer() -> Option<&'static SyncSender<Line>> {
    static LOG: OnceLock<Option<SyncSender<Line>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Line>(BACKLOG);
        std::thread::Builder::new()
            .name("save log".into())
            .spawn(move || {
                let mut reported = 0;
                for line in rx {
                    let dropped = DROPPED.load(Ordering::Relaxed);
                    if dropped != reported {
                        tracing::warn!(lines = dropped - reported, "save log: lines dropped, the writer fell behind");
                        reported = dropped;
                    }
                    match line {
                        Line::Info(text) => tracing::info!("save call {text}"),
                        Line::Error(text) => tracing::error!("save call {text}"),
                    }
                }
            })
            .ok()?;
        Some(tx)
    })
    .as_ref()
}

fn send(line: Line) {
    let Some(tx) = writer() else {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) = tx.try_send(line) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// A save call under way; [`Call::end`] logs it.
pub struct Call {
    api: &'static str,
    start: Instant,
}

pub fn start(api: &'static str) -> Call {
    Call {
        api,
        start: Instant::now(),
    }
}

impl Call {
    /// Logs the call with its result and `detail` (`key=value` pairs).
    pub fn end(self, hr: HRESULT, detail: std::fmt::Arguments<'_>) -> HRESULT {
        let ms = self.start.elapsed().as_secs_f64() * 1000.0;
        let thread = std::thread::current().id();
        send(Line::Info(format!(
            "api={} {detail} hr={:#010x} ms={ms:.2} thread={thread:?}",
            self.api, hr as u32
        )));
        hr
    }
}

/// Rule 32: the title called a save slot we do not implement. Logged as an
/// error with the slot every time (save calls are rare), never silent.
pub fn unanswered(slot: usize, what: &str) {
    send(Line::Error(format!(
        "api=UNIMPLEMENTED slot={slot:#x} ({what}): the title called a game-save method we do not answer; it gets E_NOTIMPL and its save may never be written"
    )));
}

/// Blob names and sizes as `[name:bytes,...]`.
pub fn blobs<'a>(blobs: impl IntoIterator<Item = (&'a str, Option<usize>)>) -> String {
    let parts: Vec<String> = blobs
        .into_iter()
        .map(|(name, size)| match size {
            Some(size) => format!("{name}:{size}"),
            None => format!("{name}:deleted"),
        })
        .collect();
    format!("[{}]", parts.join(","))
}
