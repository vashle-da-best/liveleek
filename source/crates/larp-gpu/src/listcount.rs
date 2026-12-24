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
