//! What one recording task of the title's asks of its lists: the calls by
//! kind, the lists it opens, what comes from outside a list's own methods.
//! Counted for the lighting (phase id 1) while the processor lines are on
//! (`LARP_CPU_LINE`): the title's thread says when it is in that task
//! ([`counting`]) and every call it makes until then is counted once, whether
//! the list translates it at once or only writes it down
//! (`crate::list::thin`: a thread that translates counts nothing).
//!
//! Off the task this is one look at a word of the thread per call.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What is counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum N {
    /// Lists reset (each section mark of the title's opens one).
    Opened,
    IndirectDispatches,
    IndirectDraws,
    Dispatches,
    /// Mesh dispatches too.
    Draws,
    Tables,
    /// Root views and root constants.
    Roots,
    Pipelines,
    /// Targets, viewports, vertex and index buffers, heaps, the fixed state.
    State,
    /// Copies, resolves and clears.
    Copies,
    /// Queries, value writes and waits, syncs, upload blocks.
    Others,
    /// Barrier calls, and the barriers in them.
    BarrierCalls,
    Barriers,
    /// Work of the layer's put into a list by a hooked call of the title's
    /// (a structure build, an upscaler, a copy into a readback block): with
    /// calls written down, the title's thread waits there for all it wrote.
    Outside,
    /// Rewrites of a global block's table (once a block and frame).
    Rewrites,
    /// Objects of ours whose last release the task made itself.
    LetGo,
}

pub const KINDS: usize = N::LetGo as usize + 1;

const NAMES: [&str; KINDS] = [
    "lists opened",
    "indirect dispatches",
    "indirect draws",
    "dispatches",
    "draws",
    "tables",
    "root views and constants",
    "pipelines",
    "state",
    "copies and clears",
    "others",
    "barrier calls",
    "barriers in them",
    "calls from outside the stream",
    "global table rewrites",
    "objects let go",
];

/// What the title let go of while its calls were only written down. (Of all
/// lists so written, on any thread; none of it happens without them.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Late {
    /// An object a call names, before the call's list was translated: a
    /// reference of ours kept it.
    Named,
    /// Any object of ours while some list stood untranslated: one of these
    /// may have been named by a table a draw there reads, which then finds a
    /// null view. The most there can be of them, not a count of them.
    Any,
}

static LATE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn note(late: Late) {
    LATE[late as usize].fetch_add(1, Relaxed);
}

/// The text of [`Late`]'s counts since the last call; `None` if there are none.
pub fn late() -> Option<String> {
    let [named, any] = LATE.each_ref().map(|n| n.swap(0, Relaxed));
    late_said(named, any)
}

fn late_said(named: u64, any: u64) -> Option<String> {
    (named != 0 || any != 0).then(|| {
        format!(
            "objects the title let go of between a call that names them and its translation {named} (kept until then), and \
             of any object while a list stood untranslated {any}"
        )
    })
}

static COUNTS: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

thread_local! {
    /// This thread is in the task that is counted. (No destructor: an
    /// exception of the title's may pass through the task.)
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    /// This thread records the lists the title makes as it submits a batch
    /// ([`prologue`]).
    static PROLOGUE: Cell<bool> = const { Cell::new(false) };
}

/// The lists the title records on its render thread as it submits a batch
/// (its prologue lists: `gctx_end_phase_submit` and below), counted with
/// `LARP_PROLOGUE_COUNT=1` only: the calls in them by kind, how long each is
/// open, and how long after its close a submission takes it. What there is to
/// win by handing them to another thread, and how long that one would have.
pub mod prologue {
    use super::{Cell, KINDS, N, NAMES, PROLOGUE};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    static COUNTS: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

    #[derive(Default)]
    struct Times {
        /// Lists open, by address: since when.
        open: HashMap<usize, Instant>,
        /// Lists closed and not submitted yet: when.
        closed: HashMap<usize, Instant>,
        /// Since the last line: how long each was open, and from its close to
        /// its submission (us).
        long: Vec<f32>,
        gap: Vec<f32>,
        said: Option<(Instant, u64)>,
    }

    static TIMES: Mutex<Option<Times>> = Mutex::new(None);

    pub fn asked() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var("LARP_PROLOGUE_COUNT").is_ok_and(|v| v.trim() == "1"))
    }

    pub(super) fn add(what: N, n: u64) {
        COUNTS[what as usize].fetch_add(n, Relaxed);
    }

    /// While it lives, this thread's lists are the title's prologue lists.
    pub struct In(bool);

    pub fn enter() -> Option<In> {
        asked().then(|| In(PROLOGUE.replace(true)))
    }

    impl Drop for In {
        fn drop(&mut self) {
            PROLOGUE.set(self.0);
        }
    }

    fn with(f: impl FnOnce(&mut Times)) {
        f(TIMES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Times::default));
    }

    pub(crate) fn opened(list: usize) {
        if asked() {
            let mine = PROLOGUE.get();
            with(|t| {
                t.closed.remove(&list);
                if mine {
                    t.open.insert(list, Instant::now());
                } else {
                    t.open.remove(&list);
                }
            });
        }
    }

    pub(crate) fn closed(list: usize) {
        if asked() {
            with(|t| {
                if let Some(since) = t.open.remove(&list) {
                    let now = Instant::now();
                    t.long.push((now - since).as_secs_f32() * 1e6);
                    t.closed.insert(list, now);
                }
            });
        }
    }

    /// A submission takes `lists`.
    pub(crate) fn submitted(lists: impl Iterator<Item = usize>) {
        if !asked() {
            return;
        }
        with(|t| {
            let now = Instant::now();
            for l in lists {
                if let Some(at) = t.closed.remove(&l) {
                    t.gap.push((now - at).as_secs_f32() * 1e6);
                }
            }
            let frame = crate::frame::current();
            let (since, first) = *t.said.get_or_insert((now, frame));
            if now - since < Duration::from_secs(10) {
                return;
            }
            let frames = frame.saturating_sub(first).max(1) as f64;
            let counts = COUNTS.each_ref().map(|n| n.swap(0, Relaxed));
            let parts: Vec<String> = NAMES
                .iter()
                .zip(counts)
                .filter(|(_, n)| *n > 0)
                .map(|(name, n)| format!("{name} {:.2}", n as f64 / frames))
                .collect();
            tracing::info!(
                "prologue lists, a frame: {}; closed {:.1}, open for {} us; from close to submission {} us",
                parts.join(", "),
                t.long.len() as f64 / frames,
                spread(&mut t.long),
                spread(&mut t.gap),
            );
            t.long.clear();
            t.gap.clear();
            t.said = Some((now, frame));
        });
    }

    /// The lower quarter, the median, the upper quarter and the most.
    fn spread(v: &mut [f32]) -> String {
        if v.is_empty() {
            return "none".into();
        }
        v.sort_unstable_by(f32::total_cmp);
        let at = |q: usize| v[(v.len() - 1) * q / 4];
        format!("{:.0}/{:.0}/{:.0}/{:.0}", at(1), at(2), at(3), at(4))
    }

    #[test]
    fn a_spread_is_its_quarters() {
        assert_eq!(spread(&mut [5.0, 1.0, 4.0, 2.0, 3.0]), "2/3/4/5");
        assert_eq!(spread(&mut []), "none");
    }

    /// For [`super::add`].
    #[inline]
    pub(super) fn on() -> bool {
        PROLOGUE.with(Cell::get)
    }
}

/// This thread's list calls are counted from here on, or no longer.
#[inline]
pub fn counting(on: bool) {
    COUNTING.set(on);
}

/// Whether this thread's calls are counted now.
#[inline]
pub fn on() -> bool {
    COUNTING.get()
}

/// `n` more of `what`, if this thread's calls are counted.
#[inline]
pub(crate) fn add(what: N, n: u64) {
    crate::draw::count::event(what, n);
    if COUNTING.get() {
        COUNTS[what as usize].fetch_add(n, Relaxed);
    }
    if prologue::on() {
        prologue::add(what, n);
    }
}

/// While it lives this thread's calls are not counted: they are another's,
/// made here (a stream translated on the title's thread).
pub(crate) struct Quiet(bool);

pub(crate) fn quiet() -> Quiet {
    Quiet(COUNTING.replace(false))
}

impl Drop for Quiet {
    fn drop(&mut self) {
        COUNTING.set(self.0);
    }
}

/// The counts since the last call.
pub fn take() -> [u64; KINDS] {
    COUNTS.each_ref().map(|n| n.swap(0, Relaxed))
}

/// `counts` over `waves` waves, each kind by its name.
pub fn said(counts: &[u64; KINDS], waves: f64) -> String {
    let waves = waves.max(1.0);
    let parts: Vec<String> =
        NAMES.iter().zip(counts).map(|(name, &n)| format!("{name} {:.1}", n as f64 / waves)).collect();
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (On a thread of its own, with a kind no other test counts.)
    #[test]
    fn only_a_counting_threads_own_calls_are_counted() {
        std::thread::spawn(|| {
            let now = || COUNTS[N::Rewrites as usize].load(Relaxed);
            let from = now();
            add(N::Rewrites, 5);
            assert_eq!(now(), from);
            counting(true);
            add(N::Rewrites, 2);
            {
                let _quiet = quiet();
                assert!(!on());
                add(N::Rewrites, 7);
            }
            assert!(on());
            add(N::Rewrites, 1);
            assert_eq!(now(), from + 3);
            counting(false);
            add(N::Rewrites, 9);
            assert_eq!(now(), from + 3);
        })
        .join()
        .unwrap();
        assert_eq!(late_said(0, 0), None);
        assert!(late_said(2, 30).unwrap().contains("its translation 2 (kept until then)"));
        let mut counts = [0; KINDS];
        counts[N::Opened as usize] = 38;
        counts[N::LetGo as usize] = 1;
        let said = said(&counts, 2.0);
        assert!(said.starts_with("lists opened 19.0, indirect dispatches 0.0, ") && said.ends_with("objects let go 0.5"), "{said}");
    }
}
