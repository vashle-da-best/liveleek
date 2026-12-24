//! The sampler over a program that is known: a child of the test, as it
//! stops every thread of the process it runs in.

use super::*;
use larp_core::marks::{Mark, mark};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Condvar, mpsc};
use std::time::Instant;

const FILE: &str = "LARP_SAMPLE_TEST_FILE";
const SECONDS: &str = "LARP_SAMPLE_TEST_SECONDS";
/// How long it is sampled before the sampler is held off in turns.
const FIRST: &str = "LARP_SAMPLE_TEST_FIRST";

#[test]
fn the_time_between_rounds_follows_the_cost() {
    // Cheap: nearer, but no nearer than a millisecond.
    assert_eq!(next_period(20_000, 0.002, 0.001), 10_000);
    assert_eq!(next_period(10_000, 0.0, 0.0), 10_000);
    // At the aim: left alone.
    assert_eq!(next_period(15_000, 0.009, 0.002), 15_000);
    // Twice too dear, by either figure: twice as far apart.
    assert_eq!(next_period(10_000, 0.02, 0.001), 20_000);
    assert_eq!(next_period(10_000, 0.001, 0.02), 20_000);
    // Never further than 20 ms, nor by more than four times at once.
    assert_eq!(next_period(10_000, 0.5, 0.0), 40_000);
    assert_eq!(next_period(150_000, 0.5, 0.0), 200_000);
}

#[test]
fn chains_are_named_once() {
    let mut chains = Chains { hashes: vec![0; CHAINS].into_boxed_slice(), taken: 0 };
    let (a, new) = chains.place(&[1, 2, 3]);
    assert!(new);
    assert_eq!(chains.place(&[1, 2, 3]), (a, false));
    assert!(chains.place(&[1, 2]).1 && chains.place(&[]).1 && chains.place(&[3, 2, 1]).1);
    assert_eq!(chains.taken, 4);
}

#[test]
fn nothing_is_started_without_the_switch() {
    // SAFETY: only read here.
    if std::env::var_os("LARP_SAMPLE").is_some() {
        return;
    }
    let folder = std::env::temp_dir().join(format!("larp-sample-off-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    start(&folder, Sources { frame: || panic!("asked"), groups: || panic!("asked") });
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    std::fs::remove_dir_all(&folder).unwrap();
}

/// A thread at the idle priority, as the driver's background threads are,
/// beside a busy one on the same processor: it gets no turn of its own for a
/// long time, and must not hold up a look.
#[test]
fn an_idle_thread_without_a_processor_is_stopped_at_once() {
    let _alone = crate::alone();
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle};
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask, THREAD_PRIORITY_NORMAL};
    static END: AtomicBool = AtomicBool::new(false);
    let (to, from) = mpsc::channel();
    let threads: Vec<_> = [THREAD_PRIORITY_IDLE, THREAD_PRIORITY_NORMAL]
        .into_iter()
        .map(|priority| {
            let to = to.clone();
            std::thread::spawn(move || {
                let mut handle = std::ptr::null_mut();
                // SAFETY: the thread's own handle, given on as one that lasts.
                unsafe {
                    let me = GetCurrentProcess();
                    DuplicateHandle(me, GetCurrentThread(), me, &mut handle, 0, 0, DUPLICATE_SAME_ACCESS);
                }
                to.send((priority, handle as usize)).unwrap();
                while !END.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            })
        })
        .collect();
    let handles: HashMap<i32, usize> = from.iter().take(2).collect();
    // (From here, not by the threads: on a full machine the idle one might
    // get to it only after the looks have begun, or not at all.)
    for (&priority, &handle) in &handles {
        // SAFETY: handles of ours, open until the end.
        unsafe {
            assert_ne!(SetThreadAffinityMask(handle as HANDLE, 1), 0);
            assert_ne!(SetThreadPriority(handle as HANDLE, priority), 0);
        }
    }
    std::thread::sleep(Duration::from_millis(50));
    // SAFETY: zeroed is a valid CONTEXT.
    let context = Aligned(unsafe { std::mem::zeroed() });
    let mut seen = Seen { context, copy: vec![0; COPY].into_boxed_slice(), len: 0, at: 0, ticks: 0, own: 0 };
    let idle = handles[&THREAD_PRIORITY_IDLE] as HANDLE;
    let mut waits: Vec<Duration> = (0..40)
        .map(|_| {
            let began = Instant::now();
            assert!(stop(idle, 0, &mut seen));
            began.elapsed()
        })
        .collect();
    // SAFETY: as above.
    let after = unsafe { GetThreadPriority(idle) };
    // It has to come to its end, on a machine that is full as well.
    // SAFETY: as above.
    unsafe { SetThreadPriority(idle, THREAD_PRIORITY_NORMAL) };
    END.store(true, Ordering::Relaxed);
    threads.into_iter().for_each(|t| t.join().unwrap());
    // SAFETY: ours, closed once.
    handles.values().for_each(|h| unsafe { _ = CloseHandle(*h as HANDLE) });
    waits.sort_unstable();
    println!("waits: median {:?}, longest {:?}", waits[20], waits[39]);
    assert_eq!(after, THREAD_PRIORITY_IDLE);
    // (With only the ordinary priorities lifted the longest was 95 s.)
    assert!(waits[39] < Duration::from_millis(500), "{waits:?}");
}

/// A thread that never rests, on one processor with another of a higher
/// priority: it gets no turn between two looks, and the sampler says so.
#[test]
fn threads_without_a_processor_are_told() {
    let _alone = crate::alone();
    use std::os::windows::io::AsRawHandle;
    static END: AtomicBool = AtomicBool::new(false);
    let threads = [(); 2].map(|()| {
        std::thread::spawn(|| {
            let mut x = 1;
            while !END.load(Ordering::Relaxed) {
                x = hot_short(hot_long(x));
            }
        })
    });
    for (t, priority) in threads.iter().zip([THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_HIGHEST]) {
        let t = t.as_raw_handle() as HANDLE;
        // SAFETY: a thread of ours.
        unsafe {
            assert_ne!(windows_sys::Win32::System::Threading::SetThreadAffinityMask(t, 1), 0);
            assert_ne!(SetThreadPriority(t, priority), 0);
        }
    }
    let shared = Shared {
        sources: Sources { frame: || 1000, groups: Vec::new },
        chunks: vec![Chunk {
            state: AtomicU8::new(FREE),
            len: AtomicUsize::new(0),
            bytes: std::cell::UnsafeCell::new(vec![0; CHUNK].into_boxed_slice()),
        }],
        inbox: Mutex::default(),
        images: Mutex::default(),
        image_count: AtomicUsize::new(0),
        own: [const { AtomicU32::new(0) }; 2],
        ended: AtomicBool::new(false),
        said: [const { AtomicU64::new(0) }; 7],
    };
    // SAFETY: zeroed is a valid CONTEXT.
    let context = Aligned(unsafe { std::mem::zeroed() });
    let mut s = Sampler {
        shared: &shared,
        out: Out { chunks: &shared.chunks, at: 0, len: 0, began: 0, lost: 0 },
        chains: Chains { hashes: vec![0; CHAINS].into_boxed_slice(), taken: 0 },
        known: Vec::new(),
        images: Vec::new(),
        seen: Seen { context, copy: vec![0; COPY].into_boxed_slice(), len: 0, at: 0, ticks: 0, own: 0 },
        marks_read: 0,
        idled: Idled::default(),
    };
    for (number, t) in threads.iter().enumerate() {
        shared.inbox.lock().unwrap().new.push(Newcomer { number: number as u16, handle: t.as_raw_handle() as usize, end: 0 });
    }
    s.news();
    for _ in 0..300 {
        std::thread::sleep(Duration::from_millis(1));
        s.look(0, counter());
    }
    let looks = s.idled.looks;
    let share = s.idled.take();
    // SAFETY: as above: it has to come to its end.
    unsafe { SetThreadPriority(threads[0].as_raw_handle() as HANDLE, THREAD_PRIORITY_HIGHEST) };
    END.store(true, Ordering::Relaxed);
    threads.into_iter().for_each(|t| t.join().unwrap());
    println!("without a processor: {:.1}% of {looks} looks", share * 100.0);
    assert!(looks > 250 && share > 0.5, "{share} of {looks}");
}

#[test]
fn threads_below_the_ordinary_priority_are_not_counted() {
    let mut u = Idled::default();
    u.add(THREAD_PRIORITY_IDLE, false);
    assert_eq!(u.take(), 0.0);
    (0..4).for_each(|i| u.add(THREAD_PRIORITY_NORMAL, i != 0));
    assert_eq!((u.take(), u.take()), (0.25, 0.0));
}

/// Of samples (the first function or not, cycles run until the next one) the
/// first's share, by the cycles as the reader counts it, and how many samples
/// of equal weight that is worth. A thread that has no processor is seen at
/// one place again and again, which is one sample and not many.
fn share(samples: &[(bool, u64)]) -> (f64, f64) {
    let sum = |f: &dyn Fn(f64) -> f64, all: bool| samples.iter().filter(|s| all || s.0).map(|s| f(s.1 as f64)).sum::<f64>();
    let all = sum(&|w| w, true).max(1.0);
    (sum(&|w| w, false) / all, all * all / sum(&|w| w * w, true).max(1.0))
}

/// Three standard deviations of so many samples, and what the two differ by.
fn room(samples: f64) -> f64 {
    0.02 + 3.0 * (2.0 / 9.0 / samples).sqrt()
}

#[test]
fn a_place_seen_again_without_running_is_one_sample() {
    // Two in three, and then the first for 300 looks without a processor.
    let mut samples: Vec<_> = (0..900).map(|i| (i % 3 != 0, 6_000_000)).collect();
    samples.extend([(true, 60_000); 300]);
    let counted = samples.iter().filter(|s| s.0).count() as f64 / samples.len() as f64;
    assert!((counted - 2.0 / 3.0).abs() > room(samples.len() as f64), "by their number: {counted}");
    let (share, worth) = share(&samples);
    assert!((share - 2.0 / 3.0).abs() < 0.01 && (890.0..930.0).contains(&worth), "{share} {worth}");
}

// ---------------------------------------------------------------- the known program

/// To compare: threads are stopped at their own priority.
pub(super) static NOT_LIFTED: AtomicBool = AtomicBool::new(false);

static BUSY: AtomicU64 = AtomicU64::new(0);

/// Works for `us` by the clock. Each caller has its own copy, by its name.
macro_rules! works {
    ($name:ident) => {
        #[inline(never)]
        fn $name(us: u64) {
            let until = Instant::now() + Duration::from_micros(us);
            let mut x = us + line!() as u64;
            while Instant::now() < until {
                for _ in 0..2000 {
                    x = std::hint::black_box(x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1));
                }
            }
            std::hint::black_box(x);
        }
    };
}
works!(records_a_phase);
works!(renders_the_rest);
works!(updates_the_title);

/// A fixed piece of work, twice as long in the first as in the second.
#[inline(never)]
fn hot_long(x: u64) -> u64 {
    (0..20_000).fold(x, |x, _| std::hint::black_box(x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1)))
}

#[inline(never)]
fn hot_short(x: u64) -> u64 {
    (0..10_000).fold(x, |x, _| std::hint::black_box(x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(3)))
}

fn event() -> usize {
    // SAFETY: a plain event of our own.
    unsafe { windows_sys::Win32::System::Threading::CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) as usize }
}

fn signal(event: usize) {
    // SAFETY: an event of ours.
    unsafe { windows_sys::Win32::System::Threading::SetEvent(event as HANDLE) };
}

fn wait(event: usize) {
    // SAFETY: an event of ours.
    unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(event as HANDLE, u32::MAX) };
}

static GROUPS: Mutex<Vec<(u32, &'static str, usize)>> = Mutex::new(Vec::new());
static FRAMES: AtomicU64 = AtomicU64::new(1000);

fn thread(name: &'static str, group: &'static str, f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            // SAFETY: a plain query.
            GROUPS.lock().unwrap().push((unsafe { GetCurrentThreadId() }, group, 0));
            f();
        })
        .unwrap();
}

/// Waits until it is so, or a panic after a minute.
fn soon(so: impl Fn() -> bool, else_: impl Fn() -> String) {
    let until = Instant::now() + Duration::from_secs(60);
    while !so() {
        assert!(Instant::now() < until, "{}", else_());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Not a test of its own: what [`a_known_program_is_seen_as_it_is`] runs.
#[test]
fn known_program() {
    let Some(file) = std::env::var_os(FILE).map(PathBuf::from) else { return };
    let number = |name: &str| std::env::var(name).ok().and_then(|s| s.parse::<u64>().ok());
    let (seconds, first) = (number(SECONDS).unwrap_or(8), number(FIRST).unwrap_or(2));
    NOT_LIFTED.store(number("LARP_SAMPLE_TEST_NOT_LIFTED").is_some(), Ordering::Relaxed);
    // A frame: the title's thread updates (2 ms), wakes the recording thread
    // (8 ms), which wakes the render thread (3 ms), which wakes the title's.
    // The card has work for 4 ms after each frame and then stands empty.
    let (record, render, title) = (event(), event(), event());
    thread("test title", "main", move || {
        loop {
            wait(title);
            mark(Mark::Frame, FRAMES.fetch_add(1, Ordering::Relaxed) + 1);
            updates_the_title(2000);
            signal(record);
        }
    });
    thread("test recording", "recording", move || {
        loop {
            wait(record);
            records_a_phase(8000);
            signal(render);
        }
    });
    static SENT: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());
    thread("test render", "render", move || {
        loop {
            wait(render);
            mark(Mark::Working, 1);
            renders_the_rest(3000);
            mark(Mark::Working, 0);
            mark(Mark::Present, 0);
            mark(Mark::CardFed, 0);
            *SENT.0.lock().unwrap() += 1;
            SENT.1.notify_one();
            signal(title);
        }
    });
    thread("test card", "", || {
        let mut seen = 0;
        loop {
            let mut sent = SENT.0.lock().unwrap();
            while *sent == seen {
                sent = SENT.1.wait(sent).unwrap();
            }
            seen = *sent;
            drop(sent);
            std::thread::sleep(Duration::from_millis(4));
            mark(Mark::CardEmpty, 0);
        }
    });
    signal(title);
    thread("test spinner", "spinner", || {
        let mut x = 1;
        loop {
            x = hot_short(hot_long(x));
            BUSY.fetch_add(1, Ordering::Relaxed);
        }
    });
    thread("test sleeper", "sleeper", || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    // Threads that begin and end all the time, and hold the locks a stopped
    // thread could hold: the heap's and the loader's.
    let made: &'static AtomicU64 = Box::leak(Box::new(AtomicU64::new(0)));
    let alive: &'static [AtomicU64; 3] = Box::leak(Box::default());
    for _ in 0..2 {
        thread("test maker", "maker", move || {
            loop {
                let some: Vec<_> = (0..4)
                    .map(|i| {
                        std::thread::Builder::new()
                            .name(format!("test short {i}"))
                            .spawn(move || {
                                std::hint::black_box(vec![i as u8; 1 << (10 + i * 4)]);
                                std::thread::sleep(Duration::from_millis(i * 7));
                            })
                            .unwrap()
                    })
                    .collect();
                made.fetch_add(some.len() as u64, Ordering::Relaxed);
                some.into_iter().for_each(|t| t.join().unwrap());
                alive[0].fetch_add(1, Ordering::Relaxed);
            }
        });
    }
    thread("test heap", "heap", move || {
        loop {
            let v: Vec<Box<[u8; 100]>> = (0..100).map(|i| Box::new([i; 100])).collect();
            std::hint::black_box(&v);
            alive[1].fetch_add(1, Ordering::Relaxed);
        }
    });
    thread("test loader", "loader", move || {
        let name: Vec<u16> = "version.dll\0".encode_utf16().collect();
        loop {
            use windows_sys::Win32::Foundation::FreeLibrary;
            use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
            // SAFETY: a system library, loaded and let go.
            unsafe { FreeLibrary(LoadLibraryW(name.as_ptr())) };
            alive[2].fetch_add(1, Ordering::Relaxed);
        }
    });

    let shared = begin(
        &file,
        Sources { frame: || FRAMES.load(Ordering::Relaxed), groups: || GROUPS.lock().unwrap().clone() },
    )
    .unwrap();
    std::thread::sleep(Duration::from_secs(first));
    let [rounds, threads, stopped, own, period, lost, idled] = shared.said.each_ref().map(|v| v.load(Ordering::Relaxed));
    println!(
        "alone: {rounds} looks a second at {threads} threads, most stopped {:.3}%, own {:.2}% of a processor, {period} us apart, {lost} lost, {:.1}% without a processor",
        stopped as f64 / 1e4,
        own as f64 / 1e4,
        idled as f64 / 1e4
    );
    // The same work with the sampler held off and not, in turns: what it
    // costs the thread that it stops most.
    let mut busy = [0u64; 2];
    let mut lasted = [0f64; 2];
    let mut before = alive.each_ref().map(|a| a.load(Ordering::Relaxed));
    for i in 0..seconds * 4 {
        let held = (i % 2 == 0).then(hold);
        let (from, at) = (BUSY.load(Ordering::Relaxed), Instant::now());
        std::thread::sleep(Duration::from_millis(250));
        busy[(i % 2) as usize] += BUSY.load(Ordering::Relaxed) - from;
        lasted[(i % 2) as usize] += at.elapsed().as_secs_f64();
        drop(held);
        if i % 4 == 3 {
            // (One left stopped never goes on; one without a turn, on a full
            // machine, does in the end.)
            let now = || alive.each_ref().map(|a| a.load(Ordering::Relaxed));
            soon(|| now().iter().zip(&before).all(|(n, b)| n > b), || format!("a thread came to a stop: {before:?} {:?}", now()));
            before = now();
        }
    }
    let rate = [0, 1].map(|i| busy[i] as f64 / lasted[i]);
    // What the parent wants to have seen, however full the machine is.
    let done = || (made.load(Ordering::Relaxed), FRAMES.load(Ordering::Relaxed) - 1000);
    soon(|| done().0 >= 100 && done().1 >= 120, || format!("threads made and frames: {:?}", done()));
    let said = shared.said.each_ref().map(|v| v.load(Ordering::Relaxed));
    println!(
        "known: {} threads made; the spinner did {:.0} rounds a second held off and {:.0} sampled ({:+.2}%); the sampler: \
         {} looks a second at {} threads, most stopped {:.3}%, own {:.2}% of a processor, {} us apart, {} lost, {:.1}% without a processor",
        made.load(Ordering::Relaxed),
        rate[0],
        rate[1],
        100.0 * (rate[1] / rate[0] - 1.0),
        said[0],
        said[1],
        said[2] as f64 / 1e4,
        said[3] as f64 / 1e4,
        said[4],
        said[5],
        said[6] as f64 / 1e4
    );
    // Held off: no thread is stopped, however often it is asked. (`INSIDE` may
    // be odd for a moment all the same: a look that has just begun, sees that
    // it is held off, and goes.)
    for _ in 0..2000 {
        let held = hold();
        for _ in 0..20 {
            assert_eq!(STOPPED.load(Ordering::SeqCst), 0);
        }
        drop(held);
    }
    hold().for_good();
    shared.ended.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(500));
    // As a program ends that has the sampler on.
    std::process::exit(0);
}

/// Another that only ends, with the sampler at work on the ending thread.
#[test]
fn ending_program() {
    let Some(file) = std::env::var_os("LARP_SAMPLE_TEST_END").map(PathBuf::from) else { return };
    begin(&file, Sources { frame: || 1000, groups: Vec::new }).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let until = Instant::now() + Duration::from_millis(50 + u64::from(std::process::id() % 7));
    while Instant::now() < until {
        std::hint::spin_loop();
    }
    hold().for_good();
    std::process::exit(0);
}

fn child(test: &str, var: &str, file: &Path) -> std::process::Command {
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", &format!("sampling::tests::{test}"), "--nocapture"]).env(var, file);
    c
}

/// The child's end, or a panic (and its end) after `limit`.
fn wait_for(mut child: std::process::Child, limit: Duration) -> std::process::ExitStatus {
    let (tell, told) = mpsc::channel::<()>();
    let until = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() > until {
            let _ = child.kill();
            drop(tell);
            panic!("the child did not end: a thread was left stopped");
        }
        let _ = told.recv_timeout(Duration::from_millis(20));
    }
}

/// A file as read back: the threads' names and groups, each one's samples
/// (time, at a system call, address, callers, cycles run since the one before)
/// and the rounds' times.
type Sample = (u64, bool, u64, Vec<u64>, u64);

#[derive(Default)]
struct Read {
    threads: HashMap<u16, (String, String)>,
    ended: u32,
    samples: HashMap<u16, Vec<Sample>>,
    rounds: Vec<u64>,
    marks: u32,
    lost: u32,
}

fn read(path: &Path) -> Read {
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[..8], MAGIC);
    let mut r = Read::default();
    let mut chains: HashMap<u32, Vec<u64>> = HashMap::new();
    let mut held: Vec<(u16, bool, u64, u32, u64)> = Vec::new();
    let mut at = 8;
    while at + 4 <= bytes.len() {
        let len = usize::from(u16::from_le_bytes([bytes[at + 2], bytes[at + 3]]));
        let b = &bytes[at + 4..at + 4 + len];
        let word = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let half = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let number = || u16::from_le_bytes([b[0], b[1]]);
        match bytes[at] {
            b'T' => {
                let text = std::str::from_utf8(&b[30..]).unwrap();
                let (group, name) = text.split_once('\n').unwrap();
                r.threads.insert(number(), (group.into(), name.into()));
            }
            b'E' => r.ended += 1,
            b'C' => {
                chains.insert(half(0), b[4..].chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect());
            }
            b'S' => held.push((number(), b[2] & 1 == 1, word(16), half(12), u64::from(half(8)) << 4)),
            b'R' => {
                for (thread, stands, rip, chain, ran) in held.drain(..) {
                    r.samples.entry(thread).or_default().push((word(0), stands, rip, chains[&chain].clone(), ran));
                }
                r.rounds.push(word(0));
            }
            b'K' => r.marks += 1,
            b'P' => r.lost += half(36),
            b'H' | b'M' | b'N' => {}
            other => panic!("a record of kind {other}"),
        }
        at += 4 + len;
    }
    r
}

/// Where a function of this program lies: its image is the same file in the
/// child, at the same distance from its base.
fn within(images: &[Image], own: usize, address: u64, base: u64) -> bool {
    let image = image_here(images, own);
    let f = image.functions().iter().rfind(|f| f.begin as usize <= own - image.base).unwrap();
    (u64::from(f.begin)..u64::from(f.end)).contains(&(address.wrapping_sub(base)))
}

fn image_here(images: &[Image], address: usize) -> &Image {
    unwind::image_of(images, address as u64).unwrap()
}

/// The hot function has its share, the waits are waits, the callers are the
/// callers, threads that come and go are seen and none is left stopped.
#[test]
fn a_known_program_is_seen_as_it_is() {
    let _alone = crate::alone();
    let file = std::env::temp_dir().join(format!("larp-sample-{}.lsmp", std::process::id()));
    let status = wait_for(child("known_program", FILE, &file).env(SECONDS, "4").spawn().unwrap(), Duration::from_secs(150));
    assert!(status.success());
    let r = read(&file);
    let _ = std::fs::remove_file(&file);
    assert_eq!(r.lost, 0);
    // (Six seconds; on a machine that builds something else at the same time
    // the rounds are far apart.)
    assert!(r.rounds.len() > 200, "{} rounds", r.rounds.len());
    assert!(r.marks > 500 && r.ended > 20, "{} marks, {} threads ended", r.marks, r.ended);
    let of = |name: &str| {
        let (n, _) = r.threads.iter().find(|(_, t)| t.1 == name).unwrap_or_else(|| panic!("no thread {name}"));
        r.samples.get(n).cloned().unwrap_or_default()
    };
    assert!(r.threads.values().any(|t| t.0 == "recording" && t.1 == "test recording"), "groups are kept");
    // This image here, and its base in the child (the same in one boot).
    let mut size = 0;
    let me = hot_long as *const () as usize;
    let base = {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
        // SAFETY: plain queries about this program's own image.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let mut info: MODULEINFO = std::mem::zeroed();
            K32GetModuleInformation(GetCurrentProcess(), module, &mut info, size_of::<MODULEINFO>() as u32);
            size += info.SizeOfImage as usize;
            module as usize
        }
    };
    // SAFETY: this program's own image.
    let images = [unsafe { Image::at(base, size, writer::holes(base, size).unwrap()) }];
    let is = |own: usize, address: u64| within(&images, own, address, base as u64);
    let has = |own: usize, s: &Sample| is(own, s.2) || s.3.iter().any(|&a| is(own, a));
    let spinner = of("test spinner");
    let long = spinner.iter().filter(|s| has(me, s)).count() as f64;
    let short = spinner.iter().filter(|s| has(hot_short as *const () as usize, s)).count() as f64;
    assert!(long + short > 0.95 * spinner.len() as f64, "{} of {}", long + short, spinner.len());
    // (The stretches in which the sampler was held off are left out.)
    let samples: Vec<_> = spinner
        .windows(2)
        .filter(|w| w[1].0 - w[0].0 < second() / 50 && (has(me, &w[0]) || has(hot_short as *const () as usize, &w[0])))
        .map(|w| (has(me, &w[0]), w[1].4))
        .collect();
    let (share, worth) = share(&samples);
    println!("the longer of the two: {share:.3} by cycles, {:.3} by number; {} samples, worth {worth:.0}", long / (long + short), samples.len());
    assert!(worth > 50.0 && (share - 2.0 / 3.0).abs() < room(worth), "the longer of the two has {share:.3} and not 2 in 3 ({worth:.0} samples)");
    // A thread that sleeps is hardly ever written, and at a system call.
    let sleeper = of("test sleeper");
    assert!(!sleeper.is_empty() && sleeper.len() * 5 < r.rounds.len(), "{} samples of a sleeper", sleeper.len());
    let standing = sleeper.iter().filter(|s| s.1).count();
    println!("the sleeper: {standing} of {} samples at a system call, {} rounds", sleeper.len(), r.rounds.len());
    // By the time until the next sample and not by their number: it wakes once
    // a second, and on a full machine many a look meets it before it has a
    // processor to go to sleep again.
    let time = |all: bool| sleeper.windows(2).filter(|w| all || w[0].1).map(|w| w[1].0 - w[0].0).sum::<u64>();
    assert!(standing >= 1 && time(false) * 10 >= time(true) * 9, "{standing} of {} samples of a sleeper at a system call, {} of {} of the time", sleeper.len(), time(false), time(true));
    // The recording thread at work is in its function, seen from its waits too.
    let recording = of("test recording");
    let works = recording.iter().filter(|s| !s.1 && has(records_a_phase as *const () as usize, s)).count();
    assert!(works * 10 > recording.len() * 7, "{works} of {}", recording.len());
}

/// A program can end at any moment while it is sampled.
#[test]
fn a_program_ends_while_it_is_sampled() {
    let _alone = crate::alone();
    for i in 0..12 {
        let file = std::env::temp_dir().join(format!("larp-sample-end-{}-{i}.lsmp", std::process::id()));
        let status = wait_for(child("ending_program", "LARP_SAMPLE_TEST_END", &file).spawn().unwrap(), Duration::from_secs(20));
        let _ = std::fs::remove_file(&file);
        assert!(status.success());
    }
}

/// A thread that stands because the sampler was itself stopped is let go by
/// the writer's look.
#[test]
fn a_thread_left_standing_is_let_go() {
    let _alone = crate::alone();
    static GOES: AtomicU64 = AtomicU64::new(0);
    static END: AtomicBool = AtomicBool::new(false);
    use std::os::windows::io::AsRawHandle;
    let t = std::thread::spawn(|| {
        while !END.load(Ordering::Relaxed) {
            GOES.fetch_add(1, Ordering::Relaxed);
        }
    });
    // As `stop` leaves it when this very thread is stopped inside it.
    let handle = t.as_raw_handle() as HANDLE;
    INSIDE.fetch_add(1, Ordering::SeqCst);
    STOPPED.store(handle as usize, Ordering::SeqCst);
    // SAFETY: a thread of ours, resumed below.
    unsafe { SuspendThread(handle) };
    std::thread::sleep(Duration::from_millis(20));
    let stood = GOES.load(Ordering::Relaxed);
    let mut last = (0, 0);
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(5));
        last = rescue(last);
        assert_eq!(GOES.load(Ordering::Relaxed), stood);
    }
    rescue(last);
    let until = Instant::now() + Duration::from_secs(5);
    while GOES.load(Ordering::Relaxed) == stood && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    let goes = GOES.load(Ordering::Relaxed);
    STOPPED.store(0, Ordering::SeqCst);
    INSIDE.fetch_add(1, Ordering::SeqCst);
    // SAFETY: as above; no effect on one that runs.
    unsafe { ResumeThread(handle) };
    END.store(true, Ordering::Relaxed);
    t.join().unwrap();
    assert!(goes > stood);
}
