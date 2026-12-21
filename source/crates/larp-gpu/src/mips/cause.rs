//! Why named mip textures are asked for (1.3.49), counted in every build.
//!
//! In the 1.3.48 drive the title changed 30-78 thousand named mip textures a
//! minute, 14-32 thousand of them with the scene nearly steady, and most were
//! textures it had just let go. The account line's counts say how many were
//! found or made again, not what asked: a texture's levels going up and down,
//! or textures let go whole and asked for again, and how soon after. These do.
//!
//! 1.3.49 told them apart by the call (a handle handed out, a handle's levels
//! set). That is not the difference: a texture whose levels the title loads
//! whole (`super::Kind::Whole`) gets a new handle at every change of level, so
//! 85% of the asks read as handed out and said nothing. 1.3.50 goes by the
//! texture's content ([`Seen`]): what level it last had, and whether a handle
//! of it is still out.
//!
//! The counts only ever grow; a reader keeps the last it saw ([`Counts`]).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What asked for the texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(super) enum Way {
    /// A texture not had before in this run.
    New = 0,
    /// One had before, with no handle out: let go whole, and back.
    Back,
    /// To a finer level, a handle of it out.
    Up,
    /// To a coarser level, a handle of it out.
    Down,
    /// At the level it last had, a handle of it out.
    Same,
}
const WAYS: usize = 5;

/// What is known of one content (a mip file's path hash and index).
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Seen {
    first: u32,
    out: u32,
    had: bool,
}

impl Seen {
    /// Asked for from level `first` on, by a new handle or one that is out.
    pub(super) fn asked(&mut self, first: u32, new_handle: bool) -> Way {
        let way = match () {
            () if !self.had => Way::New,
            () if self.out == 0 => Way::Back,
            () if first < self.first => Way::Up,
            () if first > self.first => Way::Down,
            () => Way::Same,
        };
        (self.first, self.had) = (first, true);
        self.out += u32::from(new_handle);
        way
    }

    /// A handle of it is released.
    pub(super) fn released(&mut self) {
        self.out = self.out.saturating_sub(1);
    }
}

/// How it was answered: by a texture shown elsewhere; by one kept, let go
/// under [`SOON_MS`] or [`LATER_MS`] ago, or longer; made again after the trim
/// dropped it, let go under [`LATER_MS`] ago, or longer; or never had before
/// (or not remembered).
const SHOWN: usize = 0;
const KEPT_SOON: usize = 1;
const KEPT_LATER: usize = 2;
const KEPT_OLD: usize = 3;
const AGAIN_LATER: usize = 4;
const AGAIN_OLD: usize = 5;
const FRESH: usize = 6;
const ANSWERS: usize = 7;

const SOON_MS: u64 = 2_000;
const LATER_MS: u64 = 20_000;

static ASKED: [[AtomicU64; ANSWERS]; WAYS] = [const { [const { AtomicU64::new(0) }; ANSWERS] }; WAYS];

pub(super) fn shown(way: Way) {
    ASKED[way as usize][SHOWN].fetch_add(1, Relaxed);
}

/// Answered by a texture kept `age_ms` ago.
pub(super) fn kept(way: Way, age_ms: u64) {
    let i = if age_ms < SOON_MS {
        KEPT_SOON
    } else if age_ms < LATER_MS {
        KEPT_LATER
    } else {
        KEPT_OLD
    };
    ASKED[way as usize][i].fetch_add(1, Relaxed);
}

/// Not in the store; `age_ms`: how long ago it was let go, where the trim
/// dropped it and that is remembered.
pub(super) fn made(way: Way, age_ms: Option<u64>) {
    let i = match age_ms {
        Some(ms) if ms < LATER_MS => AGAIN_LATER,
        Some(_) => AGAIN_OLD,
        None => FRESH,
    };
    ASKED[way as usize][i].fetch_add(1, Relaxed);
}

/// The counts at one moment, or between two ([`Counts::since`]).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Counts([[u64; ANSWERS]; WAYS]);

impl Counts {
    pub(crate) fn now() -> Counts {
        Counts(std::array::from_fn(|w| std::array::from_fn(|a| ASKED[w][a].load(Relaxed))))
    }

    pub(crate) fn since(&self, before: &Counts) -> Counts {
        Counts(std::array::from_fn(|w| std::array::from_fn(|a| self.0[w][a].saturating_sub(before.0[w][a]))))
    }

    fn sum(&self, answers: std::ops::RangeInclusive<usize>) -> u64 {
        self.0.iter().map(|w| w[answers.clone()].iter().sum::<u64>()).sum()
    }

    /// Every ask, and those that made a texture.
    pub(crate) fn totals(&self) -> [u64; 2] {
        [self.sum(SHOWN..=FRESH), self.sum(AGAIN_LATER..=FRESH)]
    }

    /// Asks for what was let go under [`LATER_MS`] before: the title going
    /// back and forth, not new places.
    pub(crate) fn back_soon(&self) -> u64 {
        self.sum(KEPT_SOON..=KEPT_LATER) + self.sum(AGAIN_LATER..=AGAIN_LATER)
    }

    pub(crate) fn said(&self) -> String {
        const NAMES: [&str; WAYS] = ["not had before", "let go whole and back", "to a finer level", "to a coarser level", "at the same level"];
        NAMES
            .iter()
            .zip(&self.0)
            .map(|(name, c)| {
                format!(
                    "{name} {} (shown already {}, kept under 2 s {}, under 20 s {}, longer {}, made again under 20 s {}, \
                     longer {}, new {})",
                    c.iter().sum::<u64>(),
                    c[SHOWN],
                    c[KEPT_SOON],
                    c[KEPT_LATER],
                    c[KEPT_OLD],
                    c[AGAIN_LATER],
                    c[AGAIN_OLD],
                    c[FRESH]
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// The counts since the last call, for the account's line.
pub(crate) fn line() -> String {
    static LAST: Mutex<Option<Counts>> = Mutex::new(None);
    let now = Counts::now();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let c = now.since(&last.unwrap_or_default());
    *last = Some(now);
    format!("; what asked for named mip textures: {}", c.said())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_are_told_apart_by_what_asked_and_how_soon() {
        // (The statics are shared with the store's tests: only what a value
        // made by hand says is compared.)
        let mut c = Counts::default();
        c.0[Way::Up as usize][KEPT_SOON] = 3;
        c.0[Way::Up as usize][AGAIN_LATER] = 2;
        c.0[Way::Back as usize][FRESH] = 5;
        c.0[Way::Down as usize][KEPT_OLD] = 7;
        assert_eq!(c.totals(), [17, 7]);
        assert_eq!(c.back_soon(), 5);
        assert_eq!(c.since(&c), Counts::default());

        // A whole texture's change of level: the new handle comes before the
        // old one goes.
        let mut s = Seen::default();
        assert_eq!(s.asked(3, true), Way::New);
        assert_eq!(s.asked(1, true), Way::Up);
        s.released();
        assert_eq!(s.asked(3, true), Way::Down);
        s.released();
        // An in-place one's: the same handle.
        assert_eq!(s.asked(2, false), Way::Up);
        assert_eq!(s.asked(2, false), Way::Same);
        // Let go whole, and back.
        s.released();
        assert_eq!(s.asked(2, true), Way::Back);
        assert!(c.said().contains("to a finer level 5 (shown already 0, kept under 2 s 3"));
    }
}
