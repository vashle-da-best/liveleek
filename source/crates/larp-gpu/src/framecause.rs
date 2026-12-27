//! `LARP_FRAME_CAUSE` (`crate::smallwins`): a line for each title frame of
//! [`crate::hitch::FELT_MS`] or more that says what took long in it, so that
//! the log of an ordinary run names the cause of a jerk without a second one.
//!
//! The calls known to stall now and then are timed where they are made
//! ([`watch`]): buffers, heaps and textures made, lists opened and allocators
//! reset, slots made by the submission, pipelines made, asks for a pipeline that
//! is not made yet. One of [`LONG`] or
//! more is noted with its thread, in the frame it ended in; a shorter one
//! costs two reads of the clock and is forgotten. The frame's begin takes the
//! notes, and says them if the frame was long. With them go the longest stay
//! in one of the layer's stages and the longest `ExecuteCommandLists`
//! (`crate::hitch` has those).
//!
//! What it says are the long things that ended in the frame, longest first:
//! one on a thread of the layer's own need not have held the frame up, which
//! is why each has its thread.

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::smallwins::{Win, on};

/// So long is worth a note.
const LONG: Duration = Duration::from_millis(3);
/// So many notes are kept of a frame, and so many said.
const KEPT: usize = 32;
const SAID: usize = 6;
/// So many lines at most in [`OVER`]: a load is one long frame after another.
const LINES: usize = 10;
const OVER: Duration = Duration::from_secs(10);

/// What is timed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum What {
    UploadBuffer,
    CardBuffer,
    PlacedBuffer,
    Heap,
    CardHeap,
    Texture,
    ListOpened,
    AllocatorReset,
    AllocatorMade,
    ListMade,
    Slots,
    Pipeline,
    PipelineWait,
}

impl What {
    const fn name(self) -> &'static str {
        match self {
            What::UploadBuffer => "upload buffer made",
            What::CardBuffer => "card buffer made",
            What::PlacedBuffer => "buffer placed in a heap",
            What::Heap => "buffer heap made",
            What::CardHeap => "card heap made",
            What::Texture => "texture made",
            What::ListOpened => "command list reset",
            What::AllocatorReset => "command allocator reset",
            What::AllocatorMade => "command allocator made",
            What::ListMade => "command list made",
            What::Slots => "the submission's texture slots",
            What::Pipeline => "pipeline made",
            What::PipelineWait => "wait for a pipeline",
        }
    }
}

struct Note {
    what: What,
    took: Duration,
    thread: String,
}

/// The frame's notes, the longest [`KEPT`] of them, and what the others took.
struct Notes {
    kept: Vec<Note>,
    others: (u32, Duration),
}

static NOTES: Mutex<Notes> = Mutex::new(Notes { kept: Vec::new(), others: (0, Duration::ZERO) });
/// Whether there are any: a frame without takes no lock.
static NOTED: AtomicBool = AtomicBool::new(false);

impl Notes {
    fn add(&mut self, note: Note) {
        let shorter = if self.kept.len() < KEPT {
            self.kept.push(note);
            return;
        } else {
            let least = self.kept.iter_mut().min_by_key(|n| n.took).expect("some are kept");
            if least.took < note.took { std::mem::replace(least, note) } else { note }
        };
        self.others.0 += 1;
        self.others.1 += shorter.took;
    }
}

/// Times what is done until it is dropped.
#[must_use]
pub(crate) struct Watch(Option<(What, Instant)>);

/// Times `what` from here on; nothing with the switch off.
#[inline]
pub(crate) fn watch(what: What) -> Watch {
    Watch(on(Win::FrameCause).then(|| (what, Instant::now())))
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some((what, began)) = self.0 {
            let took = began.elapsed();
            if took >= LONG {
                note(what, took);
            }
        }
    }
}

#[cold]
fn note(what: What, took: Duration) {
    let here = std::thread::current();
    let thread = here.name().map_or_else(|| format!("thread {}", crate::stall::thread_id()), str::to_owned);
    NOTES.lock().unwrap_or_else(|e| e.into_inner()).add(Note { what, took, thread });
    NOTED.store(true, Ordering::Release);
}

/// What `crate::hitch` knows of the frame that ended.
pub(crate) struct Frame {
    pub(crate) took: Duration,
    /// The longest stay in a stage of the layer's.
    pub(crate) stay: Option<(&'static str, Duration)>,
    /// The longest `ExecuteCommandLists`, and its lists.
    pub(crate) execute: Option<(Duration, u64)>,
}

/// Which lines are said ([`LINES`] in [`OVER`]).
struct Lines {
    said: VecDeque<Instant>,
    unsaid: u32,
}

impl Lines {
    /// Whether one may be said at `now`, with how many were not before it.
    fn may(&mut self, now: Instant) -> Option<u32> {
        while self.said.front().is_some_and(|&t| now.saturating_duration_since(t) >= OVER) {
            self.said.pop_front();
        }
        if self.said.len() >= LINES {
            self.unsaid += 1;
            return None;
        }
        self.said.push_back(now);
        Some(std::mem::take(&mut self.unsaid))
    }
}

/// A title frame ended at `now`. Called for each one with the switch on.
pub(crate) fn frame(now: Instant, f: &Frame, long: bool) {
    static LINES_SAID: Mutex<Lines> = Mutex::new(Lines { said: VecDeque::new(), unsaid: 0 });
    let taken = NOTED.swap(false, Ordering::Acquire).then(|| {
        let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *notes, Notes { kept: Vec::new(), others: (0, Duration::ZERO) })
    });
    if !long {
        return;
    }
    let Some(unsaid) = LINES_SAID.lock().unwrap_or_else(|e| e.into_inner()).may(now) else { return };
    let taken = taken.unwrap_or(Notes { kept: Vec::new(), others: (0, Duration::ZERO) });
    tracing::info!("{}", line(f, taken, unsaid));
}

fn line(f: &Frame, mut notes: Notes, unsaid: u32) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let mut text = format!("long frame: {:.1} ms: ", ms(f.took));
    notes.kept.sort_by_key(|n| std::cmp::Reverse(n.took));
    let rest = notes.kept.split_off(notes.kept.len().min(SAID));
    if notes.kept.is_empty() {
        text.push_str("none of what is timed took 3 ms");
    }
    for (i, n) in notes.kept.iter().enumerate() {
        let _ = write!(text, "{}{} {:.1} ms on {}", if i == 0 { "" } else { ", " }, n.what.name(), ms(n.took), n.thread);
    }
    let more = notes.others.0 + rest.len() as u32;
    if more > 0 {
        let all = notes.others.1 + rest.iter().map(|n| n.took).sum::<Duration>();
        let _ = write!(text, ", and {more} more of 3 ms or over, {:.1} ms together", ms(all));
    }
    if let Some((stage, took)) = f.stay {
        let _ = write!(text, "; longest stay in a stage {:.1} ms ({stage})", ms(took));
    }
    if let Some((took, lists)) = f.execute {
        let _ = write!(text, "; longest ExecuteCommandLists {:.1} ms ({lists} lists)", ms(took));
    }
    if unsaid > 0 {
        let _ = write!(text, "; {unsaid} long frames before it were not said");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note_of(what: What, ms: u64, thread: &str) -> Note {
        Note { what, took: Duration::from_millis(ms), thread: thread.into() }
    }

    const NONE: Frame = Frame { took: Duration::from_micros(63_240), stay: None, execute: None };

    fn empty() -> Notes {
        Notes { kept: Vec::new(), others: (0, Duration::ZERO) }
    }

    #[test]
    fn the_line_names_the_longest_first_with_its_thread() {
        let mut notes = empty();
        notes.add(note_of(What::ListOpened, 4, "render"));
        notes.add(note_of(What::UploadBuffer, 21, "thread 77"));
        let f = Frame {
            stay: Some(("steps", Duration::from_millis(9))),
            execute: Some((Duration::from_micros(1500), 3)),
            ..NONE
        };
        assert_eq!(
            line(&f, notes, 2),
            "long frame: 63.2 ms: upload buffer made 21.0 ms on thread 77, command list reset 4.0 ms on render; longest \
             stay in a stage 9.0 ms (steps); longest ExecuteCommandLists 1.5 ms (3 lists); 2 long frames before it were not said"
        );
        assert_eq!(line(&NONE, empty(), 0), "long frame: 63.2 ms: none of what is timed took 3 ms");
    }

    #[test]
    fn the_longest_are_kept_and_the_others_counted() {
        let mut notes = empty();
        for ms in 0..40 {
            notes.add(note_of(What::Heap, 3 + (ms * 7) % 40, "t"));
        }
        assert_eq!(notes.kept.len(), KEPT);
        // (3 to 42 ms: the eight shortest are 3 to 10.)
        assert_eq!(notes.others, (8, Duration::from_millis((3..=10).sum())));
        let said = line(&NONE, notes, 0);
        assert!(said.contains("63.2 ms: buffer heap made 42.0 ms on t, buffer heap made 41.0 ms"), "{said}");
        let rest: u64 = (3..=36).sum();
        assert!(said.ends_with(&format!("and 34 more of 3 ms or over, {rest}.0 ms together")), "{said}");
    }

    #[test]
    fn a_load_does_not_fill_the_log() {
        let start = Instant::now();
        let mut lines = Lines { said: VecDeque::new(), unsaid: 0 };
        let said: Vec<_> = (0..100).filter_map(|i| lines.may(start + Duration::from_millis(100 * i))).collect();
        assert_eq!(said, [0; LINES]);
        assert_eq!(lines.may(start + OVER), Some(90));
        assert_eq!(lines.may(start + OVER * 3), Some(0));
    }

    #[test]
    fn nothing_is_timed_with_the_switch_off() {
        if !on(Win::FrameCause) {
            assert!(watch(What::Heap).0.is_none());
        }
    }
}
