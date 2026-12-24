//! Even pacing of the pictures frame generation shows (`LARP_FG_EVEN=1`,
//! off by default).
//!
//! The pacer ([`super::pacer`]) shows a set (the generated pictures of one of
//! the title's frames, then that frame's own) the moment the card has made it,
//! and lets the rest of the set before go. The title's frames do not take one
//! time each, so the pictures come as unevenly as they do: at 4x in a fast
//! drive about one set in twenty was cut short, two pictures going out nearly
//! together where it was.
//!
//! With this on a set is not shown at once but on a slowly moving clock
//! ([`Clock`]). The clock keeps each set back a little ([`Clock::reserve`]),
//! by how uneven the frames have lately been and never more than [`MOST`] on
//! purpose, so that a frame that comes late is still in time; and where the
//! next set comes early, what is left of this one moves closer together
//! ([`Clock::next_made`]) and nothing is let go.
//!
//! The price is delay: every picture is seen as much later as its set was kept
//! back. That is counted and said every five seconds ([`Clock::line`]).
//!
//! A frame of the title that finds three sets unshown still ends the first of
//! them early (`super::present`), as without this: another set of pictures
//! would cost card memory. The clock then keeps nothing back for a while
//! ([`Clock::cut_short`]).

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::Shown;

/// The most a set is kept back on purpose. In a model of frame times as
/// uneven as the logged drives', 8 ms made the longest gaps little shorter and
/// added 3 ms more delay.
const MOST: Duration = Duration::from_millis(4);
/// Longer than this from one set to the next is a hitch or a load: the clock
/// starts again behind it.
const LONG: Duration = Duration::from_millis(250);
/// For how many sets nothing is kept back after one was cut short.
const QUIET: u32 = 240;

/// `LARP_FG_EVEN`, read once.
pub(super) fn asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::on("LARP_FG_EVEN");
        if on {
            tracing::info!(
                "frame generation: even pacing on (LARP_FG_EVEN): sets of pictures are kept back on purpose by up to {} ms while \
                 the title's frames are uneven, and wait longer where they come early, so every picture is seen that much later; \
                 the delay is said every 5 s",
                MOST.as_millis()
            );
        }
        on
    })
}

/// When the sets are shown.
#[derive(Default)]
pub(super) struct Clock {
    /// When the card made the last set, the time from one set to the next
    /// lately, and how far single ones lie from that.
    made: Option<Instant>,
    usual: Option<Duration>,
    uneven: Duration,
    /// When the set after the last one put on the clock is due, and the time
    /// between that one's pictures.
    next: Option<Instant>,
    step: Duration,
    /// The least time between them, however early the next set comes.
    least: Duration,
    /// Sets left for which nothing is kept back.
    quiet: u32,
    /// Since the last line: sets, how long they waited in all and at most,
    /// sets moved together, sets cut short.
    sets: u32,
    waited: Duration,
    longest: Duration,
    together: u32,
    cut: u32,
}

impl Clock {
    /// The card made a set, the one after the last told, by `at`.
    pub(super) fn made(&mut self, at: Instant) {
        let Some(before) = self.made.replace(at) else { return };
        let step = at.saturating_duration_since(before);
        if step > LONG {
            self.next = None;
            return;
        }
        let Some(usual) = self.usual else {
            self.usual = Some(step.max(Duration::from_millis(4)));
            return;
        };
        // One long or short frame counts as half off the usual at most.
        let step = step.clamp((usual / 2).max(Duration::from_millis(4)), (usual * 3 / 2).max(Duration::from_millis(6)));
        self.uneven = (self.uneven * 7 + step.abs_diff(usual)) / 8;
        self.usual = Some((usual * 7 + step) / 8);
    }

    /// The usual time from one set to the next.
    fn usual(&self) -> Duration {
        self.usual.unwrap_or(Duration::from_micros(33_333))
    }

    /// How long a set is kept back on purpose now.
    fn reserve(&self) -> Duration {
        if self.quiet > 0 { Duration::ZERO } else { (self.uneven * 2).min(MOST).min(self.usual() / 4) }
    }

    /// Puts a set of `each` generated pictures and the title's own, made at
    /// `made`, on the clock: when each of them is due.
    pub(super) fn start(&mut self, made: Instant, each: u32) -> VecDeque<(Instant, Shown)> {
        let usual = self.usual();
        let reserve = self.reserve();
        self.quiet = self.quiet.saturating_sub(1);
        let due = self.next.map_or(made, |next| next.max(made));
        let wait = due - made;
        self.sets += 1;
        self.waited += wait;
        self.longest = self.longest.max(wait);
        // A third of what the wait is off is made good over this set.
        let whole =
            if wait < reserve { usual + (reserve - wait) / 3 } else { usual.saturating_sub((wait - reserve) / 3) };
        let whole = whole.clamp(usual * 3 / 4, usual * 5 / 4);
        self.step = whole / (each.max(1) + 1);
        self.least = self.step / 2;
        self.next = Some(due + whole);
        let mut waiting: VecDeque<_> = (0..each).map(|k| (due + self.step * k, Shown::Generated(k as usize))).collect();
        waiting.push_back((due + self.step * each, Shown::Kept));
        waiting
    }

    /// The set after the one being shown was made at `made`: if it would wait
    /// longer than the clock allows, what is `waiting` of this one moves
    /// closer together, to half its spacing at the least, and none is let go.
    /// `behind`: yet another set is under way, so it is not to wait at all.
    /// Asked again with nothing changed it changes nothing.
    pub(super) fn next_made(&mut self, made: Instant, behind: bool, waiting: &mut VecDeque<(Instant, Shown)>) {
        let (Some(next), Some(&(first, _))) = (self.next, waiting.front()) else { return };
        let most = if behind {
            Duration::ZERO
        } else {
            (self.reserve() * 2 + Duration::from_millis(4)).min(self.usual() * 3 / 4)
        };
        let left = waiting.len() as u32;
        // From the picture shown last (or due when the set began).
        let from = first.checked_sub(self.step).unwrap_or(first);
        let end = (made + most).max(from + self.least * (left + 1));
        // (A tenth of a millisecond is not worth moving pictures for.)
        if end + Duration::from_micros(100) >= next {
            return;
        }
        self.step = (end - from) / (left + 1);
        for (k, picture) in waiting.iter_mut().enumerate() {
            picture.0 = from + self.step * (k as u32 + 1);
        }
        self.next = Some(end);
        self.together += 1;
    }

    /// The title came round with three sets unshown and the first was cut
    /// short: nothing is kept back for the next [`QUIET`] sets.
    pub(super) fn cut_short(&mut self) {
        self.quiet = QUIET;
        self.next = None;
        self.cut += 1;
    }

    /// Everything waiting was shown or let go: the next set starts the clock.
    pub(super) fn restart(&mut self) {
        self.made = None;
        self.next = None;
    }

    /// What the clock did since the last line. `pictures`: the sets of
    /// textures frame generation has made.
    pub(super) fn line(&mut self, pictures: usize) -> Option<String> {
        let (sets, waited, longest, together, cut) = (
            std::mem::take(&mut self.sets),
            std::mem::take(&mut self.waited),
            std::mem::take(&mut self.longest),
            std::mem::take(&mut self.together),
            std::mem::take(&mut self.cut),
        );
        if sets == 0 {
            return None;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        Some(format!(
            "frame generation, even pacing: adds {:.1} ms of delay (the mean of {sets} sets; longest {:.1}); {together} sets moved \
             closer together, {cut} cut short; {pictures} sets of textures",
            ms(waited / sets),
            ms(longest)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: f64) -> Duration {
        Duration::from_secs_f64(n / 1e3)
    }

    /// Frame times as uneven as a logged fast drive's: from one to the next
    /// 4.4-4.9 ms at the median, 14-16 at the 95th percentile.
    fn drive(frames: usize) -> Vec<Duration> {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..frames)
            .map(|_| {
                // Twelve even ones less six: near enough a normal one.
                let normal = (0..12).map(|_| next()).sum::<f64>() - 6.0;
                let long = if next() < 0.04 { 8.0 + 14.0 * next() } else { 0.0 };
                ms((47.5 + 4.4 * normal + long).max(12.0))
            })
            .collect()
    }

    struct Seen {
        gaps: Vec<f64>,
        pictures: usize,
        clock: Clock,
        waited: Duration,
    }

    impl Seen {
        fn share(&self, share: f64) -> f64 {
            let mut gaps = self.gaps.clone();
            gaps.sort_by(f64::total_cmp);
            gaps[((gaps.len() - 1) as f64 * share) as usize]
        }
    }

    fn gaps(shown: &[Instant]) -> Vec<f64> {
        shown.windows(2).map(|w| w[1].duration_since(w[0]).as_secs_f64() * 1e3).collect()
    }

    /// Sets made after `steps`, shown on the clock.
    fn even(steps: &[Duration], each: u32) -> Seen {
        let mut clock = Clock::default();
        let mut made = Instant::now();
        let mut shown = Vec::new();
        let mut waited = Duration::ZERO;
        clock.made(made);
        for step in steps {
            let mut waiting = clock.start(made, each);
            waited += waiting[0].0 - made;
            let next = made + *step;
            while waiting.front().is_some_and(|p| p.0 <= next) {
                shown.push(waiting.pop_front().unwrap().0);
            }
            clock.made(next);
            clock.next_made(next, false, &mut waiting);
            // Moved pictures are shown at once where their time has passed.
            shown.extend(waiting.iter().map(|p| p.0.max(next)));
            made = next;
        }
        Seen { gaps: gaps(&shown), pictures: shown.len(), waited: waited / steps.len() as u32, clock }
    }

    /// The same, shown as without the switch.
    fn at_once(steps: &[Duration], each: u32) -> Seen {
        let mut made = Instant::now();
        let (mut interval, mut before) = (ms(33.333), None);
        let mut shown = Vec::new();
        for step in steps {
            interval = super::super::smooth_gpu_interval(interval, before.replace(made), made);
            shown.push(made);
            let next = made + *step;
            for (due, _) in super::super::build_frame_schedule(made, interval, each) {
                // The next set is there: the title's own at once, the rest let go.
                shown.push(due.min(next));
                if due >= next {
                    break;
                }
            }
            made = next;
        }
        Seen { gaps: gaps(&shown), pictures: shown.len(), waited: Duration::ZERO, clock: Clock::default() }
    }

    #[test]
    fn uneven_frames_are_shown_more_evenly_and_none_is_let_go() {
        let steps = drive(3600);
        for each in [3, 1] {
            let (before, after) = (at_once(&steps, each), even(&steps, each));
            println!(
                "{}x at once: median {:.1} ms, 95% {:.1}, 99% {:.1}, shortest {:.1}; on the clock: {:.1}, {:.1}, {:.1}, {:.1}, {:.1} ms later",
                each + 1,
                before.share(0.5),
                before.share(0.95),
                before.share(0.99),
                before.share(0.0),
                after.share(0.5),
                after.share(0.95),
                after.share(0.99),
                after.share(0.0),
                after.waited.as_secs_f64() * 1e3
            );
            assert_eq!(after.pictures, steps.len() * (each as usize + 1), "every picture is shown");
            assert!(after.share(0.95) < before.share(0.95));
            assert!(after.share(0.99) < before.share(0.99) - 1.0);
            assert!(after.share(0.0) > 2.0, "no two pictures nearly together");
            assert!(after.waited < ms(9.0), "{:?}", after.waited);
        }
    }

    #[test]
    fn frames_of_one_length_are_not_kept_back() {
        let seen = even(&vec![ms(40.0); 600], 3);
        assert!(seen.waited < ms(0.5), "{:?}", seen.waited);
        // (The first set goes by a guess: the usual time is not known yet.)
        let odd: Vec<_> = seen.gaps.iter().enumerate().filter(|(_, g)| (*g - 10.0).abs() > 0.2).collect();
        assert!(odd.iter().all(|(at, _)| *at < 4), "{odd:?}");
    }

    #[test]
    fn the_wait_stays_bounded_when_the_frame_rate_jumps() {
        let steps: Vec<_> =
            [(200, 25.0), (200, 50.0), (200, 22.0)].iter().flat_map(|&(n, step)| vec![ms(step); n]).collect();
        let mut seen = even(&steps, 3);
        assert_eq!(seen.pictures, 2400);
        assert!(seen.clock.longest < ms(25.0), "{:?}", seen.clock.longest);
        let line = seen.clock.line(3).unwrap();
        println!("{line}");
        assert!(line.contains("(the mean of 600 sets; longest"));
        assert!(seen.clock.line(3).is_none(), "each line has its own sets");
    }

    #[test]
    fn a_late_set_starts_at_once_and_a_long_stop_starts_the_clock_again() {
        let t = Instant::now();
        let mut clock = Clock::default();
        clock.made(t);
        clock.start(t, 3);
        clock.made(t + ms(120.0));
        assert_eq!(clock.start(t + ms(120.0), 3)[0].0, t + ms(120.0));
        clock.made(t + ms(900.0));
        assert!(clock.next.is_none());
        assert_eq!(clock.start(t + ms(900.0), 1).len(), 2);
    }

    #[test]
    fn a_set_cut_short_ends_the_keeping_back_for_a_while() {
        let t = Instant::now();
        let mut clock = Clock { usual: Some(ms(48.0)), uneven: ms(5.0), ..Clock::default() };
        assert_eq!(clock.reserve(), MOST);
        clock.start(t, 3);
        clock.cut_short();
        assert_eq!(clock.reserve(), Duration::ZERO);
        assert_eq!(clock.start(t + ms(30.0), 3)[0].0, t + ms(30.0), "the next set is shown when it is made");
        for _ in 1..QUIET {
            clock.start(t, 3);
        }
        assert_eq!(clock.reserve(), MOST);
    }

    #[test]
    fn with_yet_another_set_under_way_the_rest_hurries() {
        let t = Instant::now();
        let mut clock = Clock { usual: Some(ms(40.0)), ..Clock::default() };
        let mut waiting = clock.start(t, 3);
        waiting.pop_front();
        clock.next_made(t + ms(2.0), true, &mut waiting);
        let due: Vec<_> = waiting.iter().map(|p| p.0.duration_since(t)).collect();
        assert_eq!(due, [ms(5.0), ms(10.0), ms(15.0)], "half the spacing, no closer");
        assert_eq!(clock.next, Some(t + ms(20.0)));
        assert!(waiting.back().unwrap().1 == Shown::Kept);
        // Asked again, as the pacer does on each turn: nothing moves.
        for n in [2.5, 5.5, 10.5] {
            clock.next_made(t + ms(2.0), true, &mut waiting);
            assert_eq!(clock.next, Some(t + ms(20.0)), "{n}");
            waiting.pop_front();
        }
        assert_eq!(clock.together, 1);
    }
}
