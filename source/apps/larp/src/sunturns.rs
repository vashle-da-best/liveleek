//! `LARP_FAR_SUN_TURNS` (off by default, fixed at start): the title's far sun
//! shadow maps left out in turns, to measure what they cost the card. `4`
//! leaves map 4 out of odd frames, `34` map 3 out of even and map 4 out of odd
//! ones. **A test: far shadows are wrong with it**, since the title goes on
//! reading the map that was left out with the new frame's view.
//!
//! **Where**, by the title's code (build 1.0.2.1; `larp_game::hooks::SunMaps`
//! has the places). A byte (title+0x84DE7DA) says which of the four maps are
//! drawn. One function reads it (title+0x7B4FC0, the sun shadow phase's own
//! copy of the frame's views, one of the frame's jobs): it puts the byte,
//! ANDed with a flag of the frame, into the phase, and the recording tasks go
//! by that copy, all of them later in the frame. So the byte is changed right
//! before that function runs, on its own thread, and given back right after:
//! no task sees it, and no frame can have one mask for its clear and another
//! for its maps.
//!
//! **What else writes the byte**: the start (all ones, or zero under a
//! condition), and title+0x3293900, which sets bits 1 to 3 when the title
//! applies a certain record in play. That may be on another thread. A value it writes while ours is in the byte
//! is seen and kept ([`Held::give_back`]), but for one case: the very value
//! ours is, written in those few microseconds, is taken for ours. The bits
//! it keeps from the old value are never ones of ours.
//!
//! The second hook only counts, where the title adds the maps' tasks
//! (title+0x200DDE0). Every five seconds one line says how often each map was
//! drawn, left out by us and left out by the title, and whether the tasks were
//! added after the views were copied, which the test rests on. That order is
//! read in the title's code, not measured before. How often the title's count
//! of ticks had not moved since the call before is said too, but proves
//! nothing alone: that it moves once a picture is not known. A true second
//! call each frame would show as a map left out always or never.
//!
//! **"Drawn" is not "full"**: the title may draw four maps though its setting
//! asks for fewer, and marks those above that number
//! ([`SunMaps::marked`]). The line says how many were asked for and how often
//! map 3 and map 4 were marked, so that a small saving is not misread.

use std::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use larp_game::hooks::SunMaps;
use larp_game::sunturns::{Fate, Held, MAPS, SWITCH, Turns, fates};

/// How often the line is said.
const EVERY: Duration = Duration::from_secs(5);

static VIEWS: AtomicUsize = AtomicUsize::new(0);
static TASKS: AtomicUsize = AtomicUsize::new(0);

struct At {
    turns: Turns,
    maps: SunMaps,
    base: usize,
}

static AT: OnceLock<At> = OnceLock::new();

/// Frames so far, by the calls of the function that reads the byte.
static FRAME: AtomicU32 = AtomicU32::new(0);
/// The frame's [`Held`] for the counting: the title's value, ours above it,
/// and [`FRESH`] until the maps' tasks are added.
static HELD: AtomicU32 = AtomicU32::new(0);
const FRESH: u32 = 1 << 16;

/// Since the last line.
#[derive(Default)]
struct Counts {
    since: Option<Instant>,
    /// The title's count of ticks at the last call.
    tick: Option<u32>,
    /// Calls of the function that reads the byte; those at the same tick of
    /// the title's as the one before.
    views: u32,
    same_tick: u32,
    /// The title wrote the byte while ours was in it.
    kept: u32,
}

static COUNTS: Mutex<Counts> = Mutex::new(Counts { since: None, tick: None, views: 0, same_tick: 0, kept: 0 });
/// Times the tasks were added: with a sun or moon that casts, without one,
/// and with a mask no call had made since the last time.
static LIT: AtomicU32 = AtomicU32::new(0);
static UNLIT: AtomicU32 = AtomicU32::new(0);
static STALE: AtomicU32 = AtomicU32::new(0);
/// Each map: drawn, left out by us, left out by the title.
static FATES: [[AtomicU32; 3]; MAPS] = [const { [const { AtomicU32::new(0) }; 3] }; MAPS];
/// Of the times with a sun or moon: by how many maps the title's setting asked
/// for (0 to 4), and those with map 3 and with map 4 marked.
static ASKED: [AtomicU32; MAPS + 1] = [const { AtomicU32::new(0) }; MAPS + 1];
static MARKED: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// The two title functions take the phase and give nothing back that their
/// callers read; what else is in the registers is passed on all the same.
type Phase = extern "system" fn(usize, usize, usize, usize) -> usize;

/// Places the hooks if the switch is on. Every place is compared first, so on
/// another build, or beside a change of the same code, nothing is written
/// and the switch is off. Call before the title runs.
pub fn install(blake3_hex: &str, base: usize) {
    let Some(turns) = Turns::of(std::env::var_os(SWITCH).as_deref()) else { return };
    let Some(maps) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.sun_maps) else {
        tracing::warn!("hook: {SWITCH} is off: none for this build; the title draws its sun shadow maps as it does");
        return;
    };
    let entries = [(maps.views.rva, maps.views.entry), (maps.tasks.rva, maps.tasks.entry)];
    let differs = entries.into_iter().chain(maps.code.iter().copied()).find(|&(rva, code)| {
        // SAFETY: the table is for this exact image (its hash), mapped at `base`.
        (unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) }) != code
    });
    if let Some((rva, _)) = differs {
        tracing::warn!(
            "hook: {SWITCH} is off: the code at title+{rva:#x} is not the code the table names; the title draws its \
             sun shadow maps as it does"
        );
        return;
    }
    // Before the hooks, which do nothing without it. `install` runs once.
    let _ = AT.set(At { turns, maps, base });
    // The one that only counts first: should the other fail, nothing is left out.
    for (f, hook, original) in [
        (&maps.tasks, tasks_added as *const () as usize, &TASKS),
        (&maps.views, views_copied as *const () as usize, &VIEWS),
    ] {
        // SAFETY: compared above; whole instructions no branch of the
        // function aims into, none of them relative; the hook passes on what
        // it is given, and no title code runs yet.
        if let Err(e) = unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            tracing::warn!(
                "hook: {SWITCH} is off: title+{:#x} not hooked: {e}; the title draws its sun shadow maps as it does",
                f.rva
            );
            return;
        }
    }
    tracing::info!(
        "hook: {SWITCH}: sun shadow {} left out (title+{:#x}, by the byte at title+{:#x}). A TEST OF COST: WRONG FAR \
         SHADOWS ARE EXPECTED with it (they jump, swim or stand beside what casts them); judge the card's time, not \
         the picture",
        turns.said(),
        maps.views.rva,
        maps.mask,
    );
}

fn original(place: &AtomicUsize) -> Phase {
    // SAFETY: the detour stored the function as it was, of this signature,
    // before the first call could reach the hook.
    unsafe { std::mem::transmute(place.load(Ordering::Acquire)) }
}

/// In place of title+0x7B4FC0: the byte is ours while it runs.
extern "system" fn views_copied(phase: usize, b: usize, c: usize, d: usize) -> usize {
    let original = original(&VIEWS);
    let Some(at) = AT.get() else { return original(phase, b, c, d) };
    // SAFETY: the title's byte, in its data for as long as it runs; every
    // access of the title's to it is one plain byte load or store.
    let byte = unsafe { AtomicU8::from_ptr((at.base + at.maps.mask) as *mut u8) };
    let frame = FRAME.fetch_add(1, Ordering::Relaxed);
    let held = Held::hold(byte, at.turns.left_out(frame));
    let result = original(phase, b, c, d);
    let given_back = held.give_back(byte);
    HELD.store(u32::from(held.title) | u32::from(held.ours) << 8 | FRESH, Ordering::Release);
    // SAFETY: a dword of the title's data, which it only counts up.
    let tick = unsafe { AtomicU32::from_ptr((at.base + at.maps.tick) as *mut u32) }.load(Ordering::Relaxed);
    counted(tick, given_back);
    result
}

/// In place of title+0x200DDE0, which adds a task for each map: counts by the
/// mask that those tasks will read.
extern "system" fn tasks_added(phase: usize, b: usize, c: usize, d: usize) -> usize {
    if let Some(at) = AT.get() {
        // SAFETY: as the title's function reads them, from the same places:
        // its flag, and the phase it was called with.
        let (lit, mask, maps) = unsafe {
            (
                ((at.base + at.maps.lit) as *const u8).read_volatile() & 1 != 0,
                ((phase + at.maps.mask_at) as *const u8).read_volatile(),
                ((phase + at.maps.count_at) as *const i32).read_volatile(),
            )
        };
        let held = HELD.fetch_and(!FRESH, Ordering::AcqRel);
        if held & FRESH == 0 {
            STALE.fetch_add(1, Ordering::Relaxed);
        }
        if lit {
            LIT.fetch_add(1, Ordering::Relaxed);
            let (asked, marked) = asked_for(at, maps);
            if let Some(n) = usize::try_from(asked).ok().and_then(|n| ASKED.get(n)) {
                n.fetch_add(1, Ordering::Relaxed);
            }
            for (n, marked) in MARKED.iter().zip(marked) {
                n.fetch_add(u32::from(marked), Ordering::Relaxed);
            }
            let held = Held { title: held as u8, ours: (held >> 8) as u8 };
            for (map, fate) in FATES.iter().zip(fates(mask, held, usize::try_from(maps).unwrap_or(0))) {
                let which = match fate {
                    Some(Fate::Drawn) => 0,
                    Some(Fate::Ours) => 1,
                    Some(Fate::Title) => 2,
                    None => continue,
                };
                map[which].fetch_add(1, Ordering::Relaxed);
            }
        } else {
            UNLIT.fetch_add(1, Ordering::Relaxed);
        }
    }
    original(&TASKS)(phase, b, c, d)
}

/// How many maps the title's setting asks for, and whether map 3 and map 4
/// are marked as more than that; `maps` is the phase's own count. Read only.
/// The title works these out again each frame, but to the same values unless
/// the setting changes, so at worst one frame is counted by the next one's.
fn asked_for(at: &At, maps: i32) -> (i32, [bool; 2]) {
    // SAFETY: data of the title's, there for as long as it runs: bytes and a
    // dword it stores whole.
    let byte = |rva: usize| unsafe { AtomicU8::from_ptr((at.base + rva) as *mut u8) }.load(Ordering::Relaxed);
    if byte(at.maps.extra) != 1 {
        // The title draws what is asked for, and sets neither number nor marks.
        return (maps, [false; 2]);
    }
    // SAFETY: as above.
    let asked = unsafe { AtomicU32::from_ptr((at.base + at.maps.asked) as *mut u32) }.load(Ordering::Relaxed);
    (asked as i32, at.maps.marked.map(|rva| byte(rva) != 0))
}

/// Counts a call, and says the line when it is time.
fn counted(tick: u32, given_back: bool) {
    let mut c = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    c.views += 1;
    c.same_tick += u32::from(c.tick.replace(tick) == Some(tick));
    c.kept += u32::from(!given_back);
    let since = *c.since.get_or_insert_with(Instant::now);
    let passed = since.elapsed();
    if passed < EVERY {
        return;
    }
    let said = Counts { since: Some(Instant::now()), tick: c.tick, ..Counts::default() };
    let was = std::mem::replace(&mut *c, said);
    drop(c);
    let take = |n: &AtomicU32| n.swap(0, Ordering::Relaxed);
    let maps = FATES.each_ref().map(|map| map.each_ref().map(take));
    tracing::info!(
        "{}",
        line(
            passed.as_secs_f64(),
            &maps,
            [take(&LIT), take(&UNLIT), take(&STALE)],
            (ASKED.each_ref().map(take), MARKED.each_ref().map(take)),
            &was,
        )
    );
}

fn line(
    seconds: f64,
    maps: &[[u32; 3]; MAPS],
    [lit, unlit, stale]: [u32; 3],
    (asked, marked): ([u32; MAPS + 1], [u32; 2]),
    c: &Counts,
) -> String {
    use std::fmt::Write as _;
    let mut s = format!("sun maps in turns ({SWITCH}), {seconds:.1} s: maps asked for {lit} times, no sun or moon {unlit}");
    for (i, [drawn, ours, title]) in maps.iter().enumerate() {
        let _ = write!(s, "; map {}: drawn {drawn}, left out by us {ours}, by the title {title}", i + 1);
    }
    for (n, times) in asked.iter().enumerate().filter(|&(_, &times)| times != 0) {
        let _ = write!(s, "; the title's setting asked for {n} maps {times} times");
    }
    let _ = write!(
        s,
        "; marked by the title as more than asked for: map 3 {} times, map 4 {} times; views copied {} times ({} at \
         an unmoved title tick), tasks added {stale} times without that before, the title wrote its byte during ours \
         {} times. Wrong far shadows are expected",
        marked[0], marked[1], c.views, c.same_tick, c.kept
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_game::hooks::Function;

    /// Places of a small stand-in for the title's data and its phase.
    const MASK: usize = 0;
    const CASTS: usize = 1;
    const TICK: usize = 4;
    const PHASE: usize = 16;
    const COPY: usize = 0;
    const COUNT: usize = 4;
    const EXTRA: usize = 32;
    const ASKS: usize = 36;
    const MARK_3: usize = 40;
    const MARK_4: usize = 41;

    fn at_phase(phase: usize, offset: usize) -> &'static AtomicU32 {
        // SAFETY: a leaked block of dwords, used by this test alone.
        unsafe { AtomicU32::from_ptr((phase + offset) as *mut u32) }
    }

    /// As the title's function: the byte into the phase, and the frame counted.
    extern "system" fn copies(phase: usize, _: usize, _: usize, _: usize) -> usize {
        let base = phase - PHASE;
        let byte = at_phase(base, MASK).load(Ordering::Relaxed) & 0xFF;
        at_phase(phase, COPY).store(byte, Ordering::Relaxed);
        at_phase(base, TICK).fetch_add(1, Ordering::Relaxed);
        7
    }

    extern "system" fn adds(_: usize, b: usize, _: usize, _: usize) -> usize {
        b
    }

    /// Both hooks over stand-ins of the title's functions: the phase gets the
    /// frame's mask, the byte is the title's again after each call, the bit
    /// the title cleared stays clear, and the counts are of what the tasks see.
    #[test]
    fn the_phase_gets_the_masks_in_turn_and_the_title_keeps_its_byte() {
        let block: &'static mut [u32] = Box::leak(vec![0u32; 16].into_boxed_slice());
        let base = block.as_mut_ptr() as usize;
        let f = Function { rva: 0, entry: &[], rip_relative: &[] };
        let maps = SunMaps {
            views: f, tasks: f, mask: MASK, lit: CASTS, tick: TICK, mask_at: COPY, count_at: COUNT, extra: EXTRA,
            asked: ASKS, marked: [MARK_3, MARK_4], code: &[],
        };
        assert!(AT.set(At { turns: Turns::ThirdAndFourth, maps, base }).is_ok());
        VIEWS.store(copies as *const () as usize, Ordering::Release);
        TASKS.store(adds as *const () as usize, Ordering::Release);
        // The byte with map 2 left out by the title, and beside it the flag
        // that the sun casts.
        let phase = base + PHASE;
        at_phase(base, MASK).store(0x01FD, Ordering::Relaxed);
        at_phase(phase, COUNT).store(4, Ordering::Relaxed);
        for want in [0xF9, 0xF5, 0xF9, 0xF5] {
            assert_eq!(views_copied(phase, 0, 0, 0), 7);
            assert_eq!(at_phase(phase, COPY).load(Ordering::Relaxed), want);
            assert_eq!(at_phase(base, MASK).load(Ordering::Relaxed), 0x01FD);
            assert_eq!(tasks_added(phase, 5, 0, 0), 5);
        }
        // Four maps are drawn though the setting asks for three: map 4 is
        // marked. (The four frames before had that mode off.)
        at_phase(base, EXTRA).store(1, Ordering::Relaxed);
        at_phase(base, ASKS).store(3, Ordering::Relaxed);
        at_phase(base, MARK_3).store(0x0100, Ordering::Relaxed);
        // The tasks once more without the views, then a frame without a sun.
        tasks_added(phase, 0, 0, 0);
        at_phase(base, MASK).store(0x00FD, Ordering::Relaxed);
        views_copied(phase, 0, 0, 0);
        tasks_added(phase, 0, 0, 0);
        let counts = FATES.each_ref().map(|m| m.each_ref().map(|n| n.load(Ordering::Relaxed)));
        assert_eq!(counts, [[5, 0, 0], [0, 0, 5], [3, 2, 0], [2, 3, 0]]);
        assert_eq!([&LIT, &UNLIT, &STALE].map(|n| n.load(Ordering::Relaxed)), [5, 1, 1]);
        assert_eq!(ASKED.each_ref().map(|n| n.load(Ordering::Relaxed)), [0, 0, 0, 1, 4]);
        assert_eq!(MARKED.each_ref().map(|n| n.load(Ordering::Relaxed)), [0, 1]);
    }

    #[test]
    fn the_line_names_each_map_and_the_checks() {
        let c = Counts { views: 151, same_tick: 1, kept: 2, ..Counts::default() };
        let asked = ([0, 0, 0, 140, 10], [0, 140]);
        let said = line(5.02, &[[150, 0, 0], [149, 0, 1], [75, 75, 0], [74, 75, 1]], [150, 1, 3], asked, &c);
        assert_eq!(
            said,
            "sun maps in turns (LARP_FAR_SUN_TURNS), 5.0 s: maps asked for 150 times, no sun or moon 1; map 1: drawn \
             150, left out by us 0, by the title 0; map 2: drawn 149, left out by us 0, by the title 1; map 3: drawn \
             75, left out by us 75, by the title 0; map 4: drawn 74, left out by us 75, by the title 1; the title's \
             setting asked for 3 maps 140 times; the title's setting asked for 4 maps 10 times; marked by the title \
             as more than asked for: map 3 0 times, map 4 140 times; views copied 151 times (1 at an unmoved title \
             tick), tasks added 3 times without that before, the title wrote its byte during ours 2 times. Wrong far \
             shadows are expected"
        );
    }
}
