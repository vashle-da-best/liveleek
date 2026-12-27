//! Small savings of processor time, each behind a switch of its own, on since
//! 28 December 2026: flown together, .34 ms a frame less on the fast drive
//! with frame generation, .6 to .8 without. [`Win::FrameCause`] saves nothing,
//! it only writes to the log, so it stays off unless asked for.
//! `LARP_SMALL_WINS=0` turns all of them off, `1` all on; a switch of its own
//! ([`Win::name`]), set to anything but nothing, wins over it either way, so
//! that one can be left out or flown alone.
//!
//! None changes what is drawn or what a shader reads. What each did is in one
//! of the processor lines (`crate::cpuline`), with the figures both ways
//! where they are counted both ways, so that two ordinary logs compare them.

use std::ffi::OsStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// The switch of all of them.
const ALL: &str = "LARP_SMALL_WINS";

/// One of the savings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Win {
    /// The title's write-back of cache lines is left out while the heap feed
    /// is on (the runtime's `heap_events`).
    SkipWriteBack,
    /// The title clears a command context with cached stores, not `clzero`
    /// (the runtime's `hooks::console_insn_fast_paths`).
    ContextStores,
    /// The heap pass changes what differs of a slot's entry, in place
    /// (`crate::draw`).
    PicksInPlace,
    /// Slots of textures the feed told of are made on a thread of the
    /// layer's before the submission asks for them (`crate::slotsahead`).
    SlotsAhead,
    /// The `Sleep(0)` in the title's recording tasks (the runtime's
    /// `subrender::waves`).
    TaskSleep,
    /// A closed buffer object's bytes are read and compared outside the lock
    /// that all uploads share (`crate::shadow`).
    UploadsApart,
    /// They are read and compared in one walk (`crate::shadow`).
    UploadOneWalk,
    /// A line for each frame over 50 ms with its cause (`crate::hitch`).
    FrameCause,
}

const WINS: usize = Win::FrameCause as usize + 1;

impl Win {
    const EACH: [Win; WINS] = [
        Win::SkipWriteBack,
        Win::ContextStores,
        Win::PicksInPlace,
        Win::SlotsAhead,
        Win::TaskSleep,
        Win::UploadsApart,
        Win::UploadOneWalk,
        Win::FrameCause,
    ];

    /// Its own switch.
    pub const fn name(self) -> &'static str {
        match self {
            Win::SkipWriteBack => "LARP_SKIP_WRITEBACK",
            Win::ContextStores => "LARP_CONTEXT_STORES",
            Win::PicksInPlace => "LARP_PICKS_IN_PLACE",
            Win::SlotsAhead => "LARP_SLOTS_AHEAD",
            Win::TaskSleep => "LARP_SKIP_TASK_SLEEP",
            Win::UploadsApart => "LARP_UPLOADS_APART",
            Win::UploadOneWalk => "LARP_UPLOAD_ONE_WALK",
            Win::FrameCause => "LARP_FRAME_CAUSE",
        }
    }
}

/// Which are on, `read` giving a variable's value: a win's own switch if it
/// says anything, else [`ALL`], else on for all that save time.
fn states(read: impl Fn(&str) -> Option<std::ffi::OsString>) -> [bool; WINS] {
    let said = |name: &str| read(name).filter(|v| !v.to_string_lossy().trim().is_empty());
    let on = |name: &str, value: &OsStr| larp_core::switch::value_on(name, Some(value));
    let all = said(ALL).map(|v| on(ALL, &v));
    Win::EACH.map(|win| said(win.name()).map_or(all.unwrap_or(win != Win::FrameCause), |v| on(win.name(), &v)))
}

/// Whether `win` is on, for the whole run.
#[inline]
pub fn on(win: Win) -> bool {
    static STATES: OnceLock<[bool; WINS]> = OnceLock::new();
    STATES.get_or_init(|| states(|name| std::env::var_os(name)))[win as usize]
}

/// Says once which are on, and adds the line to the processor lines. Called
/// by the runtime before the title runs.
pub fn install() {
    let named = |wanted: bool| {
        let names: Vec<_> = Win::EACH.into_iter().filter(|&w| on(w) == wanted).map(Win::name).collect();
        if names.is_empty() { "none".to_owned() } else { names.join(", ") }
    };
    tracing::info!("small wins ({ALL}): on: {}; off: {}", named(true), named(false));
    if crate::cpuline::on() {
        crate::cpuline::on_line(line);
    }
}

/// What the line counts, since the start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Count {
    /// Ranges the title wrote back, their bytes, and those left out.
    WriteBacks,
    WriteBackBytes,
    WriteBacksSkipped,
    /// The recording tasks' `Sleep(0)`: left out.
    SleepsSkipped,
    /// Closed buffer objects' uploads, the time in them, and that of it spent
    /// waiting for the lock all uploads share.
    Uploads,
    UploadBytes,
    UploadNs,
    UploadWaitNs,
    /// Slots looked at ahead, those of them left to the submission (their
    /// texture's copies do not run before every reader yet), and the time of
    /// it, on the layer's thread.
    AheadSeen,
    AheadLeft,
    AheadNs,
}

const COUNTS: usize = Count::AheadNs as usize + 1;

static COUNTED: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Nothing where no line would say it.
#[inline]
pub fn count(what: Count, n: u64) {
    if n > 0 && crate::cpuline::on() {
        COUNTED[what as usize].fetch_add(n, Ordering::Relaxed);
    }
}

/// The line of what was counted since the last one, over `frames` frames.
fn line(frames: f64) -> Option<String> {
    static LAST: std::sync::Mutex<[u64; COUNTS]> = std::sync::Mutex::new([0; COUNTS]);
    let now: [u64; COUNTS] = std::array::from_fn(|i| COUNTED[i].load(Ordering::Relaxed));
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let since = std::array::from_fn(|i| now[i].wrapping_sub(last[i]));
    *last = now;
    said(&since, frames)
}

fn said(since: &[u64; COUNTS], frames: f64) -> Option<String> {
    if frames <= 0.0 || since.iter().all(|&n| n == 0) {
        return None;
    }
    let per = |what: Count| since[what as usize] as f64 / frames;
    Some(format!(
        "  small savings, per frame: title write-backs {:.0} ({:.0} KB), {:.0} of them left out; Sleep(0) of recording tasks \
         left out {:.1}; closed buffer objects' uploads {:.0} ({:.0} KB read) took {:.2} ms on all threads, {:.2} of it \
         waiting for the uploads' lock; texture slots looked at ahead {:.1}, {:.1} of them left to the submission, {:.2} ms \
         on a thread of their own",
        per(Count::WriteBacks),
        per(Count::WriteBackBytes) / 1024.0,
        per(Count::WriteBacksSkipped),
        per(Count::SleepsSkipped),
        per(Count::Uploads),
        per(Count::UploadBytes) / 1024.0,
        per(Count::UploadNs) / 1e6,
        per(Count::UploadWaitNs) / 1e6,
        per(Count::AheadSeen),
        per(Count::AheadLeft),
        per(Count::AheadNs) / 1e6,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(vars: &[(&str, &str)]) -> [bool; WINS] {
        states(|name| vars.iter().find(|v| v.0 == name).map(|v| v.1.into()))
    }

    #[test]
    fn the_savings_are_on_and_one_switch_turns_all_off_or_on() {
        let usual = Win::EACH.map(|win| win != Win::FrameCause);
        assert_eq!(with(&[]), usual);
        assert_eq!(with(&[(ALL, " ")]), usual);
        assert_eq!(with(&[(ALL, "0")]), [false; WINS]);
        assert_eq!(with(&[(ALL, "1")]), [true; WINS]);
    }

    #[test]
    fn a_wins_own_switch_goes_before_the_one_of_all() {
        for win in Win::EACH {
            let mut alone = [false; WINS];
            alone[win as usize] = true;
            assert!(with(&[(win.name(), "on")])[win as usize], "{win:?}");
            assert!(!with(&[(win.name(), "0")])[win as usize], "{win:?}");
            assert_eq!(with(&[(ALL, "0"), (win.name(), "1")]), alone, "{win:?}");
            assert_eq!(with(&[(ALL, "1"), (win.name(), "0 ")]), alone.map(|on| !on), "{win:?}");
            // Named, but with nothing said: as if it were not.
            assert_eq!(with(&[(ALL, "1"), (win.name(), "")]), [true; WINS], "{win:?}");
        }
    }

    #[test]
    fn the_line_is_of_what_was_counted_per_frame() {
        let mut since = [0; COUNTS];
        assert_eq!(said(&since, 10.0), None);
        since[Count::Uploads as usize] = 100;
        since[Count::UploadNs as usize] = 25_000_000;
        since[Count::WriteBacks as usize] = 20;
        since[Count::WriteBacksSkipped as usize] = 20;
        let line = said(&since, 10.0).unwrap();
        assert!(line.contains("write-backs 2 (0 KB), 2 of them left out"), "{line}");
        assert!(line.contains("uploads 10 (0 KB read) took 2.50 ms"), "{line}");
        assert_eq!(said(&since, 0.0), None);
    }
}
