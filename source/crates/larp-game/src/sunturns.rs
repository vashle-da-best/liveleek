//! The title's far sun shadow maps left out in turns (`LARP_FAR_SUN_TURNS`,
//! off by default): what does not touch the title. The hooks are the
//! runtime's (`apps/larp` `sunturns.rs`), the places in the title
//! [`crate::hooks::SunMaps`].
//!
//! The title draws up to four sun shadow maps a frame, one above the other in
//! one picture, map 1 the nearest. A byte says which are drawn, bit 0 for map
//! 1; a map whose bit is clear is neither cleared nor drawn, so what was
//! drawn before stays in its part of the picture. This is a first test of
//! what the far maps cost the card: the title goes on reading a map that was
//! left out with the new frame's view, so far shadows are wrong with it, and
//! that is expected.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicU8, Ordering};

/// The switch.
pub const SWITCH: &str = "LARP_FAR_SUN_TURNS";

/// The most maps the title draws (its own count is 2 to 4).
pub const MAPS: usize = 4;

/// Which maps are left out, and on which frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turns {
    /// Map 4 on odd frames.
    Fourth,
    /// Map 3 on even frames, map 4 on odd ones.
    ThirdAndFourth,
}

const MAP_3: u8 = 1 << 2;
const MAP_4: u8 = 1 << 3;

impl Turns {
    /// The switch's value; `None` is off: unset, empty, an off word, or a
    /// value that is none of its own, which is warned of.
    pub fn of(value: Option<&OsStr>) -> Option<Self> {
        match larp_core::switch::word_in(SWITCH, value, &["4", "34", "0", "off", "false", "no"])? {
            "4" => Some(Turns::Fourth),
            "34" => Some(Turns::ThirdAndFourth),
            _ => None,
        }
    }

    /// The bits of the maps left out of frame `frame`.
    pub fn left_out(self, frame: u32) -> u8 {
        match (self, frame % 2) {
            (Turns::Fourth, 0) => 0,
            (Turns::ThirdAndFourth, 0) => MAP_3,
            _ => MAP_4,
        }
    }

    /// For the log.
    pub fn said(self) -> &'static str {
        match self {
            Turns::Fourth => "map 4 on odd frames",
            Turns::ThirdAndFourth => "map 3 on even frames and map 4 on odd ones",
        }
    }
}

/// The title's byte while bits of it are held off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// What the title had in it.
    pub title: u8,
    /// What is in it for the title to read: never a bit the title cleared.
    pub ours: u8,
}

impl Held {
    /// Clears `left_out` in `byte`, and nothing else of it.
    pub fn hold(byte: &AtomicU8, left_out: u8) -> Self {
        let title = byte.fetch_and(!left_out, Ordering::AcqRel);
        Held { title, ours: title & !left_out }
    }

    /// Puts the title's value back. `false` if the byte is not ours any
    /// more: the title set it in between, and its new value stays.
    pub fn give_back(self, byte: &AtomicU8) -> bool {
        self.title == self.ours
            || byte.compare_exchange(self.ours, self.title, Ordering::AcqRel, Ordering::Relaxed).is_ok()
    }
}

/// What became of one map in one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Drawn,
    /// Left out by the switch: the title would have drawn it.
    Ours,
    /// Left out by the title.
    Title,
}

/// What became of each map of a frame: `mask` is what the title made of the
/// byte for this frame, `held` what the byte held as it did, `maps` its count
/// of maps. `None` for a map the title does not have now.
///
/// The title's mask is the byte ANDed with all ones or all zeros, by a flag
/// of the frame's. With the flag clear nothing would have been drawn anyway,
/// so nothing counts as left out by us.
pub fn fates(mask: u8, held: Held, maps: usize) -> [Option<Fate>; MAPS] {
    let whole_frame_off = mask == 0 && held.ours != 0;
    std::array::from_fn(|i| {
        let bit = 1 << i;
        (i < maps).then(|| {
            if mask & bit != 0 {
                Fate::Drawn
            } else if !whole_frame_off && held.title & bit != 0 && held.ours & bit == 0 {
                Fate::Ours
            } else {
                Fate::Title
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(value: &str) -> Option<Turns> {
        Turns::of(Some(OsStr::new(value)))
    }

    #[test]
    fn only_its_own_two_values_turn_it_on() {
        assert_eq!(Turns::of(None), None);
        for off in ["", " ", "0", "off", "OFF", "no", "false", "1", "on", "3", "43", "4x", "344"] {
            assert_eq!(of(off), None, "{off:?}");
        }
        assert_eq!(of("4"), Some(Turns::Fourth));
        assert_eq!(of(" 4 "), Some(Turns::Fourth));
        assert_eq!(of("34"), Some(Turns::ThirdAndFourth));
    }

    #[test]
    fn each_frame_leaves_out_its_own_map() {
        // Map 3 is bit 2, map 4 bit 3.
        assert_eq!([0, 1, 2, 3].map(|n| Turns::Fourth.left_out(n)), [0, 8, 0, 8]);
        assert_eq!([0, 1, 2, 3].map(|n| Turns::ThirdAndFourth.left_out(n)), [4, 8, 4, 8]);
        // The count of frames starts again after its largest value, in step.
        assert_eq!(Turns::Fourth.left_out(u32::MAX), 8);
        // The two nearest maps are never left out.
        for turns in [Turns::Fourth, Turns::ThirdAndFourth] {
            assert!((0..4).all(|n| turns.left_out(n) & 0b11 == 0));
        }
    }

    #[test]
    fn bits_the_title_cleared_stay_clear_and_come_back_as_they_were() {
        for title in 0..=u8::MAX {
            for left_out in [0, 4, 8] {
                let byte = AtomicU8::new(title);
                let held = Held::hold(&byte, left_out);
                assert_eq!(byte.load(Ordering::Relaxed), title & !left_out);
                assert_eq!(held, Held { title, ours: title & !left_out });
                assert!(held.give_back(&byte));
                assert_eq!(byte.load(Ordering::Relaxed), title, "{title:#x} without {left_out:#x}");
            }
        }
    }

    #[test]
    fn a_value_the_title_sets_in_between_is_not_overwritten() {
        let byte = AtomicU8::new(0xFF);
        let held = Held::hold(&byte, 8);
        // As `0x3293900` does to leave map 2 out: the bits above kept.
        byte.store(0xFD, Ordering::Relaxed);
        assert!(!held.give_back(&byte));
        assert_eq!(byte.load(Ordering::Relaxed), 0xFD);
    }

    #[test]
    fn a_map_is_ours_only_if_the_title_would_have_drawn_it() {
        use Fate::{Drawn, Ours, Title};
        let held = |title, ours| Held { title, ours };
        let all = |f: [Fate; 4]| f.map(Some);
        assert_eq!(fates(0xFF, held(0xFF, 0xFF), 4), all([Drawn; 4]));
        assert_eq!(fates(0xF7, held(0xFF, 0xF7), 4), all([Drawn, Drawn, Drawn, Ours]));
        // The title itself left out map 4, and then map 2 beside ours.
        assert_eq!(fates(0xF7, held(0xF7, 0xF7), 4), all([Drawn, Drawn, Drawn, Title]));
        assert_eq!(fates(0xF5, held(0xFD, 0xF5), 4), all([Drawn, Title, Drawn, Ours]));
        // The frame's flag is clear: all of them are the title's doing.
        assert_eq!(fates(0, held(0xFF, 0xF7), 4), all([Title; 4]));
        // The byte itself zero, as before the title's start sets it.
        assert_eq!(fates(0, held(0, 0), 4), all([Title; 4]));
        // Two maps: the others are neither.
        assert_eq!(fates(0xF7, held(0xFF, 0xF7), 2), [Some(Drawn), Some(Drawn), None, None]);
    }
}
