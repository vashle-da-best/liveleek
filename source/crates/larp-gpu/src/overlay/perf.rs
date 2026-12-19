//! The performance panel, in a corner of the output: the title's frame rate and frame time over
//! the last second (with the rate frame generation presents at, while it runs, in brackets after
//! the title's) and a graph of the last frames' times, the same pair for the slowest hundredth and
//! thousandth of the last minute's frames and for its longest frame, how busy the card is and what
//! a frame copies, the process's and the card's memory (the card's as use / the limit of the kept
//! textures / budget), what of the card's memory each of the layer's pools holds
//! (`crate::hostmem`), and the host pipelines made and being made. F9 (`larp_hle`'s gameinput)
//! goes through its sizes: small (one line painted by [`super::painted`]: the rate, the frame time
//! and the 1 % low), medium (this panel, as text) and off. Shown from the start with
//! `LARP_PERF_OVERLAY` (`mini`, or `1` or `medium`). The settings menu, in the middle, shows
//! beside it.
//!
//! Hidden, a present reads one atomic here (and, at most every 50 ms, F9: [`poll_key`]). Shown, each of the title's frames at the host's present
//! notes its time ([`frame`]), and four times a second the panel is made anew from counts kept
//! elsewhere: atomics, the frame line's per-second figures ([`second`]) and the system's memory
//! queries; no lock of the submission path is taken.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The panel's size: off, small, medium, or full (dev).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Off = 0,
    Small = 1,
    Medium = 2,
    Full = 3,
}

impl Size {
    pub fn of(n: u32) -> Size {
        match n % 4 {
            1 => Size::Small,
            2 => Size::Medium,
            3 => Size::Full,
            _ => Size::Off,
        }
    }
}

/// Presses of F9 so far (the size is this modulo 4, [`Size::of`]), with the environment's start
/// size; [`UNREAD`] until the environment was read.
static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;

fn parse_env_size(raw: &str) -> Size {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" => Size::Off,
        "mini" | "small" => Size::Small,
        "full" | "dev" | "3" | "detailed" => Size::Full,
        _ => Size::Medium,
    }
}

/// [`TOGGLES`], read from the environment the first time.
fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let start = parse_env_size(&std::env::var("LARP_PERF_OVERLAY").unwrap_or_default());
    let _ = TOGGLES.compare_exchange(UNREAD, start as u32, Ordering::AcqRel, Ordering::Acquire);
    TOGGLES.load(Ordering::Acquire)
}

/// The panel's size now.
pub fn size() -> Size {
    Size::of(toggles())
}

/// Whether F9 is held, as last seen.
static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// F9 seen held or not (by the title's input or by [`poll_key`]): a press shows the next size.
pub fn key(held: bool) {
    if HELD.swap(held, Ordering::AcqRel) != held && held {
        toggle();
    }
}

/// F9 read while the game's window has the focus, at most every [`POLL_EVERY_MS`]: the title does not
/// poll its input at every moment (at the start, while it loads), and a press then was lost. (A
/// press is held for longer than that, and the queries are system calls: not made at each present.)
fn poll_key() {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1;
    let last = LAST.load(Ordering::Relaxed);
    if last != 0 && now - last < POLL_EVERY_MS {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    // SAFETY: plain queries of the foreground window and the key's state.
    let ours = unsafe {
        let window = GetForegroundWindow();
        !window.is_invalid() && GetWindowThreadProcessId(window, Some(&mut pid)) != 0 && pid == std::process::id()
    };
    if ours {
        // SAFETY: as above.
        key(unsafe { GetAsyncKeyState(0x78) } as u16 & 0x8000 != 0);
    }
}

/// The time between two readings of F9 by [`poll_key`].
const POLL_EVERY_MS: u64 = 50;

/// The next size: small, medium, off, and small again.
pub fn toggle() {
    toggles();
    // Under the sampler's lock, so that a panel being made as it is hidden
    // is not shown after.
    let _sampler = sampler::lock();
    let now = Size::of(TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1));
    if now == Size::Off {
        super::hide_corner();
    }
    super::painted::sized(now);
}

/// Shows the panel at `size` from now on (the settings menu): as F9 would after enough presses.
pub fn set_size(size: Size) {
    let t = toggles();
    let _sampler = sampler::lock();
    let ahead = (size as u32 + 4 - t % 4) % 4;
    if ahead == 0 {
        return;
    }
    TOGGLES.store(t + ahead, Ordering::Release);
    if size == Size::Off {
        super::hide_corner();
    }
    super::painted::sized(size);
}

/// Sessions of the panel so far: one more each time it shows after being off, so that its history
/// starts anew then but not from size to size.
fn session(t: u32) -> u32 {
    // Each round of four presses is one session; the start size counts as the first round's.
    t / 4
}

/// Frame generation now: frames shown for each of the title's (0: off), its name, whether it is
/// AMD's (one added to each), and whether Streamline presents the generated frames (our presents
/// then count only the title's).
pub(super) fn generation() -> (u32, &'static str, bool, bool) {
    if crate::slfg::live() {
        let n = crate::slfg::shown_per_frame();
        return if n > 1 { (n, "DLSS", false, true) } else { (0, "", false, true) };
    }
    match crate::dlssfg::running() {
        Some(g) => (
            crate::dlssfg::generated_each() + 1,
            g.name(),
            matches!(g, crate::dlssfg::Generator::Fsr | crate::dlssfg::Generator::Ditto),
            false,
        ),
        None => (0, "", false, false),
    }
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// A swap chain present was made.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

/// The frame line's figures of its last second, as f32 bits (NaN before
/// the first): GPU busy %, MB copied/frame, CPU prep ms, GPU wait ms,
/// draws/frame, dropped/frame, and indirect executions/frame.
static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);
static CPU_PREP_MS: AtomicU32 = AtomicU32::new(u32::MAX);
static GPU_WAIT_MS: AtomicU32 = AtomicU32::new(u32::MAX);
static DRAWS_PER_FRAME: AtomicU32 = AtomicU32::new(0);
static DROPPED_PER_FRAME: AtomicU32 = AtomicU32::new(0);
static INDIRECT_PER_FRAME: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug)]
pub(crate) struct SecondStats {
    pub busy_percent: Option<f64>,
    pub copied_mb: f64,
    pub cpu_prep_ms: f64,
    pub gpu_wait_ms: f64,
    pub draws_per_frame: f64,
    pub dropped_per_frame: f64,
    pub indirect_per_frame: f64,
}

/// The frame line's figures of the second just counted (`host`'s meter).
pub(crate) fn second(s: SecondStats) {
    BUSY.store((s.busy_percent.unwrap_or(f64::NAN) as f32).to_bits(), Ordering::Relaxed);
    COPIED.store((s.copied_mb as f32).to_bits(), Ordering::Relaxed);
    CPU_PREP_MS.store((s.cpu_prep_ms as f32).to_bits(), Ordering::Relaxed);
    GPU_WAIT_MS.store((s.gpu_wait_ms as f32).to_bits(), Ordering::Relaxed);
    DRAWS_PER_FRAME.store(s.draws_per_frame.round().max(0.0) as u32, Ordering::Relaxed);
    DROPPED_PER_FRAME.store(s.dropped_per_frame.round().max(0.0) as u32, Ordering::Relaxed);
    INDIRECT_PER_FRAME.store(s.indirect_per_frame.round().max(0.0) as u32, Ordering::Relaxed);
}

pub(crate) use sampler::frame;

/// Frame times (ms) for the 1% low, 0.1% low, and longest frame. Both F9
/// panels use the mean duration of the slowest fraction of title frames.
pub(super) fn frame_lows(times: impl ExactSizeIterator<Item = f32>) -> Option<[f32; 3]> {
    let count = times.len();
    if count < 100 {
        return None;
    }
    let mut samples: Vec<_> = times.collect();
    let one = count.div_ceil(100);
    let tenth = count.div_ceil(1000);
    let descending = |a: &f32, b: &f32| b.total_cmp(a);
    samples.select_nth_unstable_by(one - 1, descending);
    let tail = &mut samples[..one];
    tail.sort_unstable_by(descending);
    Some([tail.iter().sum::<f32>() / one as f32, tail[..tenth].iter().sum::<f32>() / tenth as f32, tail[0]])
}

#[cfg(test)]
#[test]
fn frame_lows_match_the_sorted_tail_across_cutoffs_and_ties() {
    for n in [0usize, 99, 100, 101, 200, 999, 1000, 1001, 3600] {
        let mut times: Vec<_> = (0..n).map(|i| (i * 37 % 53 + 5) as f32).collect();
        let got = frame_lows(times.iter().copied());
        if n < 100 {
            assert_eq!(got, None);
            continue;
        }
        times.sort_by(|a, b| b.total_cmp(a));
        let mean = |k: usize| times[..k].iter().sum::<f32>() / k as f32;
        assert_eq!(got, Some([mean(n.div_ceil(100)), mean(n.div_ceil(1000)), times[0]]));
    }
}

mod sampler {
    use std::collections::VecDeque;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use super::super::{Band, Panel, Row, Span, Tone};
    use crate::hostmem::{Place, Pool};
    use super::{
        BUSY, COPIED, CPU_PREP_MS, DRAWS_PER_FRAME, DROPPED_PER_FRAME, GPU_WAIT_MS,
        INDIRECT_PER_FRAME, Ordering, PRESENTS, Size, TOGGLES, session, toggles,
    };

    /// Width of the Medium panel in characters (English labels).
    const COLUMNS_MEDIUM: u16 = 30;
    /// Width of the Full (Dev) panel in characters (English labels).
    const COLUMNS_FULL: u16 = 42;
    /// The frames the graph has bars for at a panel `columns` wide.
    fn graph(columns: u16) -> usize {
        usize::from(columns) * 4
    }
    /// How often the panel is made anew.
    const REFRESH: Duration = Duration::from_millis(250);
    /// The frames the rate and the time are of: the last second's.
    const RATE_OVER_MS: f32 = 1000.0;
    /// The frames the lows and the longest frame are of: the last minute's.
    const LOWS_OVER_MS: f32 = 60_000.0;
    /// The samples of the presents' count the presented rate is over (the
    /// last second's, at [`REFRESH`]).
    const PRESENT_SAMPLES: usize = 5;

    /// What the panel is made from, kept while it shows.
    #[derive(Clone)]
    pub(super) struct Sampler {
        /// The [`session`] it was started in: shown again, it starts anew.
        session: u32,
        last: Instant,
        /// The last frames' times, milliseconds, oldest first.
        times: VecDeque<f32>,
        /// The times of the last [`LOWS_OVER_MS`] of frames, oldest first,
        /// and their sum.
        minute: VecDeque<f32>,
        minute_ms: f32,
        refreshed: Option<Instant>,
        /// The presents' count at the last refreshes, oldest first.
        presents: VecDeque<(Instant, u64)>,
        /// The widest the panel was made while it shows (reset when switching
        /// between Medium and Full so Medium does not stay widened to Full's width).
        columns: u16,
        last_size: Size,
    }

    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

    pub(super) fn lock() -> MutexGuard<'static, Option<Sampler>> {
        SAMPLER.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One of the title's frames reached the host's present (on either
    /// path).
    pub(crate) fn frame() {
        super::poll_key();
        let size = Size::of(toggles());
        if size == Size::Off {
            return;
        }
        if size == Size::Small {
            // (The small panel is painted: its record is `painted`'s.)
            super::super::painted::frame(PRESENTS.load(Ordering::Relaxed));
            return;
        }
        let mut held = lock();
        let t = TOGGLES.load(Ordering::Acquire);
        let active_size = Size::of(t);
        if !matches!(active_size, Size::Medium | Size::Full) {
            return;
        }
        let base_cols = if active_size == Size::Full { COLUMNS_FULL } else { COLUMNS_MEDIUM };
        let now = Instant::now();
        if held.as_ref().is_none_or(|s| s.session != session(t)) {
            *held = Some(Sampler {
                session: session(t),
                last: now,
                times: VecDeque::with_capacity(graph(COLUMNS_FULL) + 1),
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: None,
                presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
                columns: base_cols,
                last_size: active_size,
            });
        }
        let s = held.as_mut().expect("made above");
        let size_changed = s.last_size != active_size;
        if size_changed {
            s.last_size = active_size;
            s.columns = base_cols;
        }
        if s.refreshed.is_some() {
            let ms = now.duration_since(s.last).as_secs_f32() * 1000.0;
            s.times.push_back(ms);
            while s.times.len() > graph(COLUMNS_FULL) {
                s.times.pop_front();
            }
            s.minute.push_back(ms);
            s.minute_ms += ms;
            while s.minute.len() > 1 && s.minute_ms - s.minute[0] >= LOWS_OVER_MS {
                s.minute_ms -= s.minute.pop_front().unwrap_or(0.0);
            }
        }
        s.last = now;
        if !size_changed && s.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        s.refreshed = Some(now);
        s.presents.push_back((now, PRESENTS.load(Ordering::Relaxed)));
        if s.presents.len() > PRESENT_SAMPLES {
            s.presents.pop_front();
        }
        if crate::perf_flags::overlay_off_present() {
            // Made on the overlay's thread from a copy of the figures; shown
            // unless the panel was put away or shown anew meanwhile.
            let figures = s.clone();
            drop(held);
            super::super::off_present(move || {
                let panel = figures.panel_for(active_size).fit(figures.columns);
                {
                    let mut held = lock();
                    let t = TOGGLES.load(Ordering::Acquire);
                    match held.as_mut() {
                        Some(s) if Size::of(t) == active_size && s.session == figures.session => {
                            s.columns = s.columns.max(panel.columns);
                        }
                        _ => return,
                    }
                }
                super::super::show_in_corner(panel);
            });
            return;
        }
        let panel = s.panel_for(active_size).fit(s.columns);
        s.columns = panel.columns;
        super::super::show_in_corner(panel);
    }

    fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
        Span {
            column,
            text: text.into(),
            tone,
        }
    }

    /// A span that ends at the panel's right edge (`cols`).
    fn right_at(cols: u16, text: impl Into<String>, tone: Tone) -> Span {
        let text = text.into();
        span(cols.saturating_sub(larp_core::i18n::display_width(&text) as u16), text, tone)
    }

    /// A row of a label at the left and its value at the right (`cols`).
    fn line_at(cols: u16, label: &str, value: impl Into<String>, tone: Tone) -> Row {
        Row {
            band: Band::Plain,
            spans: vec![span(0, label, Tone::Dim), right_at(cols, value, tone)],
        }
    }

    fn rule_row() -> Row {
        Row { band: Band::Rule, spans: Vec::new() }
    }

    /// A frame time as the rate it makes and itself, in the columns every
    /// such row shares: "<rate> fps  <time> ms", the time with a decimal
    /// under 100 ms.
    fn rate_and_time(ms: f32) -> String {
        let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
        format!("{:>3.0} fps {time:>6} ms", 1000.0 / ms.max(0.001))
    }

    fn gb(bytes: u64) -> f64 {
        bytes as f64 / f64::from(1u32 << 30)
    }

    /// A size as the pools' rows give it: GB with a decimal from 1 GB on,
    /// else MB.
    fn size(bytes: u64) -> String {
        if bytes >= 1 << 30 { format!("{:.1} GB", gb(bytes)) } else { format!("{} MB", bytes >> 20) }
    }

    /// A pool's colour, distinct from the others' on the panel's dark
    /// ground.
    fn colour(pool: Pool) -> [u8; 3] {
        match pool {
            Pool::Streamed => [86, 156, 255],
            Pool::Textures => [255, 146, 72],
            Pool::Copies => [96, 206, 124],
            Pool::FedHeap => [236, 206, 76],
            Pool::Geometry => [184, 124, 255],
            Pool::RayTracing => [255, 98, 124],
            Pool::Bind => [80, 214, 214],
            Pool::FrameGen => [244, 124, 206],
            Pool::Sharpen => [140, 232, 176],
            Pool::Upload => [168, 196, 92],
            Pool::ReadBack => [204, 164, 126],
            Pool::Diagnostics => [164, 164, 196],
            Pool::AliasPool => [226, 232, 120],
        }
    }

    /// The rate frame generation presents at, in the head.
    const GENERATED: [u8; 3] = [132, 204, 148];

    /// The free space of the layer's heaps, what is under [`ROW_LEAST`]
    /// together, and the card's memory no pool names.
    const FREE: [u8; 3] = [112, 132, 162];
    const OTHER: [u8; 3] = [136, 140, 150];
    const UNNAMED: [u8; 3] = [84, 92, 110];

    /// A pool with less than this on the card has no row of its own.
    const ROW_LEAST: u64 = 64 << 20;

    /// The card's memory by the layer's pools, under the `VRAM` row: a bar
    /// of the pools and the free space of the layer's heaps stacked,
    /// largest first, and the memory no pool names after them, on a scale
    /// whose whole width is the larger of `budget` and `used` (or of what
    /// the pools hold), with a mark at the budget; then, largest first, a
    /// row for each of these of [`ROW_LEAST`] or more, its name in its
    /// colour and its size, with a bar of its share of the same scale
    /// under it; the smaller ones, whatever they are, in one row.
    fn memory(rows: &mut Vec<Row>, cols: u16, budget: u64, used: u64, max_rows: Option<usize>) {
        let a = crate::hostmem::now();
        let mut parts: Vec<(&str, u64, [u8; 3])> =
            a.largest(Place::Card).into_iter().map(|(p, bytes)| (p.name(), bytes, colour(p))).collect();
        if a.free[Place::Card as usize] > 0 {
            parts.push((larp_core::i18n::text("perf.heaps_free"), a.free[Place::Card as usize], FREE));
        }
        parts.sort_by_key(|&(_, bytes, _)| std::cmp::Reverse(bytes));
        let named = a.total(Place::Card);
        let unnamed = used.saturating_sub(named);
        let scale = budget.max(used).max(named).max(1);
        let share = |bytes: u64| (u128::from(bytes) * u128::from(u16::MAX) / u128::from(scale)) as u16;
        let meter = |parts: Vec<(u16, [u8; 3])>, mark: Option<u16>, thick: u8| Row {
            band: Band::Meter { parts, mark, thick },
            spans: Vec::new(),
        };
        let stacked = parts.iter().map(|&(_, bytes, c)| (share(bytes), c)).chain([(share(unnamed), UNNAMED)]).collect();
        rows.push(meter(stacked, Some(share(budget)), 4));
        if unnamed > 0 {
            let at = parts.iter().position(|p| p.1 < unnamed).unwrap_or(parts.len());
            parts.insert(at, (larp_core::i18n::text("perf.unnamed_vram"), unnamed, UNNAMED));
        }
        let mut small: u64 = parts.iter().filter(|p| p.1 < ROW_LEAST).map(|p| p.1).sum();
        parts.retain(|p| p.1 >= ROW_LEAST);
        if let Some(cap) = max_rows
            && parts.len() > cap
        {
            for &(_, b, _) in &parts[cap..] {
                small += b;
            }
            parts.truncate(cap);
        }
        if small > 0 {
            parts.push((larp_core::i18n::text("perf.smaller_pools"), small, OTHER));
        }
        for (name, bytes, c) in parts {
            // The remainder's name in the panel's dim tone: its colour is
            // dimmer, as its bar's place is.
            let tone = if c == UNNAMED { Tone::Dim } else { Tone::Rgb(c) };
            let spans = vec![span(0, name, tone), right_at(cols, size(bytes), Tone::Text)];
            rows.push(Row { band: Band::Plain, spans });
            rows.push(meter(vec![(share(bytes), c)], None, 2));
        }
    }

    fn active_flags_summary() -> &'static str {
        static FLAGS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        FLAGS.get_or_init(|| {
            let mut tags: Vec<&'static str> = Vec::new();
            if crate::rt_omm_bake::active() {
                tags.push("OMM");
            }
            let env_on = |k: &str| matches!(std::env::var(k).as_deref(), Ok("1" | "true" | "on" | "always"));
            if env_on("LARP_TEXTURE_PAGE_DECOMMIT") {
                tags.push("DECOM");
            }
            if std::env::var("LARP_HOST_FLOAT").as_deref() != Ok("0") {
                tags.push("HF");
            }
            if std::env::var("LARP_NATIVE_BIT_OPS").as_deref() != Ok("0") {
                tags.push("BIT");
            }
            if std::env::var("LARP_LDS_BATCH").as_deref() != Ok("0") {
                tags.push("LDS");
            }
            if std::env::var("LARP_CSE_LOCAL").as_deref() != Ok("0") {
                tags.push("CSE");
            }
            if tags.is_empty() { "-".to_owned() } else { tags.join(" ") }
        })
    }

    fn mip_eviction_label() -> &'static str {
        static LABEL: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
        *LABEL.get_or_init(|| {
            if larp_core::switch::on("LARP_KEPT_ORDER") { "Title" } else { "LRU" }
        })
    }

    fn upscaler_label(each: u32, fg_name: &str) -> String {
        let rr = crate::dlss::ray_reconstruction_wanted();
        let mut parts: Vec<String> = Vec::new();
        if each > 1 && !fg_name.is_empty() {
            parts.push(format!("{fg_name} {each}x FG"));
        } else if crate::dlss::model_folder().is_some() {
            parts.push("DLSS".to_owned());
        } else {
            parts.push("Native".to_owned());
        }
        if rr {
            parts.push("RR".to_owned());
        }
        parts.join(" + ")
    }

    impl Sampler {
        pub(super) fn panel_for(&self, mode: Size) -> Panel {
            let full = mode == Size::Full;
            let cols = if full { COLUMNS_FULL } else { COLUMNS_MEDIUM };
            let right = |text: String, tone: Tone| right_at(cols, text, tone);
            let line = |label: &str, value: String, tone: Tone| line_at(cols, label, value, tone);

            // The title's frames: the last second's rate, large, and its
            // frame time; after the rate, in brackets, what the swap chain
            // was given while frame generation runs.
            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.times.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            let (each, fg_name, _, streamline) = super::generation();
            let shown = if streamline {
                (each > 1 && n > 0).then(|| f64::from(n) * 1000.0 / f64::from(sum) * f64::from(each))
            } else {
                match (self.presents.front(), self.presents.back()) {
                    (Some(&(t0, c0)), Some(&(t1, c1))) if each > 0 && t1 > t0 => {
                        Some((c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64())
                    }
                    _ => None,
                }
            };
            let graph_limit = graph(cols);
            let graph_slice_start = self.times.len().saturating_sub(graph_limit);
            let longest = self.times.iter().skip(graph_slice_start).copied().fold(0.0f32, f32::max);
            let mut head = Vec::new();
            if n > 0 {
                let rate = format!("{:.0}", n as f32 * 1000.0 / sum);
                let mut after = rate.chars().count() as u16 * 2 + 1;
                head.push(span(0, rate, Tone::Heading));
                if let Some(shown) = shown {
                    let shown = format!("({shown:.0})");
                    let width = shown.chars().count() as u16;
                    head.push(span(after, shown, Tone::Rgb(GENERATED)));
                    after += width + 1;
                }
                head.push(span(after, "fps", Tone::Dim));
                head.push(right(format!("{:.1} ms", sum / n as f32), Tone::Value));
            } else {
                head.push(span(0, "-", Tone::Dim));
                head.push(span(3, "fps", Tone::Dim));
            }
            let mut rows = vec![Row { band: Band::Head, spans: head }];
            let mut sorted: Vec<f32> = self.times.iter().skip(graph_slice_start).copied().collect();
            sorted.sort_by(f32::total_cmp);
            let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
            let top = longest.max(1000.0 / 30.0);
            let bars = self
                .times
                .iter()
                .skip(graph_slice_start)
                .map(|&ms| {
                    let tone = if ms > 1.5 * median { Tone::Fixed } else { Tone::Value };
                    ((ms / top * 255.0).clamp(0.0, 255.0) as u8, tone)
                })
                .collect();
            rows.push(Row { band: Band::Bars(bars), spans: Vec::new() });

            if full && n > 0 {
                let avg = sum / n as f32;
                rows.push(line("Med / Avg", format!("{median:.1} / {avg:.1} ms"), Tone::Value));
            }
            if let Some([one, tenth, longest]) = super::frame_lows(self.minute.iter().copied()) {
                rows.push(line(larp_core::i18n::text("perf.1pct_low"), rate_and_time(one), Tone::Value));
                rows.push(line(larp_core::i18n::text("perf.01pct_low"), rate_and_time(tenth), Tone::Value));
                rows.push(line(larp_core::i18n::text("perf.longest"), rate_and_time(longest), Tone::Dim));
            } else {
                for key in ["perf.1pct_low", "perf.01pct_low", "perf.longest"] {
                    rows.push(line(larp_core::i18n::text(key), "-".to_owned(), Tone::Dim));
                }
            }

            let [busy, copied, cpu_prep, gpu_wait] = [&BUSY, &COPIED, &CPU_PREP_MS, &GPU_WAIT_MS]
                .map(|v| f32::from_bits(v.load(Ordering::Relaxed)));
            if !copied.is_nan() {
                let busy_txt = if busy.is_nan() { "-".to_owned() } else { format!("{busy:.0}%") };
                if full {
                    let bound = if !busy.is_nan() && busy >= 95.0 {
                        "GPU"
                    } else if !busy.is_nan() && busy < 85.0 {
                        "CPU"
                    } else {
                        "BAL"
                    };
                    let prep_txt = if cpu_prep.is_nan() { "-".to_owned() } else { format!("{cpu_prep:.1}") };
                    let wait_txt = if gpu_wait.is_nan() { "-".to_owned() } else { format!("{gpu_wait:.1}") };
                    rows.push(line(
                        "GPU / Copy",
                        format!("{busy_txt} ({bound}) {copied:.1} MB/f"),
                        Tone::Value,
                    ));
                    rows.push(line("CPU / GPU wait", format!("{prep_txt} / {wait_txt} ms"), Tone::Value));
                    let draws = DRAWS_PER_FRAME.load(Ordering::Relaxed);
                    let dropped = DROPPED_PER_FRAME.load(Ordering::Relaxed);
                    let indirect = INDIRECT_PER_FRAME.load(Ordering::Relaxed);
                    let draw_tone = if dropped > 0 { Tone::Fixed } else { Tone::Value };
                    rows.push(line(
                        "Draws / Indir",
                        format!("{draws} / {indirect} ({dropped} drop)"),
                        draw_tone,
                    ));
                } else {
                    rows.push(line("GPU", format!("{busy_txt}  {copied:.0} MB/frame"), Tone::Value));
                }
            }
            if full {
                rows.push(line("Upscaler", upscaler_label(each, fg_name), Tone::Rgb(GENERATED)));
                rows.push(rule_row());
            }

            // Memory & VRAM section
            let proc_commit = crate::host::private_bytes();
            if full {
                let free_commit = crate::host::last_commit_headroom_bytes();
                let hard_p = crate::host::in_commit_pressure();
                let soft_p = crate::host::in_soft_commit_pressure();
                let commit_tone = if hard_p || soft_p { Tone::Fixed } else { Tone::Value };
                let tag = if hard_p {
                    " [LOW]"
                } else if soft_p {
                    " [SOFT]"
                } else {
                    ""
                };
                let free_str = if free_commit > 0 {
                    format!("{:.1} GB free{tag}", gb(free_commit))
                } else {
                    format!("sampling{tag}")
                };
                rows.push(line("Commit", format!("{:.1} GB ({free_str})", gb(proc_commit)), commit_tone));
                let (arena_comm, tex_decom) = crate::pager::arena_commit_stats();
                rows.push(line(
                    "Arena / Decom",
                    format!("{} / {}", size(arena_comm), size(tex_decom)),
                    Tone::Text,
                ));
            } else {
                rows.push(line("Commit", format!("{:.1} GB", gb(proc_commit)), Tone::Value));
            }

            if let Some(g) = crate::host::host().and_then(|h| h.video_memory_groups()) {
                let over = |group: [u64; 4]| if group[1] > group[0] { Tone::Fixed } else { Tone::Value };
                let target = crate::cardmem::figures().map_or(g[0][0], |f| f.target());
                rows.push(line(
                    "VRAM",
                    format!("{:.1} / {:.1} / {:.1} GB", gb(g[0][1]), gb(target), gb(g[0][0])),
                    over(g[0]),
                ));
                memory(&mut rows, cols, g[0][0], g[0][1], if full { Some(5) } else { None });
                if full || g[1][1] >= 1 << 29 {
                    let shared_tone = if g[1][1] > g[1][0] || (full && g[1][1] >= 4u64 << 30) {
                        Tone::Fixed
                    } else {
                        Tone::Value
                    };
                    rows.push(line(
                        if full { "PCIe Shared" } else { larp_core::i18n::text("perf.shared") },
                        format!("{:.1} / {:.1} GB", gb(g[1][1]), gb(g[1][0])),
                        shared_tone,
                    ));
                }
            }

            if full {
                let queued_mips = crate::mips::queued_count();
                let refusals = crate::pager::budget_refusals();
                let stage = crate::cardmem::pressure_stage();
                let mip_tone = if refusals > 0 || stage > 0 { Tone::Fixed } else { Tone::Text };
                rows.push(line(
                    "Mips / Pager",
                    format!("{} q:{queued_mips} ref:{refusals} p:{stage}", mip_eviction_label()),
                    mip_tone,
                ));
                rows.push(rule_row());
                // RT / OMM section
                let (bk, ch, fail, rdy) = crate::rt_omm_bake::overlay_counts();
                let omm_txt = if crate::rt_omm_bake::active() {
                    format!("ON {bk}bk {ch}ch {rdy}rdy")
                } else {
                    "OFF".to_owned()
                };
                let omm_tone = if fail > 0 { Tone::Fixed } else if crate::rt_omm_bake::active() { Tone::Now } else { Tone::Dim };
                rows.push(line("RT HW OMM", omm_txt, omm_tone));
            }

            let [made, loaded, making, waiting] = crate::pipeline::host_counts();
            if full {
                let (hits, misses) = crate::shader_cache::counts();
                rows.push(line(
                    "Pipelines",
                    format!("{} ({hits}h/{misses}m)", made + loaded),
                    Tone::Value,
                ));
            } else {
                rows.push(line(larp_core::i18n::text("perf.pipelines"), format!("{}", made + loaded), Tone::Value));
            }
            if waiting > 0 {
                let queued = waiting.saturating_sub(making);
                rows.push(line(
                    larp_core::i18n::text("perf.compiling"),
                    larp_core::i18n::format("perf.compiling_detail", &[&making, &queued]),
                    Tone::Fixed,
                ));
            }
            if full {
                rows.push(line("Build", crate::host::build_name().to_owned(), Tone::Dim));
                rows.push(line("Flags", active_flags_summary().to_owned(), Tone::Dim));
            }
            Panel { columns: cols, rows }
        }
    }
}

#[cfg(test)]
mod size_tests {
    use super::{Size, parse_env_size, session};

    #[test]
    fn f9_cycles_four_states_off_small_medium_full() {
        assert_eq!(Size::of(0), Size::Off);
        assert_eq!(Size::of(1), Size::Small);
        assert_eq!(Size::of(2), Size::Medium);
        assert_eq!(Size::of(3), Size::Full);
        assert_eq!(Size::of(4), Size::Off);
        assert_eq!(session(0), 0);
        assert_eq!(session(3), 0);
        assert_eq!(session(4), 1);
    }

    #[test]
    fn perf_overlay_env_parses_full_and_dev() {
        assert_eq!(parse_env_size(""), Size::Off);
        assert_eq!(parse_env_size("0"), Size::Off);
        assert_eq!(parse_env_size("mini"), Size::Small);
        assert_eq!(parse_env_size("1"), Size::Medium);
        assert_eq!(parse_env_size("medium"), Size::Medium);
        assert_eq!(parse_env_size("full"), Size::Full);
        assert_eq!(parse_env_size("dev"), Size::Full);
        assert_eq!(parse_env_size("3"), Size::Full);
    }
}
