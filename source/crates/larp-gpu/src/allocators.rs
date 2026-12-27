//! The host's command allocators, shared by the lists a thread records one
//! after another in a frame.
//!
//! D3D12's rules: an allocator backs any number of lists, but only one of
//! them may be recording at a time; it may be reset only once the card
//! runs no list recorded from it; a list may be reset onto any allocator of
//! its type once it is closed, its earlier submission still running or
//! not. Its memory grows with what is recorded and is reused, not given
//! back, at its reset.
//!
//! So an allocator is taken by a thread for the frame (`crate::queue`'s
//! presents) it is taken in, and every list that thread opens in that frame
//! records from it while no other list is recording from it (a second list
//! the thread has open at the same time takes a second allocator). Each
//! list opened on it holds a [`Lease`] until its recording is done with:
//! the list is opened again (its submission has finished by then), given
//! back once its flight has landed, or dropped. When the frame has moved on
//! and every lease is back, the allocator is reset and returned to the
//! thread that created it (or dropped if that thread has ended). Keeping
//! reset allocators affine to their thread prevents a thread that records
//! dozens of lists a frame from rotating its allocators into lighter
//! threads' pools and inflating every pool's command-buffer high-water
//! mark. The lists the card may still run hold their
//! leases, and only those: that is what keeps an allocator from being reset
//! under them, whichever thread recorded, submitted or landed them.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

use windows::Win32::Graphics::Direct3D12::*;

/// The kinds of allocator: for direct lists (both host queues run them,
/// `crate::queues::COMPUTE_TYPE`) and for the copy queue's.
pub(crate) const DIRECT: usize = 0;
pub(crate) const COPY: usize = 1;
const KINDS: [D3D12_COMMAND_LIST_TYPE; 2] = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COPY];

/// One thread's reset-and-free allocators, by kind (LIFO for hot reuse).
struct Home<T> {
    by_kind: Mutex<[Vec<T>; 2]>,
}

impl<T> Home<T> {
    fn new() -> Self {
        Self { by_kind: Mutex::new([Vec::new(), Vec::new()]) }
    }

    fn push(&self, kind: usize, item: T, free_count: &AtomicUsize) {
        self.by_kind.lock().unwrap_or_else(|e| e.into_inner())[kind].push(item);
        free_count.fetch_add(1, Relaxed);
    }

    fn pop(&self, kind: usize, free_count: &AtomicUsize) -> Option<T> {
        let item = self.by_kind.lock().unwrap_or_else(|e| e.into_inner())[kind].pop();
        if item.is_some() {
            free_count.fetch_sub(1, Relaxed);
        }
        item
    }

    fn drain_all(&self, free_count: &AtomicUsize) -> Vec<T> {
        let mut by_kind = self.by_kind.lock().unwrap_or_else(|e| e.into_inner());
        let mut drained = Vec::with_capacity(by_kind[DIRECT].len() + by_kind[COPY].len());
        for q in &mut *by_kind {
            free_count.fetch_sub(q.len(), Relaxed);
            drained.append(q);
        }
        drained
    }
}

/// Reset allocators currently held across all threads' [`Home`] pools.
static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// One allocator and what it is used for.
struct Pooled {
    allocator: ID3D12CommandAllocator,
    kind: usize,
    last_used_ms: AtomicU64,
    resets: AtomicU64,
    home: Weak<Home<Arc<Pooled>>>,
    state: Mutex<State>,
}

// SAFETY: D3D12 allocators may be used from any thread; every use of this
// one (a list opened on it, its reset) is claimed under `state` first, so
// two threads never use it at once.
unsafe impl Send for Pooled {}
// SAFETY: as above.
unsafe impl Sync for Pooled {}

#[derive(Default)]
struct State {
    /// Leases out: lists recorded from it since its reset whose recording
    /// is not done with.
    leases: u32,
    /// One of those lists is recording.
    recording: bool,
    /// In a thread's allocators for the frame ([`Taken`]): lists may still
    /// be opened on it.
    taken: bool,
    /// The last frame a list was opened on it, for the counts.
    frame: u64,
}

impl Drop for Pooled {
    fn drop(&mut self) {
        COUNTS[ALIVE].fetch_sub(1, Relaxed);
    }
}

/// What a list holds of the allocator it was opened on, until its recording
/// is done with: dropped, it gives the allocator back.
pub(crate) struct Lease {
    /// `Some` while the lease is active; taken only by [`Lease::try_reclaim`]
    /// or [`Drop::drop`].
    pooled: Option<Arc<Pooled>>,
    /// The list is recording (opened and not closed yet).
    recording: AtomicBool,
}

impl Lease {
    /// The list was closed: the allocator may take another list.
    pub(crate) fn closed(&self) {
        if self.recording.swap(false, Relaxed)
            && let Some(pooled) = &self.pooled
        {
            lock(pooled).recording = false;
        }
    }

    /// Releases this lease and, if it was the last reference keeping its
    /// allocator out of [`FREE`] (`leases == 0 && !taken`) and matches `kind`,
    /// resets and returns the allocator directly to the caller with
    /// `state.taken = taken` — bypassing [`FREE`] so concurrent callers cannot
    /// steal it before it is claimed.
    fn try_reclaim(mut self, kind: usize, taken: bool) -> Option<Arc<Pooled>> {
        let pooled = self.pooled.take()?;
        let mut state = lock(&pooled);
        if *self.recording.get_mut() {
            state.recording = false;
        }
        state.leases -= 1;
        if state.leases == 0 && !state.taken {
            if pooled.kind == kind && !retire_after_use(&pooled) {
                state.taken = taken;
                drop(state);
                reset_pooled(&pooled);
                return Some(pooled);
            }
            drop(state);
            free(pooled);
        }
        None
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(pooled) = self.pooled.take() else {
            return;
        };
        let mut state = lock(&pooled);
        if *self.recording.get_mut() {
            state.recording = false;
        }
        state.leases -= 1;
        if state.leases == 0 && !state.taken {
            drop(state);
            free(pooled);
        }
    }
}

fn lock(pooled: &Pooled) -> std::sync::MutexGuard<'_, State> {
    pooled.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Steady-state idle allocator caps per thread by kind (`DIRECT`, `COPY`) and idle age limit.
const IDLE_CAP: [usize; 2] = [24, 8];
const IDLE_MAX_MS: u64 = 30_000;

/// Registry of live per-thread [`Home`] pools so [`trim_idle`] and [`relieve`]
/// can reclaim excess/expired allocators without a single hot global pool lock.
static HOMES: Mutex<Vec<Weak<Home<Arc<Pooled>>>>> = Mutex::new(Vec::new());

fn register_home(home: &Arc<Home<Arc<Pooled>>>) {
    let mut homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    homes.retain(|w| w.strong_count() > 0);
    homes.push(Arc::downgrade(home));
}

fn live_homes() -> Vec<Arc<Home<Arc<Pooled>>>> {
    let mut homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(homes.len());
    homes.retain(|w| {
        if let Some(h) = w.upgrade() {
            out.push(h);
            true
        } else {
            false
        }
    });
    out
}

/// Retire at a safe lease boundary after the configured number of recording
/// lifetimes. Zero preserves the normal thread-affine idle trimming policy.
fn retire_after_use(pooled: &Pooled) -> bool {
    static LIFE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let life = *LIFE.get_or_init(|| {
        std::env::var("LARP_ALLOCATOR_LIFE").ok().and_then(|value| value.parse().ok()).unwrap_or(0)
    });
    life != 0 && pooled.resets.load(Relaxed) >= life - 1
}

fn reset_pooled(pooled: &Pooled) {
    // SAFETY: every list recorded from it since its reset gave its lease
    // back: none is recording, and none the card may still run.
    let long = crate::framecause::watch(crate::framecause::What::AllocatorReset);
    let reset = unsafe { pooled.allocator.Reset() };
    drop(long);
    if let Err(e) = reset {
        crate::host::fail(format_args!("a command allocator did not reset ({e})"));
    }
    COUNTS[RESET].fetch_add(1, Relaxed);
    pooled.resets.fetch_add(1, Relaxed);
    pooled.last_used_ms.store(crate::host::now_ms(), Relaxed);
}

/// Resets an allocator no lease and no thread holds and returns it to its
/// owning thread's [`Home`] pool, or drops it if that thread has ended.
/// (Nothing else can reach it: no thread takes it, no list is on it.)
fn free(pooled: Arc<Pooled>) {
    let Some(home) = pooled.home.upgrade().filter(|_| !retire_after_use(&pooled)) else {
        return;
    };
    reset_pooled(&pooled);
    let kind = pooled.kind;
    home.push(kind, pooled, &FREE_COUNT);
}

/// Moves excess (oldest beyond `cap`) and expired (`now_ms - last_used > max_idle_ms`)
/// entries out of `pool` into `out`, keeping LIFO recency on survivors.
fn trim_kind<T>(
    pool: &mut Vec<T>,
    cap: usize,
    now_ms: u64,
    max_idle_ms: u64,
    last_used: impl Fn(&T) -> u64,
    out: &mut Vec<T>,
) {
    let excess = pool.len().saturating_sub(cap);
    if excess > 0 {
        out.extend(pool.drain(..excess));
    }
    let mut keep = 0usize;
    for i in 0..pool.len() {
        let age = now_ms.saturating_sub(last_used(&pool[i]));
        if age > max_idle_ms {
            continue;
        }
        if keep != i {
            pool.swap(keep, i);
        }
        keep += 1;
    }
    if keep < pool.len() {
        out.extend(pool.drain(keep..));
    }
}

/// Drops excess or long-idle allocators from all thread [`Home`] pools outside locks.
pub(crate) fn trim_idle(now_ms: u64) {
    let mut dropped = Vec::new();
    for home in live_homes() {
        let before = dropped.len();
        {
            let mut by_kind = home.by_kind.lock().unwrap_or_else(|e| e.into_inner());
            for (kind, pool) in by_kind.iter_mut().enumerate() {
                trim_kind(
                    pool,
                    IDLE_CAP[kind],
                    now_ms,
                    IDLE_MAX_MS,
                    |p| p.last_used_ms.load(Relaxed),
                    &mut dropped,
                );
            }
        }
        let removed = dropped.len() - before;
        if removed > 0 {
            FREE_COUNT.fetch_sub(removed, Relaxed);
        }
    }
    drop(dropped);
}

/// A thread's allocators for the frame, by kind, and its affine free pool.
struct Taken {
    frame: u64,
    by_kind: [Vec<Arc<Pooled>>; 2],
    home: Option<Arc<Home<Arc<Pooled>>>>,
}

fn drain_preserving_capacity<T>(items: &mut Vec<T>, mut consume: impl FnMut(T)) {
    for item in items.drain(..) {
        consume(item);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COPY, DIRECT, Home, IDLE_CAP, IDLE_MAX_MS, Pooled, drain_preserving_capacity, free,
        register_home, trim_idle, trim_kind,
    };
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};
    use windows::Win32::Graphics::Direct3D12::ID3D12CommandAllocator;
    use windows::core::{GUID, HRESULT, IUnknown, Interface};

    #[repr(C)]
    struct MockAllocator {
        vtbl: *const [*const (); 9],
        refs: AtomicU32,
        dropped: Arc<AtomicUsize>,
    }

    unsafe extern "system" fn mock_qi(
        this: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                mock_add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn mock_add_ref(this: *mut c_void) -> u32 {
        unsafe { &*this.cast::<MockAllocator>() }
            .refs
            .fetch_add(1, Relaxed)
            + 1
    }

    unsafe extern "system" fn mock_release(this: *mut c_void) -> u32 {
        let m = unsafe { &*this.cast::<MockAllocator>() };
        let left = m.refs.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) - 1;
        if left == 0 {
            m.dropped.fetch_add(1, Relaxed);
            unsafe { drop(Box::from_raw(this.cast::<MockAllocator>())) };
        }
        left
    }

    unsafe extern "system" fn mock_noop() -> HRESULT {
        windows::Win32::Foundation::S_OK
    }

    #[repr(C)]
    struct SyncVtbl([*const (); 9]);
    // SAFETY: function pointers in static vtable are immutable and thread-safe.
    unsafe impl Sync for SyncVtbl {}

    static MOCK_VTBL: SyncVtbl = SyncVtbl([
        mock_qi as *const (),
        mock_add_ref as *const (),
        mock_release as *const (),
        mock_noop as *const (), // GetPrivateData
        mock_noop as *const (), // SetPrivateData
        mock_noop as *const (), // SetPrivateDataInterface
        mock_noop as *const (), // SetName
        mock_noop as *const (), // GetDevice
        mock_noop as *const (), // Reset
    ]);

    fn mock_pooled(
        kind: usize,
        home: &Arc<Home<Arc<Pooled>>>,
        dropped: Arc<AtomicUsize>,
    ) -> Arc<Pooled> {
        let raw = Box::into_raw(Box::new(MockAllocator {
            vtbl: &raw const MOCK_VTBL.0,
            refs: AtomicU32::new(1),
            dropped,
        }));
        let allocator = unsafe { ID3D12CommandAllocator::from_raw(raw.cast()) };
        Arc::new(Pooled {
            allocator,
            kind,
            last_used_ms: AtomicU64::new(0),
            resets: AtomicU64::new(0),
            home: Arc::downgrade(home),
            state: Mutex::default(),
        })
    }

    #[test]
    fn draining_allocators_keeps_the_per_kind_vector_allocation() {
        let mut allocators = Vec::with_capacity(8);
        allocators.extend([1, 2, 3]);
        let allocation = allocators.as_ptr();
        let capacity = allocators.capacity();
        let mut released = Vec::new();

        drain_preserving_capacity(&mut allocators, |allocator| released.push(allocator));

        assert_eq!(released, [1, 2, 3]);
        assert!(allocators.is_empty());
        assert_eq!(allocators.as_ptr(), allocation);
        assert_eq!(allocators.capacity(), capacity);
    }

    #[test]
    fn trim_kind_caps_oldest_and_expires_idle_entries() {
        let mut pool = vec![(1u32, 100u64), (2, 200), (3, 35_000), (4, 36_000), (5, 37_000)];
        let mut dropped = Vec::new();
        trim_kind(&mut pool, 4, 40_000, 30_000, |&(_, t)| t, &mut dropped);
        // Item (1, 100) trimmed by cap (len 5 -> 4), item (2, 200) expired (40_000 - 200 > 30_000).
        assert_eq!(dropped, vec![(1, 100), (2, 200)]);
        assert_eq!(pool, vec![(3, 35_000), (4, 36_000), (5, 37_000)]);
    }

    #[test]
    fn free_and_trim_idle_cap_and_expire_allocators_outside_lock() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let home = Arc::new(Home::new());
        register_home(&home);

        for _ in 0..(IDLE_CAP[DIRECT] + 4) {
            free(mock_pooled(DIRECT, &home, Arc::clone(&dropped)));
        }
        for _ in 0..(IDLE_CAP[COPY] + 2) {
            free(mock_pooled(COPY, &home, Arc::clone(&dropped)));
        }

        let now = crate::host::now_ms();
        trim_idle(now);
        assert_eq!(dropped.load(Relaxed), 6);
        {
            let g = home.by_kind.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(g[DIRECT].len(), IDLE_CAP[DIRECT]);
            assert_eq!(g[COPY].len(), IDLE_CAP[COPY]);
        }

        // Advance clock past IDLE_MAX_MS -> all remaining idle allocators are dropped outside lock.
        trim_idle(now + IDLE_MAX_MS + 1);
        assert_eq!(dropped.load(Relaxed), IDLE_CAP[DIRECT] + 4 + IDLE_CAP[COPY] + 2);
        {
            let g = home.by_kind.lock().unwrap_or_else(|e| e.into_inner());
            assert!(g[DIRECT].is_empty());
            assert!(g[COPY].is_empty());
        }
    }

    #[test]
    fn home_keeps_allocators_affine_per_thread_and_tracks_free_count() {
        let free_count = AtomicUsize::new(0);
        let heavy = Arc::new(Home::new());
        let light = Arc::new(Home::new());

        heavy.push(DIRECT, "heavy-1", &free_count);
        heavy.push(DIRECT, "heavy-2", &free_count);
        light.push(DIRECT, "light-1", &free_count);
        light.push(COPY, "light-copy", &free_count);
        assert_eq!(free_count.load(Relaxed), 4);

        assert_eq!(light.pop(DIRECT, &free_count), Some("light-1"));
        assert_eq!(light.pop(DIRECT, &free_count), None);
        assert_eq!(heavy.pop(DIRECT, &free_count), Some("heavy-2"));
        assert_eq!(heavy.pop(DIRECT, &free_count), Some("heavy-1"));
        assert_eq!(light.pop(COPY, &free_count), Some("light-copy"));
        assert_eq!(free_count.load(Relaxed), 0);
    }

    #[test]
    fn dropping_home_drains_buffered_items_and_invalidates_weak_return() {
        let free_count = AtomicUsize::new(0);
        let home = Arc::new(Home::new());
        let weak = Arc::downgrade(&home);

        home.push(DIRECT, 10u32, &free_count);
        home.push(COPY, 20u32, &free_count);
        assert_eq!(free_count.load(Relaxed), 2);

        let drained = home.drain_all(&free_count);
        assert_eq!(drained, [10, 20]);
        assert_eq!(free_count.load(Relaxed), 0);

        drop(home);
        assert!(weak.upgrade().is_none());
    }
}

impl Taken {
    /// The frame moved on (or the thread ends): its allocators take no
    /// more lists, and those with no lease out are reset.
    fn let_go(&mut self) {
        for kind in &mut self.by_kind {
            drain_preserving_capacity(kind, |pooled| {
                let mut state = lock(&pooled);
                state.taken = false;
                if state.leases == 0 {
                    drop(state);
                    free(pooled);
                }
            });
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.let_go();
        if let Some(home) = self.home.take() {
            drop(home.drain_all(&FREE_COUNT));
        }
    }
}

thread_local! {
    static TAKEN: RefCell<Taken> = const {
        RefCell::new(Taken { frame: 0, by_kind: [Vec::new(), Vec::new()], home: None })
    };
}

/// Opens a list on an allocator of `kind` of this thread's (`with` resets a
/// list onto it, or makes one on it): the lease it holds, and what `with`
/// gave. When this thread needs a fresh allocator and [`FREE`] is empty,
/// reclaims one finished lease directly from `reusable` (leaving the rest for
/// the caller to offload to `larp-reaper`).
fn open_with<T>(
    kind: usize,
    reusable: &mut Vec<Lease>,
    mut with: impl FnMut(&ID3D12CommandAllocator) -> windows::core::Result<T>,
) -> windows::core::Result<(Lease, T)> {
    let frame = crate::queue::presented();
    let pooled = TAKEN
        .try_with(|taken| -> windows::core::Result<Arc<Pooled>> {
            let mut taken = taken.borrow_mut();
            if taken.frame != frame {
                taken.let_go();
                taken.frame = frame;
            }
            let found = taken.by_kind[kind].iter().find(|p| claim(p, frame)).cloned();
            match found {
                Some(p) => Ok(p),
                None => {
                    let home = taken
                        .home
                        .get_or_insert_with(|| {
                            let h = Arc::new(Home::new());
                            register_home(&h);
                            h
                        })
                        .clone();
                    let p = take(kind, true, Some(&home), reusable)?;
                    claim(&p, frame);
                    taken.by_kind[kind].push(p.clone());
                    Ok(p)
                }
            }
        })
        .unwrap_or_else(|_| {
            // The thread is ending: one allocator for this list alone.
            let p = take(kind, false, None, reusable)?;
            claim(&p, frame);
            Ok(p)
        })?;
    let lease = Lease { pooled: Some(pooled), recording: AtomicBool::new(true) };
    COUNTS[LISTS].fetch_add(1, Relaxed);
    let allocator = &lease.pooled.as_ref().expect("active lease").allocator;
    let made = crate::host::again_on_oom(|| with(allocator))?;
    Ok((lease, made))
}

/// Claims `pooled` for a list to record on, if none is recording on it.
fn claim(pooled: &Pooled, frame: u64) -> bool {
    let mut state = lock(pooled);
    if state.recording {
        return false;
    }
    state.recording = true;
    state.leases += 1;
    if state.frame != frame {
        state.frame = frame;
        COUNTS[USED].fetch_add(1, Relaxed);
    }
    true
}

/// Takes a reset allocator from `pop_free`, or directly reclaims one from
/// `reusable` without publishing it to any free pool, falling back to
/// `create` only when neither yields an allocator.
fn take_or_reclaim<P, L, E>(
    pop_free: impl FnOnce() -> Option<P>,
    reusable: &mut Vec<L>,
    mut try_reclaim: impl FnMut(L) -> Option<P>,
    create: impl FnOnce() -> Result<P, E>,
) -> Result<P, E> {
    if let Some(p) = pop_free() {
        return Ok(p);
    }
    while let Some(lease) = reusable.pop() {
        if let Some(p) = try_reclaim(lease) {
            return Ok(p);
        }
    }
    create()
}

/// A reset allocator of `kind`, kept in this thread's [`Home`] pool, directly
/// reclaimed from `reusable`, or made, taken by a thread (`taken`) or by one list alone.
fn take(
    kind: usize,
    taken: bool,
    home: Option<&Arc<Home<Arc<Pooled>>>>,
    reusable: &mut Vec<Lease>,
) -> windows::core::Result<Arc<Pooled>> {
    take_or_reclaim(
        || {
            let p = home.and_then(|h| h.pop(kind, &FREE_COUNT))?;
            lock(&p).taken = taken;
            Some(p)
        },
        reusable,
        |lease| lease.try_reclaim(kind, taken),
        || {
            let Some(host) = crate::host::host() else {
                return Err(windows::core::Error::empty());
            };
            crate::made::at(if kind == COPY { "copy command allocator" } else { "command allocator" }, 0);
            let _long = crate::framecause::watch(crate::framecause::What::AllocatorMade);
            // SAFETY: plain object creation.
            let allocator: ID3D12CommandAllocator =
                crate::host::again_on_oom(|| unsafe { host.device.CreateCommandAllocator(KINDS[kind]) })?;
            COUNTS[ALIVE].fetch_add(1, Relaxed);
            let pooled = Arc::new(Pooled {
                allocator,
                kind,
                last_used_ms: AtomicU64::new(crate::host::now_ms()),
                resets: AtomicU64::new(0),
                home: home.map(Arc::downgrade).unwrap_or_default(),
                state: Mutex::default(),
            });
            lock(&pooled).taken = taken;
            Ok(pooled)
        },
    )
}

/// Opens the closed list `list`, of `kind`, for recording on one of this
/// thread's allocators: the lease it holds until its recording is done
/// with. The list's earlier submission need not have finished.
pub(crate) fn open(kind: usize, list: &ID3D12GraphicsCommandList) -> windows::core::Result<Lease> {
    // SAFETY: a closed list of ours, onto an allocator of its type no other
    // list is recording on.
    open_with(kind, &mut Vec::new(), |allocator| {
        let _long = crate::framecause::watch(crate::framecause::What::ListOpened);
        unsafe { list.Reset(allocator, None) }
    })
    .map(|(lease, ())| lease)
}

/// Like [`open`], but when this thread needs a fresh allocator and [`FREE`] is
/// empty, directly reclaims one exclusively-idle allocator from `reusable`
/// without going through [`FREE`]. Any leases left in `reusable` may be
/// dropped asynchronously on `larp-reaper`.
pub(crate) fn open_reusing(
    kind: usize,
    list: &ID3D12GraphicsCommandList,
    reusable: &mut Vec<Lease>,
) -> windows::core::Result<Lease> {
    // SAFETY: a closed list of ours, onto an allocator of its type no other
    // list is recording on.
    open_with(kind, reusable, |allocator| {
        let _long = crate::framecause::watch(crate::framecause::What::ListOpened);
        unsafe { list.Reset(allocator, None) }
    })
    .map(|(lease, ())| lease)
}

/// A new list of `kind`, open for recording on one of this thread's
/// allocators, and its lease.
pub(crate) fn create(kind: usize, device: &ID3D12Device) -> windows::core::Result<(Lease, ID3D12GraphicsCommandList)> {
    // SAFETY: plain object creation, on an allocator of its type no other
    // list is recording on.
    open_with(kind, &mut Vec::new(), |allocator| unsafe {
        let _long = crate::framecause::watch(crate::framecause::What::ListMade);
        device.CreateCommandList(0, KINDS[kind], allocator, None)
    })
}

/// A new list of `kind`, closed, on no allocator ([`open`] opens it).
pub(crate) fn closed_list(kind: usize, device: &ID3D12Device) -> windows::core::Result<ID3D12GraphicsCommandList> {
    use windows::core::Interface;
    let device = device.cast::<ID3D12Device4>()?;
    let _long = crate::framecause::watch(crate::framecause::What::ListMade);
    // SAFETY: plain object creation.
    crate::host::again_on_oom(|| unsafe { device.CreateCommandList1(0, KINDS[kind], D3D12_COMMAND_LIST_FLAG_NONE) })
}

/// The host is short of memory (`crate::host::relieve`): the allocators
/// kept reset for reuse go, with the memory their recordings grew to (a
/// reset keeps it). Only those: no list is on them and no thread holds
/// them. How many went. ([`FREE`] is taken last wherever it is taken, so
/// this may be called with any other lock held.)
pub(crate) fn relieve() -> usize {
    let mut dropped = Vec::new();
    for home in live_homes() {
        dropped.extend(home.drain_all(&FREE_COUNT));
    }
    let n = dropped.len();
    drop(dropped);
    n
}

const USED: usize = 0;
const RESET: usize = 1;
const LISTS: usize = 2;
const SKIPPED: usize = 3;
const ALIVE: usize = 4;
/// Since the last report: allocators a list was opened on in a frame
/// (counted once a frame each), allocator resets, lists opened on them,
/// host lists a submission did not send as they held nothing
/// ([`skipped`]); and allocators alive.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// A submission did not send a host list: it was given back with nothing
/// recorded since (a title list submitted again with no reset).
pub(crate) fn skipped() {
    COUNTS[SKIPPED].fetch_add(1, Relaxed);
}

/// Since the last report (diagnostics): untouched host lists skipped without
/// submission (`crate::host::HostList::untouched`: no draw, dispatch, copy,
/// clear, texture state, barrier, or bottom-of-pipe write).
#[cfg(feature = "diagnostics")]
static UNTOUCHED: AtomicU64 = AtomicU64::new(0);

/// An untouched host list with no work was skipped without submission (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn skipped_untouched() {
    UNTOUCHED.fetch_add(1, Relaxed);
}

/// The report's line, per frame (every build, beside the host objects
/// made).
pub(crate) fn log(frames: f64) {
    let [used, reset, lists, skipped] = [USED, RESET, LISTS, SKIPPED].map(|i| COUNTS[i].swap(0, Relaxed));
    let free = FREE_COUNT.load(Relaxed);
    #[cfg(feature = "diagnostics")]
    let untouched = format!(
        "; host lists skipped as untouched (no work or barriers) {:.1}",
        UNTOUCHED.swap(0, Relaxed) as f64 / frames
    );
    #[cfg(not(feature = "diagnostics"))]
    let untouched = "";
    tracing::debug!(
        "command allocators a frame: {:.1} recorded into, {:.1} lists opened on them ({:.1} an allocator), {:.1} reset; \
         {} alive, {free} of them reset and free; host lists not sent as they held nothing {:.1}{untouched}",
        used as f64 / frames,
        lists as f64 / frames,
        lists as f64 / used.max(1) as f64,
        reset as f64 / frames,
        COUNTS[ALIVE].load(Relaxed),
        skipped as f64 / frames,
    );
}

#[cfg(test)]
mod reclaim_tests {
    use super::{State, take_or_reclaim};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, Mutex};

    struct MockPooled {
        resets: AtomicUsize,
        state: Mutex<State>,
    }

    impl MockPooled {
        fn new(leases: u32, taken: bool) -> Arc<Self> {
            Arc::new(Self {
                resets: AtomicUsize::new(0),
                state: Mutex::new(State { leases, recording: false, taken, frame: 0 }),
            })
        }
    }

    struct MockLease {
        pooled: Option<Arc<MockPooled>>,
    }

    impl MockLease {
        fn try_reclaim(mut self) -> Option<Arc<MockPooled>> {
            let pooled = self.pooled.take()?;
            let mut st = pooled.state.lock().unwrap();
            st.leases -= 1;
            if st.leases == 0 && !st.taken {
                st.taken = true;
                drop(st);
                pooled.resets.fetch_add(1, Ordering::Relaxed);
                return Some(pooled);
            }
            None
        }
    }

    #[test]
    fn take_or_reclaim_prefers_free_without_touching_reusable_and_skips_shared_leases() {
        let free_alloc = MockPooled::new(0, false);
        let free = Mutex::new(vec![free_alloc.clone()]);
        let idle = MockPooled::new(1, false);
        let mut reusable = vec![MockLease { pooled: Some(idle.clone()) }];

        let got: Arc<MockPooled> = take_or_reclaim(
            || free.lock().unwrap().pop(),
            &mut reusable,
            MockLease::try_reclaim,
            || -> Result<Arc<MockPooled>, ()> { panic!("must not create") },
        )
        .unwrap();
        assert!(Arc::ptr_eq(&got, &free_alloc));
        assert_eq!(reusable.len(), 1);
        assert_eq!(idle.resets.load(Ordering::Relaxed), 0);

        let still_taken = MockPooled::new(1, true);
        let shared = MockPooled::new(2, false);
        let extra_idle = MockPooled::new(1, false);
        let mut reusable = vec![
            MockLease { pooled: Some(extra_idle.clone()) },
            MockLease { pooled: Some(idle.clone()) },
            MockLease { pooled: Some(shared.clone()) },
            MockLease { pooled: Some(still_taken.clone()) },
        ];
        let got: Arc<MockPooled> = take_or_reclaim(
            || free.lock().unwrap().pop(),
            &mut reusable,
            MockLease::try_reclaim,
            || -> Result<Arc<MockPooled>, ()> { panic!("must not create") },
        )
        .unwrap();
        assert!(Arc::ptr_eq(&got, &idle));
        assert_eq!(idle.resets.load(Ordering::Relaxed), 1);
        assert!(idle.state.lock().unwrap().taken);
        assert_eq!(shared.state.lock().unwrap().leases, 1);
        assert_eq!(still_taken.state.lock().unwrap().leases, 0);
        assert_eq!(reusable.len(), 1);
        assert_eq!(extra_idle.resets.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn direct_reclaim_never_loses_allocator_to_concurrent_free_pool_takers() {
        const ITERS: usize = 500;
        let free: Arc<Mutex<Vec<Arc<MockPooled>>>> = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let start = Arc::new(Barrier::new(3));
        let created = AtomicUsize::new(0);

        let mut contenders = Vec::new();
        for _ in 0..2 {
            let free = Arc::clone(&free);
            let done = Arc::clone(&done);
            let start = Arc::clone(&start);
            contenders.push(std::thread::spawn(move || {
                start.wait();
                while !done.load(Ordering::Relaxed) {
                    let popped = free.lock().unwrap().pop();
                    if let Some(p) = popped {
                        free.lock().unwrap().push(p);
                    }
                    std::thread::yield_now();
                }
            }));
        }

        start.wait();
        for i in 0..ITERS {
            if i % 8 == 0 {
                free.lock().unwrap().push(MockPooled::new(0, false));
            }
            let own_idle = MockPooled::new(1, false);
            let extra_idle = MockPooled::new(1, false);
            let mut reusable = vec![
                MockLease { pooled: Some(extra_idle.clone()) },
                MockLease { pooled: Some(own_idle.clone()) },
            ];
            let got: Arc<MockPooled> = take_or_reclaim(
                || {
                    let p = free.lock().unwrap().pop()?;
                    p.state.lock().unwrap().taken = true;
                    Some(p)
                },
                &mut reusable,
                MockLease::try_reclaim,
                || -> Result<Arc<MockPooled>, ()> {
                    created.fetch_add(1, Ordering::Relaxed);
                    Ok(MockPooled::new(0, true))
                },
            )
            .unwrap();
            assert!(got.state.lock().unwrap().taken);
            assert_eq!(got.state.lock().unwrap().leases, 0);
            assert!(!reusable.is_empty());
        }
        done.store(true, Ordering::Relaxed);
        for h in contenders {
            h.join().unwrap();
        }
        assert_eq!(created.load(Ordering::Relaxed), 0);
    }
}
