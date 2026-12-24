//! The layout the G-buffer's targets are in where the pass for Ray
//! Reconstruction's guides reads them ([`crate::rrguide`]).
//!
//! A title texture's layout is known for the lists submitted so far and for
//! the list being recorded (`crate::host::HostList::layout_of_now`). The
//! title records lists on several threads, up to a frame ahead of their
//! submission: a list recorded and not yet submitted may leave a target in
//! another layout before the upscaler's list runs. A barrier from the wrong
//! layout is worse than none, so while the guides are made
//! ([`crate::rrguide::capturing`]) what every list states of the targets is
//! kept here until the list is submitted or dropped ([`note_stated`]).
//! [`standing`] then says what is known: the layout, where it cannot be
//! another; else that it is not known.
//!
//! What stays unseen: the title puts the barrier before a list's first use
//! of a texture into a list of its own, recorded at the submission and
//! submitted ahead (`crate::barriers`, above `used`). So a barrier is made
//! only from a layout the upscaler's own list states; from any other it
//! could start wrong and leave the texture in a layout the title does not
//! expect. A layout only the submitted lists tell may at most be read, which
//! needs no barrier. And each answer is compared, when the upscaler's list is
//! submitted, with the layout its targets really have then ([`submitting`]).
//! The outcome is counted ([`counted`]) and the first of a kind is said,
//! with what the target was in when the answer was "not known".
//!
//! In two flights of 22 Dec 2026 the title's own barrier always came ahead:
//! none of 18,460 answers was known at the recording, and every one was
//! readable at the submission. So what the submissions show is learned
//! ([`Learned`]): a target found readable [`SURE`] times running is read
//! where its layout is not known, still without a barrier and still
//! compared; the first time it is not, that is over until the end of the run.

use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use crate::barriers::{ACCESS_SHADER_RESOURCE, LAYOUT_UNDEFINED, holds};
use crate::resource::HostTexture;

/// Textures watched at once: the three targets, and those of other sets the
/// title takes in turn.
const MOST: usize = 12;
/// Statements kept at once; past it nothing older is trusted.
const MOST_STATED: usize = 4096;
/// Answers kept until their lists are submitted.
const MOST_CHECKS: usize = 24;
/// Frames after which every list recorded before a texture was watched is
/// taken to have been submitted.
const SETTLES: u64 = 3;

struct Watched {
    /// (Weak: it keeps the address from becoming another texture's.)
    copy: Weak<HostTexture>,
    since: u64,
}

/// List `list`, not yet submitted, leaves `copy` in `layout`.
struct Stated {
    copy: usize,
    list: u64,
    layout: u32,
}

/// What [`standing`] took a texture to be in at the start of `list`.
struct Check {
    list: u64,
    target: usize,
    copy: Weak<HostTexture>,
    /// `None`: it was not known.
    assumed: Option<u32>,
}

struct Watch {
    textures: Vec<Watched>,
    stated: Vec<Stated>,
    checks: Vec<Check>,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch { textures: Vec::new(), stated: Vec::new(), checks: Vec::new() });
/// The addresses in [`Watch::textures`], to look at without the lock.
static AT: [AtomicUsize; MOST] = [const { AtomicUsize::new(0) }; MOST];

fn watch() -> MutexGuard<'static, Watch> {
    WATCH.lock().unwrap_or_else(|e| e.into_inner())
}

/// What is known of a texture where a list reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    /// In a layout that holds a shader's read.
    Readable,
    /// In this layout by the reading list itself, which does not hold one:
    /// barriers there and back.
    Bracket(u32),
    /// Its contents are given up.
    Undefined,
    /// Not known: the layout after the lists submitted, and those that lists
    /// recorded but not submitted leave it in.
    Unknown(Option<u32>, Vec<u32>),
}

/// [`standing`]'s rule. `here`: the layout by the lists submitted and this
/// one; `own`: this list itself states it; `settled`: every other list that
/// may state it is in `others`, the layouts they leave it in.
fn judged(here: Option<u32>, own: bool, settled: bool, others: &[u32]) -> Standing {
    let Some(layout) = here else { return Standing::Unknown(None, others.to_vec()) };
    let readable = |layout| holds(layout, ACCESS_SHADER_RESOURCE);
    if !own && (!settled || others.iter().any(|&other| other != layout)) {
        // (Readable whichever of the lists run before this one.)
        if settled && readable(layout) && others.iter().all(|&other| readable(other)) {
            return Standing::Readable;
        }
        return Standing::Unknown(here, others.to_vec());
    }
    if layout == LAYOUT_UNDEFINED {
        Standing::Undefined
    } else if readable(layout) {
        Standing::Readable
    } else if own {
        Standing::Bracket(layout)
    } else {
        // (The title's own barrier for it may still come ahead of this list.)
        Standing::Unknown(here, others.to_vec())
    }
}

/// What is known of G-buffer target `target`, `copy`, where `list` stands
/// in frame `frame`. Watches it from now on.
pub(crate) fn standing(list: &crate::host::HostList, target: usize, copy: &Arc<HostTexture>, frame: u64) -> Standing {
    if copy.rest().is_some() {
        // The layer's own: `HostList::uses` moved it to the state asked for.
        return Standing::Readable;
    }
    let (settled, others) = {
        let mut watch = watch();
        (watch.settled(copy, frame), watch.others(Arc::as_ptr(copy) as usize, list.id()))
    };
    // (Lists only written down may state it and are not read yet.)
    let settled = settled && !crate::list::deferred();
    // (After the others are read: a list submitted in between counts on both
    // sides and is not missed.)
    let own = list.states(copy);
    let here = list.layout_of_now(copy, 0);
    let judged = judged(here, own, settled, &others);
    // (Given up by the submitted lists' word alone: the title's barrier ahead
    // of this list, unseen here, may have taken it up again.)
    let unsure = !own && matches!(judged, Standing::Unknown(..) | Standing::Undefined);
    let standing = if unsure && LEARNED.get(target).is_some_and(Learned::sure) { Standing::Readable } else { judged };
    if !own {
        let assumed = if unsure { None } else { here };
        let mut watch = watch();
        if watch.checks.len() >= MOST_CHECKS {
            watch.checks.remove(0);
        }
        watch.checks.push(Check { list: list.id(), target, copy: Arc::downgrade(copy), assumed });
    }
    standing
}

impl Watch {
    /// Whether `copy` has been watched long enough by `frame`; watches it if
    /// it is not.
    fn settled(&mut self, copy: &Arc<HostTexture>, frame: u64) -> bool {
        let at = Arc::as_ptr(copy);
        if let Some(watched) = self.textures.iter().find(|w| w.copy.as_ptr() == at) {
            return frame.saturating_sub(watched.since) >= SETTLES;
        }
        self.textures.retain(|w| w.copy.strong_count() != 0);
        if self.textures.len() == MOST {
            self.textures.remove(0);
        }
        self.textures.push(Watched { copy: Arc::downgrade(copy), since: frame });
        for (i, slot) in AT.iter().enumerate() {
            slot.store(self.textures.get(i).map_or(0, |w| w.copy.as_ptr() as usize), Relaxed);
        }
        let Watch { textures, stated, .. } = self;
        stated.retain(|s| textures.iter().any(|w| w.copy.as_ptr() as usize == s.copy));
        false
    }

    /// The layouts the lists not yet submitted, but for `list`, leave the
    /// texture at `copy` in.
    fn others(&self, copy: usize, list: u64) -> Vec<u32> {
        let mut found: Vec<u32> =
            self.stated.iter().filter(|s| s.copy == copy && s.list != list).map(|s| s.layout).collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    fn state(&mut self, copy: usize, list: u64, layout: u32, frame: u64) {
        if let Some(stated) = self.stated.iter_mut().find(|s| s.copy == copy && s.list == list) {
            stated.layout = layout;
            return;
        }
        if self.stated.len() >= MOST_STATED {
            self.stated.clear();
            self.textures.iter_mut().for_each(|w| w.since = frame);
        }
        self.stated.push(Stated { copy, list, layout });
    }
}

/// A barrier of the title's in list `list` leaves `copy` in `layout`
/// (`crate::host::HostList::stated`).
pub(crate) fn note_stated(list: u64, copy: &Arc<HostTexture>, layout: u32) {
    let at = Arc::as_ptr(copy) as usize;
    if AT.iter().all(|watched| watched.load(Relaxed) != at) {
        return;
    }
    watch().state(at, list, layout, crate::frame::current());
}

/// List `list` is about to be submitted, and its textures are as the lists
/// before it leave them: the answers given for it are compared with that.
pub(crate) fn submitting(list: u64) {
    let checks: Vec<Check> = {
        let mut watch = watch();
        if watch.checks.iter().all(|c| c.list != list) {
            return;
        }
        let (now, later) = std::mem::take(&mut watch.checks).into_iter().partition(|c| c.list == list);
        watch.checks = later;
        now
    };
    for check in checks {
        if let Some(was) = check.copy.upgrade().and_then(|copy| copy.layout_of(0)) {
            compared(check.target, check.assumed, was);
        }
    }
}

/// List `list` was submitted, or dropped without being: what it states of
/// the targets is no longer to come.
pub(crate) fn gone(list: u64) {
    let mut watch = watch();
    watch.stated.retain(|s| s.list != list);
    watch.checks.retain(|c| c.list != list);
}

/// Times running a target is found readable at the submission before it is
/// read on that ground.
const SURE: u32 = 64;

/// What the submissions showed of one G-buffer target.
struct Learned(AtomicU32);

static LEARNED: [Learned; 3] = [const { Learned(AtomicU32::new(0)) }; 3];

impl Learned {
    /// It was found in a layout no shader reads: not learned again.
    const NEVER: u32 = u32::MAX;

    fn sure(&self) -> bool {
        (SURE..Learned::NEVER).contains(&self.0.load(Relaxed))
    }

    fn found(&self, readable: bool) {
        let _ = self.0.fetch_update(Relaxed, Relaxed, |times| match times {
            Learned::NEVER => None,
            _ if !readable => Some(Learned::NEVER),
            SURE => None,
            _ => Some(times + 1),
        });
    }
}

/// Answers compared since the last [`counted`], by [`Outcome`].
static COMPARED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// The layout was the one assumed, or readable as assumed.
    Right,
    Wrong,
    /// It was not known, and a shader could have read it.
    UnknownReadable,
    UnknownNot,
}

fn outcome(assumed: Option<u32>, was: u32) -> Outcome {
    let readable = holds(was, ACCESS_SHADER_RESOURCE);
    match assumed {
        Some(assumed) if assumed == was || holds(assumed, ACCESS_SHADER_RESOURCE) && readable => Outcome::Right,
        Some(_) => Outcome::Wrong,
        None if readable => Outcome::UnknownReadable,
        None => Outcome::UnknownNot,
    }
}

fn compared(target: usize, assumed: Option<u32>, was: u32) {
    static SAID: AtomicU8 = AtomicU8::new(0);
    let outcome = outcome(assumed, was);
    if let Some(learned) = LEARNED.get(target) {
        learned.found(holds(was, ACCESS_SHADER_RESOURCE));
    }
    COMPARED[outcome as usize].fetch_add(1, Relaxed);
    let bit = 1u8 << outcome as u8;
    if outcome == Outcome::Right || SAID.fetch_or(bit, Relaxed) & bit != 0 {
        return;
    }
    if outcome == Outcome::Wrong {
        tracing::warn!(
            assumed,
            was,
            "DLSS Ray Reconstruction: the G-buffer's target {target} was in another layout when the upscaler's list was \
             submitted than its recording went by: that frame's guides may be wrong (host layouts; said once, \
             LARP_CARD_TIMES counts them)"
        );
    } else {
        tracing::info!(
            was,
            readable = outcome == Outcome::UnknownReadable,
            "DLSS Ray Reconstruction: the G-buffer's target {target}, whose layout was not known when the upscaler was \
             recorded, was in this one when its list was submitted (host layout; said once for each answer, \
             LARP_CARD_TIMES counts them)"
        );
    }
}

/// How the answers since the last call compared, in words; `None` for none.
pub(crate) fn counted() -> Option<String> {
    let counts = [0, 1, 2, 3].map(|i: usize| COMPARED[i].swap(0, Relaxed));
    (counts != [0; 4]).then(|| compared_said(counts))
}

fn compared_said([right, wrong, readable, not]: [u64; 4]) -> String {
    format!(
        "their targets' layouts compared at submission: {right} as assumed, {wrong} not; of those not known when \
         recorded {readable} were readable and {not} were not"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: u32 = 2;
    const UNORDERED: u32 = 3;
    const SHADER: u32 = 6;

    #[test]
    fn a_layout_is_known_only_where_it_cannot_be_another() {
        // Nothing outstanding: the lists submitted say it.
        assert_eq!(judged(Some(SHADER), false, true, &[]), Standing::Readable);
        assert_eq!(judged(Some(LAYOUT_UNDEFINED), false, true, &[]), Standing::Undefined);
        // This list's own barrier says it, whatever the others leave.
        assert_eq!(judged(Some(TARGET), true, false, &[SHADER, UNORDERED]), Standing::Bracket(TARGET));
        assert_eq!(judged(Some(UNORDERED), true, true, &[]), Standing::Bracket(UNORDERED));
        // Lists not submitted that all leave it readable.
        assert_eq!(judged(Some(SHADER), false, true, &[1, 19]), Standing::Readable);
        // One that does not: no barrier is guessed.
        let unknown = |here, others: &[u32]| Standing::Unknown(here, others.to_vec());
        for (here, others) in [(TARGET, &[SHADER][..]), (SHADER, &[SHADER, TARGET]), (SHADER, &[LAYOUT_UNDEFINED])] {
            assert_eq!(judged(Some(here), false, true, others), unknown(Some(here), others));
        }
        // Only the submitted lists say no shader reads it: the title's own
        // barrier may still go ahead of this list, so none is made here.
        for (layout, others) in [(TARGET, &[][..]), (UNORDERED, &[]), (TARGET, &[TARGET])] {
            assert_eq!(judged(Some(layout), false, true, others), unknown(Some(layout), others));
        }
        // Not watched for long enough, or no such texture.
        assert_eq!(judged(Some(SHADER), false, false, &[]), unknown(Some(SHADER), &[]));
        assert_eq!(judged(None, true, true, &[]), unknown(None, &[]));
    }

    #[test]
    fn a_lists_last_word_counts_until_it_is_gone() {
        let mut watch = Watch { textures: Vec::new(), stated: Vec::new(), checks: Vec::new() };
        watch.state(0x10, 1, TARGET, 5);
        watch.state(0x10, 1, SHADER, 5);
        watch.state(0x10, 2, TARGET, 5);
        watch.state(0x20, 2, UNORDERED, 5);
        assert_eq!(watch.others(0x10, 9), [TARGET, SHADER]);
        assert_eq!(watch.others(0x10, 2), [SHADER]);
        watch.stated.retain(|s| s.list != 1);
        assert_eq!(watch.others(0x10, 9), [TARGET]);
        for list in 10..10 + MOST_STATED as u64 {
            watch.state(0x20, list, SHADER, 6);
        }
        assert!(watch.stated.len() <= MOST_STATED, "bounded");
    }

    #[test]
    fn a_target_is_trusted_after_enough_right_answers_and_never_after_a_wrong_one() {
        let learned = Learned(AtomicU32::new(0));
        for _ in 0..SURE {
            assert!(!learned.sure());
            learned.found(true);
        }
        assert!(learned.sure());
        (0..1000).for_each(|_| learned.found(true));
        assert!(learned.sure(), "it does not count itself into another state");
        learned.found(false);
        assert!(!learned.sure());
        (0..1000).for_each(|_| learned.found(true));
        assert!(!learned.sure(), "once wrong, not trusted again");
        let early = Learned(AtomicU32::new(0));
        early.found(false);
        (0..1000).for_each(|_| early.found(true));
        assert!(!early.sure());
    }

    #[test]
    fn an_answer_is_compared_with_the_layout_at_submission() {
        assert_eq!(outcome(Some(TARGET), TARGET), Outcome::Right);
        assert_eq!(outcome(Some(SHADER), 1), Outcome::Right);
        assert_eq!(outcome(Some(SHADER), TARGET), Outcome::Wrong);
        assert_eq!(outcome(Some(TARGET), SHADER), Outcome::Wrong);
        assert_eq!(outcome(None, SHADER), Outcome::UnknownReadable);
        assert_eq!(outcome(None, UNORDERED), Outcome::UnknownNot);
        let said = compared_said([5, 1, 7, 2]);
        assert!(said.contains("5 as assumed, 1 not") && said.contains("7 were readable and 2 were not"), "{said}");
    }
}
