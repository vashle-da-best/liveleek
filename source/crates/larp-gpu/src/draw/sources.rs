//! Where a mesh's opacity comes from, as a draw of the lighting's finds it
//! while two of its lists are translated at a time
//! (`LARP_SUBRENDER_HELPERS=2`, `crate::list`).
//!
//! A draw with an alpha test looks, once in some frames, which texture and
//! which texture coordinates its mesh has, and tells `crate::rt_omm_bake`: for
//! each vertex address the last source told is kept, and the opacity map of a
//! ray tracing structure over those vertices is made from it. So it matters
//! who came last. With one thread that is the list the title opened last. With
//! two, a list ahead of another writes down what it found ([`Taken`]), and it
//! is told when every list before has ended ([`Taken::give`]), with all that
//! goes by it: what was seen lately, and how often a pipeline looked in vain.
//!
//! The title's other recording threads tell theirs at the draw, as ever, each
//! with a memory of its own of what it saw: between them and the lighting
//! nothing is said of who comes last, with one helper or two.

use super::*;
use crate::rt_omm_bake::AlphaSource;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

/// What was seen lately, by its signature: (signature, frame).
pub(crate) type Seen = [(u64, u32)];
pub(crate) const SEEN: usize = 1 << 14;

pub(crate) fn place(sig: u64) -> usize {
    sig as usize & (SEEN - 1)
}

/// Whether entry `e` says that `sig` was seen a short while before `frame`.
pub(crate) fn is_seen(e: (u64, u32), sig: u64, frame: u32) -> bool {
    e.0 == sig && frame.wrapping_sub(e.1) < rescan_frames()
}

fn setting(name: &str, otherwise: u32) -> u32 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(otherwise)
}

fn retry_frames() -> u32 {
    static V: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *V.get_or_init(|| setting("LARP_RT_OMM_RETRY_FRAMES", 600))
}

fn rescan_frames() -> u32 {
    static V: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *V.get_or_init(|| setting("LARP_RT_OMM_RESCAN", 120))
}

fn giveup_tries() -> u32 {
    static V: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *V.get_or_init(|| setting("LARP_RT_OMM_GIVEUP_TRIES", 64))
}

/// How often a pipeline's draws looked and found nothing, found something, and
/// the frame it gave up in plus one (0: it has not).
pub(crate) trait Counts: Send + Sync {
    fn counts(&self) -> [&AtomicU32; 3];
}

impl Counts for HostPipeline {
    fn counts(&self) -> [&AtomicU32; 3] {
        [&self.omm_tries, &self.omm_regs, &self.omm_giveup_frame]
    }
}

/// Whether a pipeline that looked in vain too often still looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Looks {
    Yes,
    /// It gives up at this draw.
    GivesUp,
    /// It gave up a short while ago.
    Rests,
    /// It gave up long enough ago, and begins again.
    Again,
}

/// Which of them it is; nothing is changed.
pub(super) fn looks(of: &(impl Counts + ?Sized), frame: u32) -> Looks {
    let [tries, regs, since] = of.counts();
    if regs.load(Ordering::Relaxed) != 0 || tries.load(Ordering::Relaxed) <= giveup_tries() {
        return Looks::Yes;
    }
    match since.load(Ordering::Relaxed) {
        0 => Looks::GivesUp,
        // (`frame + 1` is kept, never 0: frame 0 does not wrap.)
        at if frame.wrapping_sub(at.wrapping_sub(1)) < retry_frames() => Looks::Rests,
        _ => Looks::Again,
    }
}

/// [`looks`], and what follows from it: whether the draw is to look.
pub(super) fn may_look(of: &(impl Counts + ?Sized), frame: u32) -> bool {
    let [tries, _, since] = of.counts();
    match looks(of, frame) {
        Looks::Yes => true,
        Looks::Rests => false,
        Looks::GivesUp => {
            since.store(frame.wrapping_add(1).max(1), Ordering::Relaxed);
            false
        }
        Looks::Again => {
            tries.store(0, Ordering::Relaxed);
            since.store(0, Ordering::Relaxed);
            true
        }
    }
}

/// A step of telling what was found.
pub(super) enum Step {
    /// If this source is there for this address, what follows up to the next
    /// of these is left out.
    Unless(u64, u64),
    /// The source of the vertices at an address: that, the bytes, the stride.
    Tell(u64, u64, u32, AlphaSource),
}

/// Who tells `crate::rt_omm_bake` what a draw finds: the draw there and then,
/// or [`Taken`] later.
pub(super) struct Teller<'a> {
    pub(super) regs: &'a AtomicU32,
    pub(super) later: Option<Vec<Step>>,
}

impl Teller<'_> {
    /// Whether the source `generation` is there for `address` (counted as
    /// found): nothing need be told then. Later: no, and it is asked then.
    pub(super) fn there(&mut self, address: u64, generation: u64) -> bool {
        if let Some(steps) = &mut self.later {
            steps.push(Step::Unless(address, generation));
            return false;
        }
        let there = crate::rt_omm_bake::has_vertex_source(address, generation);
        if there {
            self.regs.fetch_add(1, Ordering::Relaxed);
        }
        there
    }

    pub(super) fn tell(&mut self, address: u64, bytes: u64, stride: u32, source: AlphaSource) {
        if let Some(steps) = &mut self.later {
            steps.push(Step::Tell(address, bytes, stride, source));
        } else if crate::rt_omm_bake::register_vertex_span(address, bytes, stride, source) {
            self.regs.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// What a draw found, told in the lists' order.
pub(crate) struct Taken {
    pub(super) counts: Arc<dyn Counts>,
    pub(super) sig: u64,
    pub(super) frame: u32,
    pub(super) found: Found,
}

pub(super) enum Found {
    /// It did not look: its pipeline gives up.
    GaveUp,
    /// It could not look: nothing was bound to look at.
    Nothing,
    /// What it found; whether a texture was not there yet.
    Steps(Vec<Step>, bool),
}

impl Taken {
    /// The addresses it tells a source for, each with the source's generation.
    pub(crate) fn sources(&self) -> impl Iterator<Item = (u64, u64)> {
        let steps: &[Step] = if let Found::Steps(steps, _) = &self.found { steps } else { &[] };
        steps.iter().filter_map(|s| if let Step::Tell(at, _, _, source) = s { Some((*at, source.generation)) } else { None })
    }

    pub(crate) fn sig(&self) -> u64 {
        self.sig
    }

    /// Does what the draw would have done, had it been made now: `seen` is what
    /// the lists before have seen. Whether it told anything new or not, by the
    /// addresses: false if a list before had made the same draw.
    pub(crate) fn give(self, seen: &mut Seen) -> bool {
        let Taken { counts, sig, frame, found } = self;
        if !may_look(&*counts, frame) || matches!(found, Found::GaveUp) {
            return false;
        }
        let entry = &mut seen[place(sig)];
        if is_seen(*entry, sig, frame) {
            return false;
        }
        *entry = (sig, frame);
        let Found::Steps(steps, unresident) = found else { return false };
        let [tries, regs, _] = counts.counts();
        let before = regs.load(Ordering::Relaxed);
        let mut tells = Teller { regs, later: None };
        let mut out = false;
        for step in steps {
            match step {
                Step::Unless(address, generation) => out = tells.there(address, generation),
                Step::Tell(address, bytes, stride, source) if !out => tells.tell(address, bytes, stride, source),
                Step::Tell(..) => {}
            }
        }
        if regs.load(Ordering::Relaxed) == before {
            if unresident {
                // (Looked at again at once: [`OmmTryGuard`].)
                *entry = (0, 0);
            } else {
                tries.fetch_add(1, Ordering::Relaxed);
            }
        }
        true
    }

    /// Whether the same draw is to look again within its own list.
    pub(crate) fn looks_again(&self) -> bool {
        matches!(&self.found, Found::Steps(steps, true) if steps.is_empty())
    }

    /// A draw that found these addresses' sources, for tests.
    #[cfg(test)]
    pub(crate) fn of(counts: Arc<dyn Counts>, sig: u64, frame: u32, found: Vec<(u64, AlphaSource)>, unresident: bool) -> Self {
        let mut steps = Vec::new();
        for (address, source) in found {
            steps.push(Step::Unless(address, source.generation));
            steps.push(Step::Tell(address, 1600, 16, source));
        }
        Taken { counts, sig, frame, found: Found::Steps(steps, unresident) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counted([AtomicU32; 3]);
    impl Counts for Counted {
        fn counts(&self) -> [&AtomicU32; 3] {
            self.0.each_ref()
        }
    }
    fn counted() -> Arc<Counted> {
        Arc::new(Counted([const { AtomicU32::new(0) }; 3]))
    }
    fn read(c: &Counted) -> [u32; 3] {
        c.0.each_ref().map(|n| n.load(Ordering::Relaxed))
    }

    /// A pipeline that looked in vain too often gives up, rests, and begins again.
    #[test]
    fn a_pipeline_gives_up_rests_and_begins_again() {
        let c = counted();
        for frame in 0..=giveup_tries() {
            assert_eq!(looks(&*c, frame), Looks::Yes);
            c.0[0].fetch_add(1, Ordering::Relaxed);
        }
        assert_eq!(looks(&*c, 100), Looks::GivesUp);
        assert_eq!(read(&c), [giveup_tries() + 1, 0, 0], "asking changes nothing");
        assert!(!may_look(&*c, 100));
        assert_eq!(read(&c)[2], 101);
        assert_eq!(looks(&*c, 100 + retry_frames() - 1), Looks::Rests);
        assert_eq!(looks(&*c, 100 + retry_frames()), Looks::Again);
        assert!(may_look(&*c, 100 + retry_frames()));
        assert_eq!(read(&c), [0; 3]);
    }

    /// Told later, a draw leaves what it leaves when made there and then: what
    /// was seen, the counts and the sources.
    #[test]
    fn a_draw_told_later_leaves_what_one_made_at_once_does() {
        let (c, mut seen) = (counted(), vec![(0, 0); SEEN]);
        let entry = |seen: &Seen| seen[place(0x501)];
        // Nothing found: a try in vain, and not looked at again for a while.
        assert!(Taken::of(c.clone(), 0x501, 1000, Vec::new(), false).give(&mut seen));
        assert_eq!((read(&c), entry(&seen)), ([1, 0, 0], (0x501, 1000)));
        assert!(!Taken::of(c.clone(), 0x501, 1000 + rescan_frames() - 1, Vec::new(), false).give(&mut seen));
        assert_eq!(read(&c), [1, 0, 0]);
        // A texture not there yet: no try, and looked at again at once.
        let unready = Taken::of(c.clone(), 0x501, 1000 + rescan_frames(), Vec::new(), true);
        assert!(unready.looks_again());
        assert!(unready.give(&mut seen));
        assert_eq!((read(&c), entry(&seen)), ([1, 0, 0], (0, 0)));
        let Some(source) = crate::rt_omm_bake::source_for_test(71) else { return };
        let at = 0x6E_1000_0000;
        assert!(Taken::of(c.clone(), 0x501, 2000, vec![(at, source.clone())], false).give(&mut seen));
        assert_eq!(crate::rt_omm_bake::source_for_vertex(at).unwrap().generation, 71);
        assert_eq!(read(&c), [1, 1, 0]);
        // The same again after a while: found there, counted, not told anew.
        assert!(Taken::of(c.clone(), 0x501, 3000, vec![(at, source)], false).give(&mut seen));
        assert_eq!(read(&c), [1, 2, 0]);
    }
}
