//! The start of the evaluation with made-up queues on WARP, and when its
//! pictures are shown.

use super::*;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_COMMAND_QUEUE_DESC, D3D12CreateDevice, ID3D12CommandQueue, ID3D12Device5,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::Interface;

/// The tests share [`ARMED`].
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn ms(n: f64) -> Duration {
    Duration::from_secs_f64(n / 1e3)
}

/// A graphics queue, frame generation's queue, and their fences.
struct Queues {
    device: ID3D12Device,
    graphics: ID3D12CommandQueue,
    own: ID3D12CommandQueue,
    gates: Gates,
    copies: ID3D12Fence,
    made: ID3D12Fence,
    /// What the graphics queue is behind, for work that takes time.
    work: ID3D12Fence,
    event: HANDLE,
}

impl Queues {
    fn new() -> Queues {
        // SAFETY: plain creation calls.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a DXGI factory");
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().expect("the WARP adapter");
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0, &mut device).expect("a WARP device");
            let device = device.expect("a WARP device");
            let fence = || device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            Queues {
                graphics: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).expect("a queue"),
                own: device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() })
                    .expect("a compute queue"),
                gates: Gates::make(&device).expect("fences"),
                copies: fence(),
                made: fence(),
                work: fence(),
                event: CreateEventW(None, false, false, None).expect("an event"),
                device,
            }
        }
    }

    fn job(&self, value: u64, when: When, latest: f64) -> Job {
        Job {
            value,
            copies: self.copies.clone(),
            gate: self.gates.of(value).clone(),
            made: (self.made.clone(), value),
            when,
            latest: ms(latest),
        }
    }

    /// What `present` does for a set: its copies on the graphics queue, the
    /// start armed, its evaluation on the own queue behind both.
    fn set(&self, job: &Job) -> Arc<Start> {
        // SAFETY: our queues and fences.
        unsafe {
            open_on(|fence, value| self.graphics.Signal(fence, value));
            self.graphics.Signal(&job.copies, job.value).expect("copies");
            let start = armed(job);
            self.own.Wait(&job.copies, job.value).expect("a wait");
            self.own.Wait(&job.gate, job.value).expect("a wait");
            self.own.Signal(&job.made.0, job.made.1).expect("a signal");
            start
        }
    }

    fn reached(&self, fence: &ID3D12Fence, value: u64, within: f64) -> bool {
        // SAFETY: an event of its own.
        let event = unsafe { CreateEventW(None, false, false, None) }.expect("an event");
        reaches(fence, value, Some(Instant::now() + ms(within)), event) == Some(true)
    }

    fn by(start: &Start) -> u8 {
        start.by.load(Relaxed)
    }
}

/// The title sends nothing more after a frame's copies: the evaluation starts
/// at its latest, not before, and nothing stands.
#[test]
fn a_title_that_stops_sending_holds_nothing_up() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    for when in [When::Raster, When::Gap] {
        let value = if when == When::Raster { 1 } else { 2 };
        let job = q.job(value, when, 5.0);
        let start = q.set(&job);
        assert!(!q.reached(&q.made, value, 2.0), "the evaluation waits");
        // (`gap` with no way to tell: the graphics queue looks busy.)
        tend(&job, &start, q.event, || Some((q.work.clone(), 9)), || false);
        assert!(q.reached(&q.made, value, 1000.0));
        assert_eq!(Queues::by(&start), By::Latest as u8);
        let waited = *start.opened.get().unwrap() - *start.copied.get().unwrap();
        assert!(waited >= ms(5.0), "{waited:?}");
        assert!(start.made.get().is_some());
        assert!(held(&ARMED).is_none() && !waits_for_drawing());
    }
}

/// The queue says so itself, behind the copies and what runs ahead of the
/// drawing: not at the processor's time of the submission.
#[test]
fn the_evaluation_starts_where_the_graphics_queue_reaches_the_drawing() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    let job = q.job(1, When::Raster, 2000.0);
    let start = q.set(&job);
    assert!(waits_for_drawing());
    // SAFETY: our queues and fences.
    unsafe {
        // The next frame's compute work, then its drawing, all sent early.
        q.graphics.Wait(&q.work, 1).expect("work");
        drawing_begins(&q.graphics);
        assert!(!waits_for_drawing(), "looked for once a frame");
        assert!(q.reached(&q.copies, 1, 1000.0));
        assert!(!q.reached(&q.made, 1, 20.0), "sent is not reached");
        q.work.Signal(1).expect("the work ends");
    }
    tend(&job, &start, q.event, || None, || false);
    assert!(q.reached(&q.made, 1, 1000.0));
    assert_eq!(Queues::by(&start), By::Drawing as u8);
    // A second list of drawing finds nothing waiting.
    drawing_begins(&q.graphics);
}

/// The drawing is sent and the queue does not come to it in time: the latest
/// start counts, and the queue's own signal behind it changes nothing for the
/// sets after.
#[test]
fn a_signal_that_comes_after_the_latest_start_harms_no_later_set() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    let first = q.job(1, When::Raster, 3.0);
    let start = q.set(&first);
    // SAFETY: our queues and fences.
    unsafe { q.graphics.Wait(&q.work, 1) }.expect("work");
    drawing_begins(&q.graphics);
    tend(&first, &start, q.event, || None, || false);
    assert!(q.reached(&q.made, 1, 1000.0));
    assert_eq!(Queues::by(&start), By::Latest as u8);
    // The next set waits for its own fence, though the first set's signal is
    // still to come.
    let second = q.job(2, When::Raster, 2000.0);
    let start = q.set(&second);
    // SAFETY: our fence.
    unsafe { q.work.Signal(1) }.expect("the work ends");
    assert!(q.reached(&q.copies, 2, 1000.0));
    assert!(!q.reached(&q.made, 2, 10.0));
    drawing_begins(&q.graphics);
    tend(&second, &start, q.event, || None, || false);
    assert_eq!(Queues::by(&start), By::Drawing as u8);
    for (a, b) in [(1, 2), (1, 3), (1, 4), (2, 3), (3, 4)] {
        assert_ne!(q.gates.of(a), q.gates.of(b));
    }
}

/// A resize or frame generation going off in the middle: whoever waits for
/// the evaluation opens it; and the next frame's copies do the same.
#[test]
fn whoever_waits_for_the_evaluation_lets_it_start() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    let job = q.job(1, When::Raster, 2000.0);
    let _start = q.set(&job);
    // SAFETY: our queue and fence.
    open_on(|fence, value| unsafe { q.graphics.Signal(fence, value) });
    assert!(q.reached(&q.made, 1, 1000.0), "with no thread to help");
    let job = q.job(2, When::Raster, 2000.0);
    let start = q.set(&job);
    let _next = q.set(&q.job(3, When::Raster, 2000.0));
    assert!(q.reached(&q.made, 2, 1000.0));
    assert_eq!(Queues::by(&start), By::Other as u8);
    // SAFETY: as above.
    open_on(|fence, value| unsafe { q.graphics.Signal(fence, value) });
    assert!(q.reached(&q.made, 3, 1000.0));
}

/// An evaluation that did not run: its set ends once its copies have run and
/// not before, so nothing they write is let go under them, and the thread
/// that watches the set goes on.
#[test]
fn a_set_without_its_evaluation_ends_behind_its_copies() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    let job = q.job(1, When::Raster, 1.0);
    // SAFETY: our queues and fences.
    unsafe {
        q.graphics.Wait(&q.work, 1).expect("work");
        q.graphics.Signal(&q.copies, 1).expect("copies");
    }
    let start = armed(&job);
    crate::host::end_set(&q.own, (&q.copies, 1), &[(&q.made, 1)]).expect("the end");
    assert!(!q.reached(&q.made, 1, 20.0), "the copies still run");
    // SAFETY: our fence.
    unsafe { q.work.Signal(1) }.expect("the work ends");
    tend(&job, &start, q.event, || None, || false);
    assert!(q.reached(&q.made, 1, 1000.0) && start.made.get().is_some());
}

/// The queue's signal fails (made up): the thread starts the evaluation.
#[test]
fn a_start_the_queue_cannot_signal_comes_at_its_latest() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    let job = q.job(1, When::Raster, 3.0);
    let start = q.set(&job);
    open(By::Drawing, |_, _| Err(windows::core::Error::empty()));
    tend(&job, &start, q.event, || None, || false);
    assert!(q.reached(&q.made, 1, 1000.0));
    assert_eq!(Queues::by(&start), By::Latest as u8);
}

#[test]
fn an_empty_graphics_queue_lets_it_start_and_a_busy_one_does_not() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    let job = q.job(1, When::Gap, 2000.0);
    let start = q.set(&job);
    // SAFETY: our fence.
    unsafe { q.work.Signal(7) }.expect("a signal");
    // More is sent while the first is waited for: only the last value counts.
    let asked = std::cell::Cell::new(0);
    let sent = || {
        asked.set(asked.get() + 1);
        Some((q.work.clone(), if asked.get() == 1 { 6 } else { 7 }))
    };
    tend(&job, &start, q.event, sent, || false);
    assert!(q.reached(&q.made, 1, 1000.0));
    assert_eq!(Queues::by(&start), By::Dry as u8);
    assert!(asked.get() >= 4, "a queue that got more is not empty: {}", asked.get());
}

/// The card is lost while a set waits: the thread goes on to the next.
/// (WARP has one device for the whole process: the others' would be lost too.)
#[test]
#[ignore = "removes WARP's device; run by name, alone"]
fn a_lost_device_ends_the_wait() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    let job = q.job(1, When::Raster, 2000.0);
    let start = Start::default();
    let (send, done) = std::sync::mpsc::channel();
    let event = q.event.0 as usize;
    let (job, start) = (&job, &start);
    std::thread::scope(|s| {
        s.spawn(move || {
            tend(job, start, HANDLE(event as *mut _), || None, || false);
            let _ = send.send(());
        });
        std::thread::sleep(ms(20.0));
        // SAFETY: the test's own device.
        unsafe { q.device.cast::<ID3D12Device5>().expect("a device of version 5").RemoveDevice() };
        assert!(done.recv_timeout(ms(5000.0)).is_ok());
    });
    assert!(start.opened.get().is_none());
}

/// Many frames, the drawing coming early, late or never: every evaluation
/// runs, in order, each behind its own copies.
#[test]
fn a_run_of_frames_starts_every_evaluation_once_and_in_order() {
    let _one = held(&ONE_AT_A_TIME);
    let q = Queues::new();
    for value in 1..=24 {
        // (Where the drawing comes, never the latest start on a slow machine.)
        let job = q.job(value, When::Raster, if value % 3 == 1 { 2000.0 } else { 2.0 });
        let start = q.set(&job);
        match value % 3 {
            0 => {}
            1 => drawing_begins(&q.graphics),
            _ => {
                // SAFETY: our queue and fence.
                unsafe { q.graphics.Wait(&q.work, value) }.expect("work");
                drawing_begins(&q.graphics);
            }
        }
        tend(&job, &start, q.event, || None, || false);
        assert!(q.reached(&q.made, value, 1000.0), "set {value}");
        let by = Queues::by(&start);
        assert_eq!(by, if value % 3 == 1 { By::Drawing as u8 } else { By::Latest as u8 }, "set {value}");
        // SAFETY: our fence.
        unsafe { q.work.Signal(value) }.expect("a signal");
    }
}

fn started(copied: Instant, latest: f64, after: f64, took: f64, by: By) -> Start {
    let start = Start { latest: ms(latest), ..Default::default() };
    start.copied.set(copied).unwrap();
    start.opened.set(copied + ms(after)).unwrap();
    start.made.set(copied + ms(after + took)).unwrap();
    start.note(by);
    start
}

/// The title's frames come evenly and the starts do not: the pictures come as
/// evenly as the frames.
#[test]
fn pictures_stay_as_even_as_the_titles_frames() {
    let mut clock = Clock::new(ms(4.0));
    let begin = Instant::now();
    let mut shown = Vec::new();
    for k in 0..600u32 {
        assert!(clock.holds());
        let copied = begin + ms(33.0) * k;
        let latest = clock.latest(ms(33.0));
        let after = [0.4, 1.1, 2.3, 0.7, 1.9][k as usize % 5];
        let start = started(copied, latest.as_secs_f64() * 1e3, after, 6.0, By::Drawing);
        let at = clock.plan(&start, copied + ms(after + 6.0));
        assert!(at >= *start.made.get().unwrap(), "never shown before it is made");
        shown.push(at);
    }
    let gaps: Vec<f64> = shown.windows(2).skip(5).map(|w| (w[1] - w[0]).as_secs_f64() * 1e3).collect();
    let far = gaps.iter().map(|g| (g - 33.0).abs()).fold(0.0, f64::max);
    assert!(far < 0.1, "{far}");
    // The latest start came down to the starts there are, and a little.
    assert!((clock.hold.as_secs_f64() * 1e3 - 2.6).abs() < 0.05, "{:?}", clock.hold);
    let line = clock.line().unwrap();
    assert!(line.contains("600 sets waited, let go by the next frame's drawing 600"), "{line}");
    assert!(line.contains("; 0 sets late"), "{line}");
    assert!(clock.line().is_none());
}

/// One set whose evaluation took long is late and counted; several in a short
/// while, and the evaluation starts at once for a while.
#[test]
fn late_sets_are_counted_and_too_many_end_it_for_a_while() {
    let mut clock = Clock::new(ms(4.0));
    let begin = Instant::now();
    let mut k = 0;
    let mut one = |clock: &mut Clock, took: f64| {
        let copied = begin + ms(33.0) * k;
        k += 1;
        let start = started(copied, 4.0, 1.0, took, By::Drawing);
        clock.plan(&start, copied + ms(1.0 + took)) - copied
    };
    for _ in 0..50 {
        one(&mut clock, 6.0);
    }
    assert!((one(&mut clock, 14.0).as_secs_f64() * 1e3 - 15.0).abs() < 0.01, "shown as soon as it is made");
    assert_eq!((clock.said.late, clock.said.rests), (1, 0));
    assert!(clock.said.latest > ms(4.9), "{:?}", clock.said.latest);
    assert!(clock.holds());
    // (Longer each time: an even longer one would only move the estimate.)
    for n in 0..12 {
        one(&mut clock, 20.0 + 8.0 * f64::from(n));
    }
    assert_eq!(clock.said.rests, 1);
    assert_eq!((0..REST).filter(|_| clock.holds()).count(), 0);
    assert!(clock.holds(), "tried again");
}

/// The latest start is never more than a quarter of a frame, and rises again
/// where it is what counts.
#[test]
fn the_latest_start_follows_the_starts() {
    let mut clock = Clock::new(ms(4.0));
    assert_eq!(clock.latest(ms(33.0)), ms(4.0));
    assert_eq!(clock.latest(ms(8.0)), ms(2.0));
    let begin = Instant::now();
    clock.hold = ms(1.0);
    for k in 0..100 {
        let start = started(begin + ms(33.0) * k, 1.0, 1.0, 6.0, By::Latest);
        clock.plan(&start, begin + ms(33.0) * k + ms(7.0));
    }
    assert_eq!(clock.hold, ms(4.0));
    for (said, want) in [(None, 4.0), (Some("2.5"), 2.5), (Some("0"), 0.5), (Some("90"), 12.0), (Some("x"), 4.0), (Some("nan"), 4.0)] {
        assert_eq!(parse_latest(said), ms(want), "{said:?}");
    }
}

/// A set the thread did not get to is shown as it is made.
#[test]
fn a_set_nobody_watched_is_shown_at_once() {
    let mut clock = Clock::new(ms(4.0));
    let now = Instant::now();
    assert_eq!(clock.plan(&Start::default(), now), now);
    assert!(clock.line().unwrap().contains("; 1 not watched"));
}
