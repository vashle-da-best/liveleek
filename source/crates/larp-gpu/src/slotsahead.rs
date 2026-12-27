//! `LARP_SLOTS_AHEAD` (`crate::smallwins`): the slots of textures the title
//! writes are made on a thread of the layer's while it writes more of them,
//! not all of them one after the other by the submitting thread.
//!
//! A texture whose levels change gets a new view, whose record the title
//! writes in a slot (`crate::descriptor` `event_record`); the slot waits for
//! the next submission's drain (`crate::texevents::slot_written`). With
//! [`WORTH_A_WAKE`] or more waiting, the thread makes those whose texture's
//! copies already run before every list that could read them, by the same
//! judgement under the same locks (`crate::texevents::hold`). Every other is
//! left as it is, and none is taken out of the queue: the submission still
//! looks at each, finds those made with nothing to do, and makes the rest.
//!
//! The idea and the way of leaving slots to the submission are Coroq's
//! (`COROQ_WRITTEN_SLOTS_AHEAD`, GPL-3.0); written anew for this registry. It
//! never begins a hold here, which theirs does.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::Thread;
use std::time::Instant;

use crate::smallwins::{Count, Win, count, on};
use crate::texevents::{written_left, written_part};

/// So many slots waiting are worth a wake of the thread.
const WORTH_A_WAKE: usize = 8;
/// So many are looked at under one hold of the heaps' lock.
const A_PART: usize = 32;

/// Whether the thread runs, or was told to.
static AWAKE: AtomicBool = AtomicBool::new(false);

/// `left` slots wait that the thread has not looked at. Called with no lock
/// held, by the thread that wrote the last one.
pub(crate) fn written(left: usize) {
    if left < WORTH_A_WAKE || !on(Win::SlotsAhead) || AWAKE.load(SeqCst) || AWAKE.swap(true, SeqCst) {
        return;
    }
    if let Some(thread) = thread() {
        thread.unpark();
    }
}

fn thread() -> Option<&'static Thread> {
    static THREAD: OnceLock<Option<Thread>> = OnceLock::new();
    THREAD
        .get_or_init(|| match std::thread::Builder::new().name("larp-slots-ahead".into()).spawn(run) {
            Ok(started) => Some(started.thread().clone()),
            Err(e) => {
                // (AWAKE stays set: nothing asks again.)
                tracing::warn!("texture slots ahead: no thread for them ({e}): the submissions make them, as without it");
                None
            }
        })
        .as_ref()
}

fn run() {
    loop {
        while part() {}
        AWAKE.store(false, SeqCst);
        // (One written before the store above found it awake and told no one.)
        if written_left() < WORTH_A_WAKE {
            std::thread::park();
        }
    }
}

/// Looks at the next slots waiting; whether there were any.
fn part() -> bool {
    let submission = crate::host::started();
    let slots = written_part(A_PART);
    if slots.is_empty() {
        return false;
    }
    let began = Instant::now();
    // A submission that began meanwhile is at these itself.
    crate::descriptor::mirror_ahead(&slots, || crate::host::started() != submission);
    count(Count::AheadNs, began.elapsed().as_nanos() as u64);
    true
}
