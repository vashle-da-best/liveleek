//! One tracing setup for every binary.
//!
//! Filter with `LARP_LOG` (falls back to `RUST_LOG`), e.g.
//! `LARP_LOG=larp_loader=trace,info`. A plain release build logs info
//! and above whatever the filter asks for; a build with the `diagnostics`
//! feature can log every level and by default logs the layer's own debug
//! lines too.
//!
//! # Levels
//!
//! - `error`: something failed and has consequences the layer cannot
//!   cover (the device is removed, a call with no fallback fails).
//! - `warn`: something went wrong or is not supported and the layer fell
//!   back in a way that may show (a feature refused, a file missing, a view
//!   left null). Once per kind, with a count if it repeats; never for an
//!   expected event.
//! - `info`, what a release build shows: what is running (build, console,
//!   title, device, the settings and switches in effect, the upscaler),
//!   milestones (the world is running, the title exited), and the periodic
//!   frame line with the presents' timing. A few dozen lines at the start,
//!   then a few lines each report.
//! - `debug`, what a diagnostics build shows: the periodic reports of
//!   counters, once-per-kind notes, the debugging switches' states, and
//!   events that come at most a few hundred times a run.
//! - `trace`: one line per object, call or frame beyond that; shown only
//!   when `LARP_LOG` asks for it.
//!
//! # Form
//!
//! - A message starts with its subject and a colon (`copy queue: ...`,
//!   `pipelines: ...`): the thing it is about, in plain words, not the
//!   module, which the target already names.
//! - Then what happened, in plain words. A report says what it counts and
//!   over what (`per frame`, `since the last line`).
//! - Every number has a label and a unit (`sent 12.3 MB/frame`,
//!   `waited 0.4 ms`); identifiers are fields (`hash=...`).
//! - No history and no commentary: no "as before", run names, or why the
//!   code is as it is. That is for comments.
//! - A count that shows a wrong premise when it is not 0 says `expected 0`.
//! - A long report continues on lines indented two spaces; no line much
//!   past 200 characters.

use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::OnceLock;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

/// The filter without `LARP_LOG`: info, and in a diagnostics build the
/// debug lines of the layer's own crates (every target starting `larp`).
const DEFAULT: &str = if cfg!(feature = "diagnostics") {
    "info,larp=debug"
} else {
    "info"
};

/// Bounded message queue for the background stderr writer thread so logging on
/// the GPU submit or render threads never blocks on synchronous console/pipe
/// I/O. Set `LARP_SYNC_LOG=1` to write synchronously (for crash triage).
const ASYNC_LOG_CAPACITY: usize = 4096;

enum LogMsg {
    Bytes(Vec<u8>),
    Flush(mpsc::SyncSender<()>),
}

struct AsyncSink {
    tx: SyncSender<LogMsg>,
    dropped: AtomicU64,
}

static ASYNC_SINK: OnceLock<AsyncSink> = OnceLock::new();

fn sync_log_enabled(val: Option<&str>) -> bool {
    val.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
}

fn spawn_async_sink<W: Write + Send + 'static>(mut writer: W) -> AsyncSink {
    let (tx, rx) = mpsc::sync_channel::<LogMsg>(ASYNC_LOG_CAPACITY);
    let _ = std::thread::Builder::new().name("larp-log".into()).spawn(move || {
        while let Ok(msg) = rx.recv() {
            match msg {
                LogMsg::Bytes(buf) => {
                    let _ = writer.write_all(&buf);
                    // Drain any immediately queued lines before flushing once.
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            LogMsg::Bytes(more) => {
                                let _ = writer.write_all(&more);
                            }
                            LogMsg::Flush(done) => {
                                let _ = writer.flush();
                                let _ = done.send(());
                            }
                        }
                    }
                    let _ = writer.flush();
                }
                LogMsg::Flush(done) => {
                    let _ = writer.flush();
                    let _ = done.send(());
                }
            }
        }
        let _ = writer.flush();
    });
    AsyncSink { tx, dropped: AtomicU64::new(0) }
}

/// Flushes all queued async log lines to stderr (no-op if synchronous logging
/// is active or logging has not been initialized).
pub fn flush() {
    if let Some(sink) = ASYNC_SINK.get() {
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if sink.tx.send(LogMsg::Flush(done_tx)).is_ok() {
            let _ = done_rx.recv();
        }
    }
}

#[derive(Clone, Copy)]
struct AsyncStderrMakeWriter;

struct AsyncLineWriter {
    buf: Vec<u8>,
}

impl Write for AsyncLineWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for AsyncLineWriter {
    fn drop(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        if let Some(sink) = ASYNC_SINK.get() {
            let buf = std::mem::take(&mut self.buf);
            if std::thread::panicking() {
                let _ = sink.tx.send(LogMsg::Bytes(buf));
                flush();
                return;
            }
            match sink.tx.try_send(LogMsg::Bytes(buf)) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    sink.dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(LogMsg::Bytes(buf))) => {
                    let _ = io::stderr().write_all(&buf);
                }
                Err(TrySendError::Disconnected(LogMsg::Flush(_))) => {}
            }
        } else {
            let _ = io::stderr().write_all(&self.buf);
        }
    }
}

impl<'a> MakeWriter<'a> for AsyncStderrMakeWriter {
    type Writer = AsyncLineWriter;

    fn make_writer(&'a self) -> Self::Writer {
        AsyncLineWriter { buf: Vec::with_capacity(192) }
    }
}

pub fn init() {
    let filter = std::env::var("LARP_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok()
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(DEFAULT));
    let sync_mode = sync_log_enabled(std::env::var("LARP_SYNC_LOG").ok().as_deref());
    if sync_mode {
        let _ = tracing_subscriber::registry()
            .with(CAP)
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(true)
                    .with_writer(std::io::stderr),
            )
            .try_init();
    } else {
        let _ = ASYNC_SINK.get_or_init(|| spawn_async_sink(io::stderr()));
        let _ = tracing_subscriber::registry()
            .with(CAP)
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(true)
                    .with_writer(AsyncStderrMakeWriter),
            )
            .try_init();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct SharedBuf(Arc<Mutex<Vec<u8>>>);
    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn sync_log_env_parses_opt_in_values() {
        assert!(!sync_log_enabled(None));
        assert!(!sync_log_enabled(Some("0")));
        assert!(!sync_log_enabled(Some("off")));
        assert!(sync_log_enabled(Some("1")));
        assert!(sync_log_enabled(Some("TRUE")));
        assert!(sync_log_enabled(Some(" yes ")));
    }

    #[test]
    fn async_sink_preserves_order_and_flushes() {
        let out = Arc::new(Mutex::new(Vec::new()));
        let sink = spawn_async_sink(SharedBuf(out.clone()));
        sink.tx.send(LogMsg::Bytes(b"first\n".to_vec())).unwrap();
        sink.tx.send(LogMsg::Bytes(b"second\n".to_vec())).unwrap();
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        sink.tx.send(LogMsg::Flush(done_tx)).unwrap();
        done_rx.recv().unwrap();
        assert_eq!(&*out.lock().unwrap(), b"first\nsecond\n");
    }
}
