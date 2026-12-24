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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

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

/// How long [`flush`] waits at most. Whoever reads the log may have stopped
/// reading or be gone; the process ends all the same.
const FLUSH_LIMIT: Duration = Duration::from_secs(1);

enum LogMsg {
    Bytes(Vec<u8>),
    /// All before it is wanted out; its number is then in `AsyncSink::flushed`.
    Flush(u64),
}

struct AsyncSink {
    tx: SyncSender<LogMsg>,
    dropped: AtomicU64,
    /// Flushes asked for, and the last one done.
    asked: AtomicU64,
    flushed: Arc<AtomicU64>,
}

impl AsyncSink {
    /// Queues `msg`, waiting for room until `end`.
    fn send_until(&self, mut msg: LogMsg, end: Instant) -> bool {
        loop {
            match self.tx.try_send(msg) {
                Ok(()) => return true,
                Err(TrySendError::Full(back)) if Instant::now() < end => msg = back,
                Err(_) => return false,
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits until every line queued so far is written, until `end` at most.
    /// Allocates nothing: a crash report calls it too.
    fn flush_until(&self, end: Instant) -> bool {
        let number = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
        if !self.send_until(LogMsg::Flush(number), end) {
            return false;
        }
        while self.flushed.load(Ordering::Acquire) < number {
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }
}

static ASYNC_SINK: OnceLock<AsyncSink> = OnceLock::new();

fn sync_log_enabled(val: Option<&str>) -> bool {
    val.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
}

fn spawn_async_sink<W: Write + Send + 'static>(mut writer: W) -> AsyncSink {
    let (tx, rx) = mpsc::sync_channel::<LogMsg>(ASYNC_LOG_CAPACITY);
    let flushed = Arc::new(AtomicU64::new(0));
    let done = flushed.clone();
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
                            LogMsg::Flush(number) => {
                                let _ = writer.flush();
                                done.fetch_max(number, Ordering::Release);
                            }
                        }
                    }
                    let _ = writer.flush();
                }
                LogMsg::Flush(number) => {
                    let _ = writer.flush();
                    done.fetch_max(number, Ordering::Release);
                }
            }
        }
        let _ = writer.flush();
    });
    AsyncSink { tx, dropped: AtomicU64::new(0), asked: AtomicU64::new(0), flushed }
}

/// Waits until the lines logged so far are out, [`FLUSH_LIMIT`] at most: false
/// if they were not by then. Call it before every deliberate end of the
/// process, or the line that says why is lost: a thread of its own writes them.
/// (Nothing to do if logging is synchronous or not set up.)
pub fn flush() -> bool {
    if WRITER_ENDED.load(Ordering::Acquire) {
        return ASYNC_SINK.get().is_none();
    }
    ASYNC_SINK.get().is_none_or(|sink| sink.flush_until(Instant::now() + FLUSH_LIMIT))
}

static WRITER_ENDED: AtomicBool = AtomicBool::new(false);

/// The thread that writes the log was ended with the others (the end of the
/// process): nothing waits for it any more.
pub fn writer_ended() {
    WRITER_ENDED.store(true, Ordering::Release);
}

/// `println!` that goes on when nobody reads: the launcher that reads our
/// output may be gone, and `println!` panics then. For whatever is said while
/// the title runs. In one piece, like `println!`'s own line.
#[macro_export]
macro_rules! say {
    ($($what:tt)*) => { $crate::logging::say_line(::std::format!($($what)*)) };
}

/// See [`say!`](crate::say).
pub fn say_line(mut line: String) {
    line.push('\n');
    let _ = io::stdout().write_all(line.as_bytes());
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
            if std::thread::panicking() && !WRITER_ENDED.load(Ordering::Acquire) {
                let end = Instant::now() + FLUSH_LIMIT;
                let _ = sink.send_until(LogMsg::Bytes(buf), end) && sink.flush_until(end);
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
    use std::io::Read;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;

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
        assert!(sink.flush_until(Instant::now() + Duration::from_secs(30)));
        assert_eq!(&*out.lock().unwrap(), b"first\nsecond\n");
    }

    /// A writer that never comes back: the wait ends in time, with room in
    /// the queue and without.
    #[test]
    fn a_flush_that_cannot_be_done_ends_in_time() {
        struct Stuck;
        impl Write for Stuck {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                loop {
                    std::thread::park();
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let sink = spawn_async_sink(Stuck);
        sink.tx.send(LogMsg::Bytes(b"held\n".to_vec())).unwrap();
        let limit = Duration::from_millis(200);
        for fill in [false, true] {
            while fill && sink.tx.try_send(LogMsg::Bytes(Vec::new())).is_ok() {}
            let start = Instant::now();
            assert!(!sink.flush_until(start + limit));
            assert!(start.elapsed() >= limit && start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        }
    }

    // ---- a real process that ends on purpose

    const CHILD: &str = "LARP_TEST_LOGGING_CHILD";
    const LINES: usize = 500;
    const READY: &str = "ready to say it";

    /// Not a test by itself: what the two below start.
    #[test]
    fn child() {
        let Ok(what) = std::env::var(CHILD) else { return };
        if what == "said" {
            // The test program's own lines are out; then until the parent has
            // closed our output.
            println!("{READY}");
            let _ = io::stdin().read(&mut [0]);
            crate::say!("{what}: to nobody");
            let print = std::panic::catch_unwind(|| println!("to nobody"));
            // The code tells what `println!` does there.
            std::process::exit(if print.is_err() { 81 } else { 82 });
        }
        if what == "ended" {
            init();
            writer_ended();
            let start = Instant::now();
            let done = flush();
            std::process::exit(if !done && start.elapsed() < Duration::from_millis(900) { 83 } else { 84 });
        }
        init();
        for i in 0..LINES {
            tracing::error!("{what}: line {i} {}", "x".repeat(200));
        }
        tracing::error!("{what}: the last line");
        let start = Instant::now();
        let done = flush();
        let ms = start.elapsed().as_millis();
        // The code tells the parent what the log cannot.
        std::process::exit(if done { 78 } else if (900..4000).contains(&ms) { 79 } else { 80 });
    }

    fn start(what: &str) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "logging::tests::child", "--nocapture", "--test-threads=1"])
            .env(CHILD, what)
            .env_remove("LARP_LOG")
            .env_remove("RUST_LOG")
            .env_remove("LARP_SYNC_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[test]
    fn a_deliberate_exit_keeps_its_last_line() {
        let mut child = start("kept");
        let mut log = String::new();
        // Slow at first, so the lines are still queued when the child wants to go.
        std::thread::sleep(Duration::from_millis(300));
        child.stderr.take().unwrap().read_to_string(&mut log).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(78));
        assert_eq!(log.lines().filter(|l| l.contains("kept: line ")).count(), LINES);
        assert!(log.trim_end().ends_with("kept: the last line"), "{log}");
    }

    /// The pipe is open and full, and nobody reads it.
    #[test]
    fn a_deliberate_exit_does_not_wait_for_a_log_nobody_reads() {
        let mut child = start("unread");
        let end = Instant::now() + Duration::from_secs(60);
        let code = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code();
            }
            if Instant::now() >= end {
                let _ = child.kill();
                panic!("the child did not end");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(code, Some(79));
    }

    /// The reader is gone: nothing to wait for.
    #[test]
    fn a_deliberate_exit_with_the_reader_gone() {
        let mut child = start("gone");
        drop(child.stderr.take());
        assert_eq!(child.wait().unwrap().code(), Some(78));
    }

    /// The thread that writes the log was ended: no second is lost on it.
    #[test]
    fn a_flush_does_not_wait_for_a_writer_that_was_ended() {
        assert_eq!(start("ended").wait().unwrap().code(), Some(83));
    }

    /// The launcher is gone: what is said goes nowhere and ends nothing,
    /// where `println!` panics.
    #[test]
    fn what_is_said_to_nobody_ends_nothing() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "logging::tests::child", "--nocapture", "--test-threads=1"])
            .env(CHILD, "said")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (mut out, mut said, mut byte) = (child.stdout.take().unwrap(), Vec::new(), [0]);
        while !said.ends_with(READY.as_bytes()) {
            assert_eq!(out.read(&mut byte).unwrap(), 1, "the child did not start");
            said.push(byte[0]);
        }
        drop(out);
        child.stdin.take().unwrap().write_all(b"\n").unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(81));
    }
}
