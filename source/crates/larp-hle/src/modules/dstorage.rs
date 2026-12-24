//! The console's DirectStorage (`XCRDAPI.dll`): a factory that opens files
//! and creates request queues and status arrays the title polls. Its
//! interfaces have grown since 2020 (new interface ids, new slots); the
//! slots here are the ones the title calls, read from its call
//! sites. Slots nobody has needed yet log their offset.
//!
//! Submitted requests of every queue run on one pool of workers, as the
//! console's hardware runs them: in parallel, started in queue order,
//! queues served by weighted round robin over their priorities (about 10x
//! per level, counted in bytes), with at most the staging buffer's worth of
//! compressed source in flight. Each request reads its source (a file or
//! memory), inflates zlib data and/or unpacks BCPack data, and writes the
//! destination, an address (a request whose destination is physical pages
//! fails, [`execute`]). Completion is what stays
//! in order: a status entry is written once every request enqueued before
//! it on its queue has finished, with the first failure (in queue order)
//! since the previous status entry, or success.
//!
//! A BCPack request from a file is served from the decoded-result store
//! when it holds the same request's bytes, and its decoded bytes are kept
//! there when not ([`store`]); every other request is decoded.
//! Diagnostics builds count the requests and their time ([`stats`]).
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::{CStr, c_char, c_void};
use std::os::windows::fs::FileExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

use larp_formats::bcpack::{self, Tables};
use larp_gpu::mips::Destination;

mod destinations;
// LARP_INFLATE=fast: zlib streams by libdeflate (from DropItLikeItsHot larp-dilih 1.2.4.2).
mod inflate;
mod ram;
mod stats;
mod store;

use stats::{Phase, Served, Stamp};

use super::xasync::{E_INVALIDARG, E_NOTIMPL, E_PENDING};
use super::xgameruntime::{Guid, HRESULT, Methods, Object, S_OK, add_ref, missing, put};
use crate::{HleModule, hle_export};

/// The factory interface the title asks for.
const FACTORY: Guid = Guid::new(
    0x6295_9d11,
    0xd45f,
    0x4884,
    [0xa0, 0xa3, 0xf7, 0x86, 0x2e, 0xa2, 0x43, 0xae],
);
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_HANDLE_EOF)`: the source ends early.
const END_OF_FILE: HRESULT = 0x8007_0026_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_INVALID_DATA)`: a bad compressed stream.
const INVALID_DATA: HRESULT = 0x8007_000D_u32 as i32;

type Out = *mut *mut c_void;

static FACTORY_OBJECT: Object = Object::new("dstorage factory", &FACTORY_VTABLE);

pub extern "system" fn DStorageGetFactory(iid: *const Guid, out: Out) -> HRESULT {
    // SAFETY: the title passes a GUID (null tolerated).
    match unsafe { iid.as_ref() } {
        Some(&iid) if iid == FACTORY => {
            put(out, std::ptr::from_ref(&FACTORY_OBJECT).cast_mut().cast())
        }
        iid => {
            tracing::warn!(iid = ?iid.map(Guid::to_string), "DStorageGetFactory: unknown interface");
            E_NOINTERFACE
        }
    }
}

/// One of our objects with state: the runtime's object header (method
/// table first), a reference count, then `T`.
#[repr(C)]
struct Instance<T> {
    base: Object,
    refs: AtomicU32,
    state: T,
}

impl<T> Instance<T> {
    fn create(base: Object, state: T) -> *mut c_void {
        Box::into_raw(Box::new(Instance {
            base,
            refs: AtomicU32::new(1),
            state,
        }))
        .cast()
    }
}

extern "system" fn add_ref_instance<T>(this: *const Instance<T>) -> u32 {
    // SAFETY: an instance we created and the title still holds.
    unsafe { &*this }.refs.fetch_add(1, Ordering::Relaxed) + 1
}

extern "system" fn release<T>(this: *mut Instance<T>) -> u32 {
    // SAFETY: as above.
    let left = unsafe { &*this }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference; created by `Instance::create`.
        drop(unsafe { Box::from_raw(this) });
    }
    left
}

fn iid_text(iid: *const Guid) -> String {
    // SAFETY: the title passes a GUID (null tolerated).
    unsafe { iid.as_ref() }.map_or_else(|| "null".into(), Guid::to_string)
}

/// `HRESULT_FROM_WIN32` of a host error.
fn from_win32(error: &std::io::Error) -> HRESULT {
    error
        .raw_os_error()
        .map_or(E_INVALIDARG, |e| (0x8007_0000 | (e as u32 & 0xffff)) as i32)
}

// The factory.

type Factory = *const Object;

/// Opens `path` for reading; the file object owns the handle.
extern "system" fn open_file(_: Factory, path: *const u16, iid: *const Guid, out: Out) -> HRESULT {
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_EXISTING: u32 = 3;
    if path.is_null() {
        return E_INVALIDARG;
    }
    // Goes through `files`, so paths on our virtual drives work too.
    let handle = super::files::CreateFileW(
        path,
        GENERIC_READ,
        FILE_SHARE_READ,
        std::ptr::null(),
        OPEN_EXISTING,
        0,
        std::ptr::null_mut(),
    );
    // SAFETY: the title passes a NUL-terminated path.
    let name = unsafe {
        let len = (0..).take_while(|&i| *path.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(path, len))
    };
    if handle as isize == -1 {
        let error = std::io::Error::last_os_error();
        tracing::warn!(path = name, %error, "dstorage: opening a file failed");
        return from_win32(&error);
    }
    // SAFETY: a handle we just opened and nobody else owns.
    let file = unsafe { std::fs::File::from_raw_handle(handle) };
    let seeks = seek_penalty(&file);
    tracing::debug!(path = name, iid = iid_text(iid), seek_penalty = ?seeks, "dstorage: file opened");
    let id = store::FileId::of(&name, &file);
    let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), File::new(file, seeks, id));
    put(out, file)
}

/// `(capacity, name, iid, out)`.
extern "system" fn create_status_array(
    _: Factory,
    capacity: u32,
    name: *const c_char,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    tracing::debug!(
        capacity,
        name = text(name),
        iid = iid_text(iid),
        "dstorage: status array"
    );
    let entries = (0..capacity).map(|_| AtomicI32::new(S_OK)).collect();
    let timing = status_timing_enabled().then(|| {
        (0..capacity).map(|_| Mutex::new(StatusTiming::default())).collect()
    });
    let array = Instance::create(
        Object::new("dstorage status array", &STATUS_VTABLE),
        StatusArray { entries, timing },
    );
    put(out, array)
}

/// The queue's description: as in 2020 (source type, capacity, priority,
/// name), plus a field the title sets to 1.
#[repr(C)]
struct QueueDesc {
    source_type: u64,
    capacity: u16,
    priority: i8,
    name: *const c_char,
    unknown: u64,
}

extern "system" fn create_queue(
    _: Factory,
    desc: *const QueueDesc,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    // SAFETY: the title passes its description (null tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    let name = text(desc.name);
    tracing::debug!(
        source = desc.source_type,
        capacity = desc.capacity,
        priority = desc.priority,
        name,
        unknown = desc.unknown,
        iid = iid_text(iid),
        "dstorage: queue"
    );
    let Some(scheduler) = scheduler() else {
        return E_OUTOFMEMORY;
    };
    let mut lanes = scheduler.lock();
    let id = lanes.next_id;
    lanes.next_id += 1;
    let lane = Lane::new(desc.priority, desc.capacity);
    lanes.lanes.insert(id, lane);
    drop(lanes);
    put(
        out,
        Instance::create(Object::new("dstorage queue", &QUEUE_VTABLE), Queue { id }),
    )
}

fn staging_override() -> Option<u64> {
    static BYTES: OnceLock<Option<u64>> = OnceLock::new();
    *BYTES.get_or_init(|| {
        std::env::var("LARP_DSTORAGE_STAGING_MB")
            .or_else(|_| std::env::var("DARNER_DSTORAGE_STAGING_MB"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|mb| mb.clamp(16, 512) << 20)
    })
}

/// The title asks for 32 MiB and stops if this fails.
extern "system" fn set_staging_buffer_size(_: Factory, size: u32) -> HRESULT {
    let effective = staging_override().unwrap_or_else(|| u64::from(size));
    tracing::debug!(requested = size, effective, "dstorage: staging buffer size");
    if let Some(scheduler) = scheduler() {
        scheduler.lock().staging = effective;
    }
    S_OK
}

fn text(name: *const c_char) -> String {
    if name.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated name from the title.
    unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned()
}

static FACTORY_VTABLE: Methods<16> = Methods([
    missing::<0> as *const (),
    add_ref as *const (),
    add_ref as *const (),
    missing::<3> as *const (),            // 0x18 (2020: queue creation)
    open_file as *const (),               // 0x20
    create_status_array as *const (),     // 0x28
    missing::<6> as *const (),            // 0x30 (2020: CPU affinity)
    missing::<7> as *const (),            // 0x38 (2020: debug flags)
    set_staging_buffer_size as *const (), // 0x40
    missing::<9> as *const (),
    create_queue as *const (), // 0x50
    missing::<11> as *const (),
    missing::<12> as *const (),
    missing::<13> as *const (),
    missing::<14> as *const (),
    missing::<15> as *const (),
]);

// Files.

struct File {
    file: std::fs::File,
    /// Handles the workers read through, reopened from `file` and given
    /// back after each read. A synchronous handle runs one read at a time,
    /// so workers sharing `file` would wait for each other's reads.
    readers: Mutex<Vec<std::fs::File>>,
    /// No more handles are opened: `file` is on a drive that seeks (or one
    /// the host can't tell), or the host refused to reopen it. Reads that
    /// find `readers` empty go through `file`, one at a time as before.
    no_readers: AtomicBool,
    /// What the decoded-result store knows it by (`None`: its size and
    /// time could not be read; nothing of it is stored).
    id: Option<store::FileId>,
}

impl File {
    /// `seeks`: whether the drive under `file` pays for seeks (`None`: the
    /// host can't tell). Reads go side by side only where it's known not to.
    fn new(file: std::fs::File, seeks: Option<bool>, id: Option<store::FileId>) -> Self {
        File { file, readers: Mutex::new(Vec::new()), no_readers: AtomicBool::new(seeks != Some(false)), id }
    }

    /// A handle of its own for one read: a returned one, else `file`
    /// reopened (`None` if the host refuses; read through `file` then).
    fn reader(&self) -> Option<std::fs::File> {
        if let Some(reader) = self.readers.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            return Some(reader);
        }
        if self.no_readers.load(Ordering::Relaxed) {
            return None;
        }
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, ReOpenFile};
        const GENERIC_READ: u32 = 0x8000_0000;
        // SAFETY: `file` is an open handle; the new one is ours alone.
        let handle = unsafe { ReOpenFile(self.file.as_raw_handle(), GENERIC_READ, FILE_SHARE_READ, 0) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            if !self.no_readers.swap(true, Ordering::Relaxed) {
                tracing::debug!(error = %std::io::Error::last_os_error(), "dstorage: reopening a file failed");
            }
            return None;
        }
        // SAFETY: a handle we just opened and nobody else owns.
        Some(unsafe { std::fs::File::from_raw_handle(handle) })
    }
}

/// Whether the drive under `file` pays for seeks (a spinning disk), where
/// reads side by side could cost more seeks than they save. `None` if the
/// host can't tell.
fn seek_penalty(file: &std::fs::File) -> Option<bool> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFinalPathNameByHandleW, OPEN_EXISTING, VOLUME_NAME_GUID,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_PROPERTY_QUERY,
        StorageDeviceSeekPenaltyProperty,
    };
    // `\\?\Volume{...}\the\path`: the volume is the part before the 4th `\`.
    let mut path = vec![0u16; 512];
    loop {
        // SAFETY: `path` holds `path.len()` characters.
        let n = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), path.as_mut_ptr(), path.len() as u32, VOLUME_NAME_GUID)
        } as usize;
        match n {
            0 => return None,
            n if n >= path.len() => path.resize(n + 1, 0),
            n => break path.truncate(n),
        }
    }
    let end = path.iter().enumerate().filter(|&(_, &c)| c == u16::from(b'\\')).nth(3)?.0;
    path.truncate(end);
    path.push(0);
    // SAFETY: a NUL-terminated path; no access is asked, only queries.
    let handle = unsafe {
        CreateFileW(path.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: a handle we just opened and nobody else owns; closed on drop.
    let volume = unsafe { std::fs::File::from_raw_handle(handle) };
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut size = 0u32;
    // SAFETY: both buffers are the sizes passed; the call is synchronous.
    let ok = unsafe {
        DeviceIoControl(
            volume.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            size_of_val(&query) as u32,
            (&raw mut answer).cast(),
            size_of_val(&answer) as u32,
            &mut size,
            std::ptr::null_mut(),
        )
    };
    (ok != 0 && size as usize >= size_of_val(&answer)).then_some(answer.IncursSeekPenalty)
}

static FILE_VTABLE: Methods<8> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<File> as *const (),
    release::<File> as *const (),
    missing::<3> as *const (),
    missing::<4> as *const (),
    missing::<5> as *const (),
    missing::<6> as *const (),
    missing::<7> as *const (),
]);

// Status arrays.

struct StatusArray {
    entries: Box<[AtomicI32]>,
    timing: Option<Box<[Mutex<StatusTiming>]>>,
}

#[derive(Default)]
struct StatusTiming {
    submitted: Option<std::time::Instant>,
    first_ask: Option<std::time::Instant>,
    complete: Option<std::time::Instant>,
    class: usize,
}

fn status_timing_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("LARP_PERF_TRACE").is_some_and(|value| value == "1"))
}

impl StatusArray {
    fn update_timing(&self, index: usize, update: impl FnOnce(&mut StatusTiming)) {
        if let Some(timing) = self.timing.as_ref().and_then(|slots| slots.get(index)) {
            update(&mut timing.lock().unwrap_or_else(|e| e.into_inner()));
        }
    }
}

// One set per priority, with no allocation or per-request log traffic.
static STATUS_TIMING: [Mutex<StatusTimingTotals>; 4] =
    [const { Mutex::new(StatusTimingTotals::new()) }; 4];

struct StatusTimingTotals {
    observed: u64,
    asked_pending: u64,
    completed: u64,
    max_first_ask_us: u64,
    max_complete_us: u64,
    max_after_ask_us: u64,
}

impl StatusTimingTotals {
    const fn new() -> Self {
        Self { observed: 0, asked_pending: 0, completed: 0,
            max_first_ask_us: 0, max_complete_us: 0, max_after_ask_us: 0 }
    }
}

fn status_timing_report() {
    for (class, totals) in STATUS_TIMING.iter().enumerate() {
        let totals = {
            let mut totals = totals.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *totals, StatusTimingTotals::new())
        };
        if totals.observed != 0 || totals.completed != 0 {
            tracing::info!(priority = class as i8 - 1, observed = totals.observed,
                asked_pending = totals.asked_pending, completed = totals.completed,
                max_first_ask_us = totals.max_first_ask_us, max_complete_us = totals.max_complete_us,
                max_after_ask_us = totals.max_after_ask_us, "perf trace: storage batch status timings");
        }
    }
}

type Array = *mut Instance<StatusArray>;

/// The result of the requests before entry `index`: pending, the first
/// failure, or success.
extern "system" fn status_result(this: Array, index: u32) -> HRESULT {
    // SAFETY: an array we created and the title still holds.
    let array = &unsafe { &*this }.state;
    let result = array.entries.get(index as usize)
        .map_or(E_INVALIDARG, |e| e.load(Ordering::Acquire));
    array.update_timing(index as usize, |timing| {
        if timing.first_ask.is_some() {
            return;
        }
        let Some(submitted) = timing.submitted else { return };
        let now = std::time::Instant::now();
        timing.first_ask = Some(now);
        let mut totals = STATUS_TIMING[timing.class].lock().unwrap_or_else(|e| e.into_inner());
        totals.observed += 1;
        totals.asked_pending += u64::from(timing.complete.is_none());
        totals.max_first_ask_us = totals.max_first_ask_us.max(now.duration_since(submitted).as_micros() as u64);
    });
    result
}

/// The title polls this (entry 0, a `Sleep(1)` loop) and never
/// reads the result itself.
extern "system" fn is_complete(this: Array, index: u32) -> bool {
    status_result(this, index) != E_PENDING
}

static STATUS_VTABLE: Methods<5> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<StatusArray> as *const (),
    release::<StatusArray> as *const (),
    is_complete as *const (),   // 0x18
    status_result as *const (), // 0x20
]);

// Queues.

/// A queue object: its lane in the scheduler.
struct Queue {
    id: u64,
}

impl Drop for Queue {
    fn drop(&mut self) {
        close_lane(self.id);
    }
}

type QueueRef = *const Instance<Queue>;

/// Every queue's requests, run by a pool of workers.
struct Scheduler {
    lanes: Mutex<Lanes>,
    /// Lock-free 64 KiB page tracker mirroring `lanes.destinations`.
    in_flight: std::sync::Arc<destinations::InFlightTracker>,
    /// Requests to start, or staging space freed.
    work: Condvar,
    /// A request finished (for full queues and `close`).
    finished: Condvar,
}

/// Priority weights per class (low, normal, high and real-time), as the
/// console's: about 10x per level, counted against request sizes.
const PRIORITY_CLASSES: usize = 4;
const COST: [u64; PRIORITY_CLASSES] = [1000, 100, 10, 1];
/// The console's default staging buffer.
const STAGING: u64 = 32 << 20;
/// Maximum smaller requests that may bypass a blocked minimum-virtual-time
/// winner before `Lanes::start` pauses bypasses so in-flight staging drains.
const MAX_HOL_BYPASS: usize = 4;

#[derive(Clone, Copy)]
struct BlockedWinner {
    lane: u64,
    seq: u64,
    bypasses: usize,
}

/// The most file bytes one merged read covers ([`Lanes::start_merged`]).
const MERGE_MAX: u64 = 4 << 20;
/// A gap between two reads of a file that one read still spans: reading a few unused bytes costs
/// a SATA disk less than another request.
const MERGE_GAP: u64 = 64 << 10;

/// Whether `next` continues `last`: both read the same file, `next` starting at most
/// [`MERGE_GAP`] past where `last` ends.
fn continues(last: &Request, next: &Request) -> bool {
    let from_file = |r: &Request| r.options & MEMORY_SOURCE == 0 && r.options & PAGE_DESTINATION == 0;
    let end = last.offset + u64::from(last.source_size);
    from_file(last) && from_file(next) && last.source == next.source && (end..=end + MERGE_GAP).contains(&next.offset)
}

/// `LARP_DSTORAGE_MERGE=0`: every request reads the disk on its own, as before.
fn merges() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LARP_DSTORAGE_MERGE").is_none_or(|v| v != "0");
        tracing::info!(on, "dstorage: contiguous reads of a file merged into one disk read (LARP_DSTORAGE_MERGE)");
        on
    })
}

/// Reads one merged disk read served, and the requests in them.
static MERGED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];
/// Source bytes of requests merged reads left out, their results being held ([`held`]); one let
/// go before its turn is counted and read all the same.
static HELD_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Disk reads issued for file requests, merged ones included.
static FILE_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    /// The bytes of the merged read this worker is serving: the file object, where they start
    /// in it, and the bytes ([`run_merged`], [`read_from`]).
    static SPAN: std::cell::RefCell<Option<(usize, u64, Vec<u8>)>> = const { std::cell::RefCell::new(None) };
}

struct Lanes {
    lanes: HashMap<u64, Lane>,
    destinations: destinations::Destinations,
    next_id: u64,
    /// Submission order over all queues.
    next_seq: u64,
    /// Bytes of staging held by running requests, and the limit.
    staged: u64,
    staging: u64,
    /// A start waited for staging space since the last finish.
    starved: bool,
    /// Blocked minimum-virtual-time winner and its bypass count for HoL fairness.
    blocked: Option<BlockedWinner>,
    /// Weighted round robin: each class's virtual time (bytes × cost), and
    /// the time of the last start; within a class, the lane clock of the
    /// last start.
    clock: [u64; PRIORITY_CLASSES],
    now: u64,
    lane_now: [u64; PRIORITY_CLASSES],
    /// The order reads of one class start in ([`order_oldest`]).
    oldest: bool,
}

/// A queue's requests in the scheduler.
struct Lane {
    class: usize,
    capacity: usize,
    /// Bytes started, for round robin among the lanes of a class.
    clock: u64,
    /// Enqueued, not yet submitted.
    unsubmitted: Vec<Command>,
    /// Submitted, by sequence number: reads not started (with when they
    /// were submitted, and their destination: [`Command::Read`]), status
    /// entries not written, reads running, and failures not yet reported.
    reads: VecDeque<(u64, QueuedRequest, Stamp, Option<Destination>)>,
    statuses: VecDeque<(u64, Status)>,
    /// Reads running, each with its destination range if it names an
    /// address ([`Request::address_destination`]).
    running: BTreeMap<u64, Option<(usize, usize)>>,
    failures: BTreeMap<u64, HRESULT>,
    closed: bool,
}

// SAFETY: requests point into title memory and our own objects; file sources
// and status arrays count their references atomically, and title buffers stay
// valid until the title has seen them complete.
unsafe impl Send for Lane {}

/// A read a worker runs.
struct Job {
    lane: u64,
    seq: u64,
    request: QueuedRequest,
    /// Its destination ([`Command::Read`]), taken when it has run.
    into: Option<Destination>,
    staging: u64,
    queued: Stamp,
}

// SAFETY: as for `Lane`.
unsafe impl Send for Job {}

#[cfg(windows)]
fn total_ram_gib() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` is initialized to the struct size and Windows fills the buffer.
    (unsafe { GlobalMemoryStatusEx(&mut mem) } != 0).then_some(mem.ullTotalPhys >> 30)
}

#[cfg(not(windows))]
fn total_ram_gib() -> Option<u64> {
    None
}

/// Physical-RAM worker tiers matching `larp_gpu::pipeline::make::memory_cap`.
///
/// Unset `LARP_DSTORAGE_WORKERS` shares system RAM with concurrent host
/// D3D12 pipeline compilation (~400–600 MiB working set per compile worker,
/// capped by the same tiers) and DirectStorage staging (`STAGING` = 32 MiB
/// default, plus per-worker decode allocations and thread stacks). Bounding
/// default decompression workers to `memory_cap(ram_gib)` (4 at <=16 GiB,
/// 6 at <=24 GiB, 12 at <=32 GiB, 16 at <=64 GiB, 24 above, 8 if unknown;
/// `GlobalMemoryStatusEx` rounds `ullTotalPhys >> 30` down, so 16/24/32/64 GiB
/// hosts typically report 15/23/31/63 GiB) prevents thread/allocator pressure
/// on high-core-count, 16–32 GiB PCs while workers run at
/// `THREAD_PRIORITY_BELOW_NORMAL`. Explicit `LARP_DSTORAGE_WORKERS` /
/// `DARNER_DSTORAGE_WORKERS` stays uncapped by RAM (`clamp(1, 64)`).
fn memory_cap(ram_gib: Option<u64>) -> usize {
    match ram_gib {
        Some(gb) if gb <= 16 => 4,
        Some(gb) if gb <= 24 => 6,
        Some(gb) if gb <= 32 => 12,
        Some(gb) if gb <= 64 => 16,
        Some(_) => 24,
        None => 8,
    }
}

fn dstorage_workers_for(ram_gib: Option<u64>, parallelism: usize) -> usize {
    if parallelism <= 6 && ram_gib.is_some_and(|gb| gb <= 16) {
        return parallelism.clamp(1, 2);
    }
    parallelism.max(1).min(memory_cap(ram_gib))
}

/// How many workers decode while sharing processors with the frame:
/// a quarter of logical CPUs, clamped to `2..=8`.
fn shared_workers(parallelism: usize) -> usize {
    (parallelism / 4).clamp(2, 8)
}

/// Worker count from `LARP_DSTORAGE_WORKERS` / `DARNER_DSTORAGE_WORKERS`:
/// - `auto`: [`shared_workers`], capped at `default.max(1)` so low-RAM caps still hold.
/// - integer: itself, clamped to `1..=64` (not capped by RAM).
/// - unset / invalid: `default`.
fn workers_from(value: Option<&str>, parallelism: usize, default: usize) -> usize {
    match value.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("auto") => {
            shared_workers(parallelism).min(default.max(1))
        }
        Some(v) => v.parse::<usize>().map_or(default, |n| n.clamp(1, 64)),
        None => default,
    }
}

/// Win32 thread priority for DirectStorage workers (`LARP_DSTORAGE_PRIORITY`),
/// clamped to `-2..=2` (defaults to `-1` = `THREAD_PRIORITY_BELOW_NORMAL`).
fn priority_from(value: Option<&str>) -> i32 {
    value
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(-1)
        .clamp(-2, 2)
}

/// The scheduler, with its workers started on first use; `None` if not
/// even one worker could start.
fn scheduler() -> Option<&'static Scheduler> {
    static SCHEDULER: OnceLock<Option<Scheduler>> = OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();
    let scheduler = SCHEDULER
        .get_or_init(|| {
            let destinations = destinations::Destinations::default();
            let in_flight = destinations.tracker();
            Some(Scheduler {
                lanes: Mutex::new(Lanes {
                    lanes: HashMap::new(),
                    destinations,
                    next_id: 0,
                    next_seq: 0,
                    staged: 0,
                    staging: staging_override().unwrap_or(STAGING),
                    starved: false,
                    blocked: None,
                    clock: [0; PRIORITY_CLASSES],
                    now: 0,
                    lane_now: [0; PRIORITY_CLASSES],
                    oldest: order_oldest(),
                }),
                in_flight,
                work: Condvar::new(),
                finished: Condvar::new(),
            })
        })
        .as_ref()?;
    STARTED.call_once(|| {
        let parallelism = std::thread::available_parallelism().map_or(4, |n| n.get());
        let default_workers = dstorage_workers_for(total_ram_gib(), parallelism);
        let asked = std::env::var("LARP_DSTORAGE_WORKERS")
            .or_else(|_| std::env::var("DARNER_DSTORAGE_WORKERS"))
            .ok();
        let workers = workers_from(asked.as_deref(), parallelism, default_workers);
        let priority = priority_from(std::env::var("LARP_DSTORAGE_PRIORITY").ok().as_deref());
        let started = (0..workers)
            .filter(|i| {
                std::thread::Builder::new()
                    .name(format!("dstorage {i}"))
                    .spawn(move || {
                        if priority != 0
                            && std::env::var_os("LARP_THREAD_PRIORITY").is_none_or(|v| v != "0")
                        {
                            // SAFETY: plain current-thread scheduling hint.
                            unsafe {
                                windows_sys::Win32::System::Threading::SetThreadPriority(
                                    windows_sys::Win32::System::Threading::GetCurrentThread(),
                                    priority,
                                );
                            }
                        }
                        work(scheduler);
                    })
                    .is_ok()
            })
            .count();
        tracing::info!(
            workers = started,
            asked = asked.as_deref(),
            priority,
            order = if order_oldest() { "oldest" } else { "fair" },
            wake = if wake_one() { "one" } else { "all" },
            "dstorage: workers (LARP_DSTORAGE_WORKERS, LARP_DSTORAGE_PRIORITY, LARP_DSTORAGE_ORDER, LARP_DSTORAGE_WAKE)"
        );
        #[cfg(feature = "diagnostics")]
        larp_gpu::on_report(stats::report);
        if status_timing_enabled() {
            larp_gpu::on_report(status_timing_report);
        }
    });
    Some(scheduler)
}

impl Scheduler {
    fn lock(&self) -> MutexGuard<'_, Lanes> {
        self.lanes.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Keeps BCPack requests' decoded bytes in `dir` (a folder of the cache)
/// across runs ([`store`]).
pub fn use_cache(dir: std::path::PathBuf) {
    store::open(dir);
}

/// Requests waiting for a worker and running, over every queue.
#[cfg(feature = "diagnostics")]
fn depth_now() -> (usize, usize) {
    let Some(scheduler) = scheduler() else {
        return (0, 0);
    };
    let lanes = scheduler.lock();
    lanes
        .lanes
        .values()
        .fold((0, 0), |(w, r), l| (w + l.reads.len(), r + l.running.len()))
}

/// A two-valued switch, read where it is used: true for `default` (also
/// unset, or neither value: one warning), false for `other`.
fn switch_is(name: &str, default: &str, other: &str) -> bool {
    match std::env::var(name).as_deref().map(str::trim) {
        Ok(v) if v == other => false,
        Ok(v) if v != default => {
            tracing::warn!(
                "dstorage: {name}={v} is neither {default} nor {other}; {default} is used"
            );
            true
        }
        _ => true,
    }
}

/// `LARP_DSTORAGE_ORDER` (read once): in which order the workers start the
/// reads of queues of one priority. `fair` (the default here): the queue
/// that has started the fewest bytes first, as before. `oldest`: the oldest
/// submitted batch first, and in each batch its costliest reads first
/// ([`cost`]). DropItLikeItsHot (larp-dilih 1.2.4.2) has `oldest` by default;
/// not here, where a batch's reads that continue each other in one file are
/// merged into one disk read ([`Lanes::start_merged`], `LARP_DSTORAGE_MERGE`)
/// and reordering them by cost splits such runs: untried together.
///
/// Why (DropItLikeItsHot d0150b1d7, from ReVIctory f49e421 by zeex64): the
/// title's queues are the slots of one batch ring, and it retires the ring in
/// order (it asks the oldest batch whether it is done and stops at the first
/// that is not), once or twice a frame. A batch done before an older one is
/// not seen until that one is, and the next texture job list waits on the
/// pages of a batch not seen done. Shared fairly between the batches in
/// flight, the workers made every one of them finish late when they were all
/// busy; oldest first finishes each in the ring's order, as soon as it can.
/// The weighted round robin between priorities is kept.
fn order_oldest() -> bool {
    static OLDEST: OnceLock<bool> = OnceLock::new();
    *OLDEST.get_or_init(|| !switch_is("LARP_DSTORAGE_ORDER", "fair", "oldest"))
}

/// `LARP_DSTORAGE_WAKE` (read once): how many idle workers a submit wakes.
/// `all` (the default): every worker, as before. `one`: one per read it adds,
/// at most. Back to `all` by default after a run on `one` sat at the loading
/// screen with no texture decoded for 4.5 minutes (N12-124-long20, 1 of 14
/// runs): a lost wake is suspected until shown otherwise.
fn wake_one() -> bool {
    static ONE: OnceLock<bool> = OnceLock::new();
    *ONE.get_or_init(|| !switch_is("LARP_DSTORAGE_WAKE", "all", "one"))
}

/// Workers waiting in `work` for something to start (changed under the
/// scheduler's lock; one woken counts until it has the lock again, so this
/// never counts fewer than are waiting).
static IDLE_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Wakes workers for `reads` reads just added ([`wake_one`]); called with the
/// scheduler's lock held. No wake is lost: a woken worker that finds its read
/// taken waits again, and a busy one looks for the next read before it waits.
fn wake(scheduler: &Scheduler, reads: usize) {
    if !wake_one() {
        scheduler.work.notify_all();
        return;
    }
    for _ in 0..reads.min(IDLE_WORKERS.load(Ordering::Relaxed)) {
        scheduler.work.notify_one();
    }
}

/// What a read is thought to cost a worker, in nanoseconds, for the order of
/// a batch's reads ([`order_oldest`]). larp measures no per-codec rate it
/// could ask here (`LARP_DSTORAGE_STAGES` times the phases, for the log), so
/// these are DropItLikeItsHot's, measured on one thread on the title's own
/// streams: a read about 2 ns a byte (between the host's file cache and the
/// disk) and the decode by bytes out (zlib 860 MB/s; BCPack BC1/BC4 244,
/// BC3/BC5 224, BC6/BC7 about 140). The few multi-megabyte BC7 levels are
/// what keep a batch running longest: started first, the batch's other reads
/// run beside them instead of after. A hit in the decoded-result store
/// ([`store`]) costs far less than this says; it only starts earlier.
fn cost(request: &Request) -> u64 {
    let options = request.options;
    let read = if options & MEMORY_SOURCE != 0 {
        0
    } else {
        2 * u64::from(request.source_size) + 50_000
    };
    // Picoseconds a byte out.
    let per_byte = match ((options & BCPACK) >> 1, options & ZLIB != 0) {
        (0, true) => 1_200,
        (0, false) => 0,
        (bc, zlib) => {
            let bc = match bc {
                1 | 4 => 4_100,
                3 | 5 => 4_500,
                _ => 7_400,
            };
            // The zlib stage inflates the packed stream, smaller than the blocks.
            bc + if zlib { 800 } else { 0 }
        }
    };
    read + u64::from(request.destination_size) * per_byte / 1000
}

/// A worker: runs the next read of the most deserving queue.
/// Thread priority is configured by the spawner using `LARP_DSTORAGE_PRIORITY`
/// (honoring `LARP_THREAD_PRIORITY=0`).
fn work(scheduler: &'static Scheduler) {
    let mut lanes = scheduler.lock();
    loop {
        let Some(mut jobs) = lanes.start_merged() else {
            IDLE_WORKERS.fetch_add(1, Ordering::Relaxed);
            lanes = scheduler.work.wait(lanes).unwrap_or_else(|e| e.into_inner());
            IDLE_WORKERS.fetch_sub(1, Ordering::Relaxed);
            continue;
        };
        drop(lanes);
        run_merged(scheduler, &mut jobs);
        lanes = scheduler.lock();
    }
}

/// A job ran: its status is written now, as when every read ran on its own. A merged run's
/// statuses are not held back for the reads after it (with them held, the title saw its
/// earlier reads complete later than before, and the GPU's copies of its memory went stale
/// in 2 of 5 runs).
fn finished(scheduler: &'static Scheduler, job: &Job, result: Result<(), HRESULT>) {
    let mut lanes = scheduler.lock();
    lanes.finish(job, result);
    if std::mem::take(&mut lanes.starved) {
        scheduler.work.notify_all();
    }
    drop(lanes);
    scheduler.finished.notify_all();
}

/// `LARP_DSTORAGE_MERGE_HELD=0`: a merged read covers every request of its run, those whose
/// results the caches hold as well, as before 1.3.59.
fn skips_held() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LARP_DSTORAGE_MERGE_HELD").is_none_or(|v| v != "0");
        tracing::info!(on, "dstorage: merged reads leave out what the caches hold (LARP_DSTORAGE_MERGE_HELD)");
        on
    })
}

/// Whether `request`'s result is in the RAM cache or the store.
fn held(request: &Request) -> bool {
    // What [`execute`] refuses may name no file, or one given back since: it is not looked at.
    if request.options == 0 || request.options & !(ZLIB | BCPACK) != 0 || request.source.is_null() {
        return false;
    }
    let Some(file) = file_id(request) else { return false };
    match request.options {
        o if o & BCPACK == 0 => ram::on() && ram::holds(&store::Key::of(file, request)),
        _ => !store::check() && store::holds(request, file),
    }
}

/// From the first request of a run that is not held to the last, if any.
fn to_read(held: impl Iterator<Item = bool>) -> Option<std::ops::Range<usize>> {
    let mut wanted = None;
    for (i, held) in held.enumerate() {
        if !held {
            wanted = Some(wanted.map_or(i, |w: std::ops::Range<usize>| w.start)..i + 1);
        }
    }
    wanted
}

/// Runs `jobs` (one, or reads that continue each other in one file, [`Lanes::start_merged`]):
/// the span they read comes off the disk in one read, which their own reads are then served from
/// ([`read_from`]). A span that does not read leaves each to read on its own.
fn run_merged(scheduler: &'static Scheduler, jobs: &mut [Job]) {
    // Those whose results are held already read nothing ([`held`]): the span is of the others.
    // One let go before its turn reads on its own ([`read_from`]).
    let several = jobs.len() > 1;
    let wanted = if several { to_read(jobs.iter().map(|j| skips_held() && held(&j.request))) } else { None };
    if several {
        let bytes = |jobs: &[Job]| jobs.iter().map(|j| u64::from(j.request.source_size)).sum::<u64>();
        HELD_BYTES.fetch_add(bytes(jobs) - wanted.clone().map_or(0, |w| bytes(&jobs[w])), Ordering::Relaxed);
    }
    if let Some(jobs) = wanted.map(|w| &jobs[w])
        && jobs.len() > 1
    {
        let (first, last) = (&jobs[0].request, &jobs[jobs.len() - 1].request);
        let start = first.offset;
        let mut span = vec![0; (last.offset + u64::from(last.source_size) - start) as usize];
        let probe = Request { offset: start, source_size: span.len() as u32, ..**first };
        if recover_job(jobs[0].lane, jobs[0].seq, "merged read", || read_from(&probe, &mut span)).is_ok() {
            MERGED[0].fetch_add(1, Ordering::Relaxed);
            MERGED[1].fetch_add(jobs.len() as u64, Ordering::Relaxed);
            SPAN.set(Some((first.source as usize, start, span)));
        }
    }
    for job in jobs.iter_mut() {
        let result = run_one(scheduler, job);
        finished(scheduler, job, result);
    }
    SPAN.set(None);
    say_merges();
}

/// Preserve the worker and report the fault through the request's normal
/// completion path. The closure owns the request-side work, not scheduler state.
fn recover_job<T>(lane: u64, seq: u64, phase: &'static str, run: impl FnOnce() -> Result<T, HRESULT>) -> Result<T, HRESULT> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(result) => result,
        Err(_) => {
            tracing::error!(lane, seq, phase, "DirectStorage request panicked");
            Err(0x8000_4005u32 as HRESULT) // E_FAIL
        }
    }
}

/// Runs one job's request into its destination.
fn run_one(scheduler: &'static Scheduler, job: &mut Job) -> Result<(), HRESULT> {
    stats::started(job.queued);
    let mut result = recover_job(job.lane, job.seq, "execute", || execute(&job.request, job.into.as_ref()));
    // Release source staging budget before synchronous mip landing so another
    // queued read can enter staging without waiting on GPU upload scheduling.
    if matches!(job.into, Some(Destination::Buffer(_))) && job.staging > 0 {
        let mut lanes = scheduler.lock();
        lanes.release_staging(job);
        if std::mem::take(&mut lanes.starved) {
            scheduler.work.notify_all();
        }
    }
    // A read into a mip handle's transient buffer: its bytes are in
    // (or failed), and the buffer it completes is detiled and its copy
    // queued here, before the status entry after it is written
    // (`Lanes::finish`): a view the title writes after the status never
    // names a level whose copy is not queued. Its hold on the buffer's
    // memory goes with it.
    if let Some(into) = job.into.take() {
        if let Err(hr) = recover_job(job.lane, job.seq, "land mip", || {
            larp_gpu::mips::landed(into, result.is_ok());
            Ok(())
        }) {
            result = Err(hr);
        }
    }
    stats::finished(&job.request, *result.as_ref().unwrap_or(&Served::Failed));
    // Release the file handle before taking the scheduler lock and before
    // Lanes::finish publishes status completion.
    job.request.release_file();
    result.map(drop)
}

#[test]
fn a_panicking_storage_request_reports_failure_and_the_lane_can_continue() {
    assert_eq!(recover_job::<()>(1, 2, "test", || panic!("request fault")), Err(0x8000_4005u32 as HRESULT));
    assert_eq!(recover_job(1, 3, "test", || Ok(7)), Ok(7));
}

/// How often the merge counts are said, in seconds.
const MERGE_REPORT_S: u64 = 60;

/// Says the disk reads and what merging saved, at most every [`MERGE_REPORT_S`].
fn say_merges() {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    if last.is_some_and(|t| now.duration_since(t).as_secs() < MERGE_REPORT_S) {
        return;
    }
    let first = last.is_none();
    *last = Some(now);
    if first {
        return;
    }
    let (merged, served, reads) =
        (MERGED[0].load(Ordering::Relaxed), MERGED[1].load(Ordering::Relaxed), FILE_READS.load(Ordering::Relaxed));
    tracing::info!(
        disk_reads = reads,
        served_by_merged_reads = served,
        merged_disk_reads = merged,
        left_out_mb = HELD_BYTES.load(Ordering::Relaxed) >> 20,
        "dstorage: disk reads since the start, the requests merged disk reads served, and those merged reads"
    );
    ram::report();
}

impl Lanes {
    /// Starts the next read of the class with the least virtual time, from
    /// its lane that has started the fewest bytes, if the staging buffer
    /// has room for it (or nothing else holds any). If the winning lane's
    /// front request exceeds remaining staging, allows up to `MAX_HOL_BYPASS`
    /// smaller front requests from other lanes to bypass, then pauses bypasses
    /// until in-flight staging drains enough for the blocked winner (or
    /// `staged == 0` for oversized requests).
    fn start(&mut self) -> Option<Job> {
        if let Some(blocked) = self.blocked {
            let still_front = self
                .lanes
                .get(&blocked.lane)
                .and_then(|l| l.reads.front())
                .is_some_and(|(seq, ..)| *seq == blocked.seq);
            if !still_front {
                self.blocked = None;
            }
        }

        let clock = self.clock;
        let staged = self.staged;
        let staging = self.staging;
        // A lane's first read is of its oldest batch, whose reads are
        // numbered between that batch's submit and the next ([`Lanes::submit`]),
        // so the first reads' numbers order the lanes' oldest batches.
        let oldest = self.oldest;
        // On equal service debt the more urgent class goes first (a higher
        // DirectStorage priority is a higher class): through 1.3.43 the
        // background class won the tie, so a burst of background reads filled
        // staging ahead of the road's urgent ones (tequila 93ae8fc6a).
        let key = |l: &Lane, seq: u64| {
            let within = if oldest { seq } else { l.clock };
            (clock[l.class], std::cmp::Reverse(l.class), within, seq)
        };
        let fits = |bytes: u64| staged == 0 || staged.saturating_add(bytes) <= staging;

        let (_, winner_id, winner_seq, winner_staging) = self
            .lanes
            .iter()
            .filter_map(|(&id, l)| {
                let (seq, req, _, _) = l.reads.front()?;
                Some((key(l, *seq), id, *seq, staging_bytes(req)))
            })
            .min_by_key(|&(k, _, _, _)| k)?;

        let id = if fits(winner_staging) {
            if self.blocked.is_some_and(|b| b.seq == winner_seq) {
                self.blocked = None;
            }
            winner_id
        } else {
            // Preserve accumulated bypasses if another blocked leader takes
            // over while `staged > 0` so alternating leaders cannot starve.
            let bypasses = self.blocked.map_or(0, |b| b.bypasses);
            if self.blocked.is_none_or(|b| b.seq != winner_seq) {
                self.blocked = Some(BlockedWinner {
                    lane: winner_id,
                    seq: winner_seq,
                    bypasses,
                });
            }
            if bypasses >= MAX_HOL_BYPASS {
                self.starved = true;
                stats::refused();
                return None;
            }
            let Some(bypass_id) = self
                .lanes
                .iter()
                .filter_map(|(&id, l)| {
                    let (seq, req, _, _) = l.reads.front()?;
                    fits(staging_bytes(req)).then_some((key(l, *seq), id))
                })
                .min_by_key(|&(k, _)| k)
                .map(|(_, id)| id)
            else {
                self.starved = true;
                stats::refused();
                return None;
            };
            if let Some(blocked) = &mut self.blocked {
                blocked.bypasses += 1;
            }
            bypass_id
        };
        let lane = self.lanes.get_mut(&id)?;
        let class = lane.class;
        self.take_front(id, class)
    }

    /// [`Self::start`], and behind it the reads of the same lane that continue it in the same
    /// file ([`continues`]), up to [`MERGE_MAX`] bytes in all and while the staging buffer has
    /// room: one read of the disk serves them all ([`run_merged`]). Each is still a job of its own.
    fn start_merged(&mut self) -> Option<Vec<Job>> {
        let first = self.start()?;
        let (id, class) = (first.lane, self.lanes.get(&first.lane)?.class);
        let mut jobs = vec![first];
        if !merges() {
            return Some(jobs);
        }
        loop {
            let last = &jobs[jobs.len() - 1].request;
            let Some((_, next, _, _)) = self.lanes.get(&id).and_then(|l| l.reads.front()) else {
                break;
            };
            // Continuing first: only a read that continues the run lies past its start, so the span
            // below cannot go negative (a read back at an earlier offset overflowed it; release
            // builds wrapped to a huge span and stopped all the same).
            if !continues(last, next) {
                break;
            }
            let span = next.offset + u64::from(next.source_size) - jobs[0].request.offset;
            if span > MERGE_MAX || self.staged + staging_bytes(next) > self.staging {
                break;
            }
            let Some(job) = self.take_front(id, class) else {
                break;
            };
            jobs.push(job);
        }
        Some(jobs)
    }

    /// The first read of lane `id` (of class `class`), as a running job.
    fn take_front(&mut self, id: u64, class: usize) -> Option<Job> {
        let lane = self.lanes.get_mut(&id)?;
        let (seq, request, queued, into) = lane.reads.pop_front()?;
        let staging = staging_bytes(&request);
        lane.running.insert(seq, request.address_destination());
        self.staged += staging;
        let size = u64::from(request.destination_size.max(request.source_size)).max(1);
        self.now = self.clock[class];
        self.clock[class] += size * COST[class];
        self.lane_now[class] = lane.clock;
        lane.clock += size;
        Some(Job {
            lane: id,
            seq,
            request,
            into,
            staging,
            queued,
        })
    }

    fn release_staging(&mut self, job: &mut Job) {
        self.staged -= std::mem::take(&mut job.staging);
    }

    fn finish(&mut self, job: &Job, result: Result<(), HRESULT>) {
        self.staged -= job.staging;
        if let Some(lane) = self.lanes.get_mut(&job.lane) {
            if let Some(dest) = lane.running.remove(&job.seq) { self.destinations.remove(dest); }
            if let Err(hr) = result {
                lane.failures.insert(job.seq, hr);
            }
            lane.flush();
        }
    }

    /// Moves a queue's enqueued commands to the workers (on the title's
    /// Submit, or because the queue fills).
    ///
    /// Returns the reads it added. Each read keeps the number of its place
    /// in the queue (a status entry waits for every read numbered below it,
    /// and reports the first failure by number). With [`order_oldest`] the
    /// reads between two status entries (a batch) start costliest first:
    /// they are only reordered among themselves, batches stay in order, so a
    /// lane's first read is still of its oldest batch and numbered below that
    /// batch's status entry ([`Lane::flush`] asks only the first).
    fn submit(&mut self, id: u64) -> usize {
        let Some(class) = self.lanes.get(&id).map(|l| l.class) else {
            return 0;
        };
        // A class that had nothing waiting starts from now, not from the
        // credit it left behind.
        if !self
            .lanes
            .values()
            .any(|l| l.class == class && !l.reads.is_empty())
        {
            self.clock[class] = self.clock[class].max(self.now);
        }
        let Some(lane) = self.lanes.get_mut(&id) else {
            return 0;
        };
        if lane.reads.is_empty() {
            lane.clock = lane.clock.max(self.lane_now[class]);
        }
        let now = Stamp::now();
        let oldest = self.oldest;
        let before = lane.reads.len();
        // Where the reads of the batch being added start in `reads` (reads
        // submitted before without their status are left where they are).
        let mut batch = before;
        let costliest_first = |reads: &mut VecDeque<(u64, QueuedRequest, Stamp, Option<Destination>)>, from: usize| {
            if oldest && reads.len() - from > 1 {
                reads.make_contiguous()[from..].sort_by_key(|(_, r, ..)| std::cmp::Reverse(cost(r)));
            }
        };
        for command in lane.unsubmitted.drain(..) {
            let seq = self.next_seq;
            self.next_seq += 1;
            match command {
                Command::Read(request, into) => lane.reads.push_back((seq, request, now, into)),
                Command::Status(mut status) => {
                    costliest_first(&mut lane.reads, batch);
                    batch = lane.reads.len();
                    status.submitted = now;
                    status.update_timing(|timing| {
                        timing.submitted = Some(std::time::Instant::now());
                        timing.class = class;
                    });
                    lane.statuses.push_back((seq, status));
                }
            }
        }
        costliest_first(&mut lane.reads, batch);
        let added = lane.reads.len() - before;
        lane.flush();
        stats::depth(self.lanes.values().map(|l| l.reads.len()).sum());
        added
    }
}

impl Lane {
    fn new(priority: i8, capacity: u16) -> Lane {
        Lane {
            class: priority.clamp(-1, 2).wrapping_add(1) as usize,
            capacity: usize::from(capacity),
            clock: 0,
            unsubmitted: Vec::new(),
            reads: VecDeque::new(),
            statuses: VecDeque::new(),
            running: BTreeMap::new(),
            failures: BTreeMap::new(),
            closed: false,
        }
    }

    /// Requests and status entries held, submitted or not.
    fn entries(&self) -> usize {
        self.unsubmitted.len() + self.reads.len() + self.statuses.len() + self.running.len()
    }

    /// Writes the status entries whose earlier reads have all finished.
    fn flush(&mut self) {
        while let Some(&(seq, _)) = self.statuses.front() {
            let waiting = self.reads.front().map(|r| r.0);
            if waiting.into_iter().chain(self.running.first_key_value().map(|r| *r.0)).any(|s| s < seq) {
                return;
            }
            let Some((_, status)) = self.statuses.pop_front() else {
                return;
            };
            let later = self.failures.split_off(&seq);
            let first = std::mem::replace(&mut self.failures, later)
                .into_values()
                .next();
            status.update_timing(|timing| {
                let Some(submitted) = timing.submitted else { return };
                let now = std::time::Instant::now();
                timing.complete = Some(now);
                let mut totals = STATUS_TIMING[timing.class].lock().unwrap_or_else(|e| e.into_inner());
                totals.completed += 1;
                totals.max_complete_us = totals.max_complete_us.max(now.duration_since(submitted).as_micros() as u64);
                if let Some(asked) = timing.first_ask {
                    totals.max_after_ask_us = totals.max_after_ask_us.max(now.duration_since(asked).as_micros() as u64);
                }
            });
            status
                .entry()
                .store(first.unwrap_or(S_OK), Ordering::Release);
            stats::status_written(status.submitted);
        }
    }
}

/// Staging bytes a request holds while it runs: what it buffers between
/// the file and the destination. Plain file reads have a bounce buffer too;
/// zlib before BCPack also holds the inflated source alongside the input.
fn staging_bytes(request: &Request) -> u64 {
    let file = request.options & MEMORY_SOURCE == 0;
    let two_stages = request.options & ZLIB != 0 && request.options & BCPACK != 0;
    u64::from(file) * u64::from(request.source_size)
        + u64::from(two_stages) * u64::from(request.intermediate_size)
}

/// Notifies `larp_gpu::mips` that an unrun read's transient mip buffer failed
/// so its buffer and open mip-change counter are released. Must be called
/// without holding the scheduler lock.
fn drop_unrun(command: Command) {
    if let Command::Read(_, Some(into)) = command {
        larp_gpu::mips::landed(into, false);
    }
}

/// Ends a queue: what was not started is dropped, and this waits for the
/// reads already running (they write title memory).
fn close_lane(id: u64) {
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut dropped = Vec::new();
    let mut dropped_requests = Vec::new();
    let mut lanes = scheduler.lock();
    let Lanes { lanes: queues, destinations, .. } = &mut *lanes;
    let Some(lane) = queues.get_mut(&id) else {
        return;
    };
    lane.closed = true;
    for command in lane.unsubmitted.drain(..) {
        if let Command::Read(r, into) = command {
            destinations.remove(r.address_destination());
            dropped_requests.push(r);
            if let Some(into) = into {
                dropped.push(into);
            }
        }
    }
    for (_, r, _, into) in lane.reads.drain(..) {
        destinations.remove(r.address_destination());
        dropped_requests.push(r);
        if let Some(into) = into {
            dropped.push(into);
        }
    }
    lane.statuses.clear(); // releases their arrays
    while lanes.lanes.get(&id).is_some_and(|l| !l.running.is_empty()) {
        lanes = scheduler
            .finished
            .wait(lanes)
            .unwrap_or_else(|e| e.into_inner());
    }
    lanes.lanes.remove(&id);
    scheduler.finished.notify_all();
    drop(lanes);
    drop(dropped_requests);
    for into in dropped {
        larp_gpu::mips::landed(into, false);
    }
}

/// A read request as the title builds it, 0x48 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    options: u64,
    /// An address, or with `PAGE_DESTINATION` an array of 64 KiB page
    /// numbers (such a request fails, [`execute`]).
    destination: *mut c_void,
    /// With `PAGE_DESTINATION`, the low 16 bits are where in the first page
    /// the destination starts.
    _page_offset: u64,
    destination_size: u32,
    /// Our file object, or with `MEMORY_SOURCE` an address.
    source: *const c_void,
    offset: u64,
    source_size: u32,
    /// Compressed size between two decompression stages; unused here.
    intermediate_size: u32,
    /// Matched by cancellation; the title leaves it 0.
    tag: u64,
    name: *const c_char,
}

impl Request {
    /// The range of title memory the read writes, if it names it by address
    /// (not with `PAGE_DESTINATION`).
    fn address_destination(&self) -> Option<(usize, usize)> {
        (self.options & PAGE_DESTINATION == 0).then_some((self.destination as usize, self.destination_size as usize))
    }

    /// Our file object for a file-backed request (`None` for memory sources,
    /// unsupported options that never dereference `source`, or null).
    fn file_source(&self) -> Option<*mut Instance<File>> {
        (self.options & !(ZLIB | BCPACK) == 0 && !self.source.is_null())
            .then(|| self.source.cast_mut().cast())
    }
}

/// A queued read request, holding a reference on its file source (if any) so
/// releasing an `IDStorageFile` after enqueueing cannot free it while the
/// request is still queued or running.
struct QueuedRequest {
    request: Request,
    retained: bool,
}

impl QueuedRequest {
    fn new(request: Request) -> Self {
        let retained = if let Some(file) = request.file_source() {
            add_ref_instance(file);
            true
        } else {
            false
        };
        Self { request, retained }
    }

    #[cfg(test)]
    fn unretained(request: Request) -> Self {
        Self { request, retained: false }
    }

    /// Releases the held file reference early (outside the scheduler lock and
    /// before status completion is published).
    fn release_file(&mut self) {
        if std::mem::take(&mut self.retained)
            && let Some(file) = self.request.file_source()
        {
            self.request.source = std::ptr::null();
            release(file);
        }
    }
}

impl Drop for QueuedRequest {
    fn drop(&mut self) {
        self.release_file();
    }
}

impl std::ops::Deref for QueuedRequest {
    type Target = Request;

    fn deref(&self) -> &Request {
        &self.request
    }
}

/// Whether a read the layer serves, enqueued and not finished or dropped,
/// writes title memory in `[at, at + len)` by address: the streaming
/// allocator's question before it hands a released block out again
/// (`larp_gpu::pager` `install`).
pub fn destination_in_flight(at: usize, len: usize) -> bool {
    let Some(scheduler) = scheduler() else {
        return false;
    };
    match scheduler.in_flight.query(at, len) {
        destinations::InFlightQuery::None => false,
        destinations::InFlightQuery::Definite => true,
        destinations::InFlightQuery::Maybe => scheduler.lock().destinations.meets(at, len),
    }
}

// Request options.
/// Inflate zlib (RFC 1950) data.
const ZLIB: u64 = 1;
/// Bits 1-4: decode BCPack data of this BC format number (0: none).
const BCPACK: u64 = 0xf << 1;
/// The destination is physical pages: the title's streaming pager's pool
/// named its pages so, and it does not run (`larp_gpu::pager`), so every
/// read names its destination by address. A request with it fails, said
/// once ([`execute`]).
const PAGE_DESTINATION: u64 = 1 << 21;
const MEMORY_SOURCE: u64 = 1 << 22;
// Bits 5-20 select a further transform, bit 23 a source in physical pages;
// The title's packages need neither, so requests with them fail.

enum Command {
    /// A read, with where its address destination lies, asked at its
    /// enqueue (`larp_gpu::mips::destination`; none for page
    /// destinations): from then on the request names that memory, and one
    /// in a mip handle's transient buffer holds the buffer's memory until
    /// the request has run (`larp_gpu::mips::landed`) or is dropped
    /// unrun (a queue closed).
    Read(QueuedRequest, Option<Destination>),
    Status(Status),
}


/// A status entry to write, holding a reference on its array.
struct Status {
    array: Array,
    index: u32,
    /// When the title submitted it.
    submitted: Stamp,
}

impl Drop for Status {
    fn drop(&mut self) {
        release(self.array);
    }
}

impl Status {
    fn update_timing(&self, update: impl FnOnce(&mut StatusTiming)) {
        // SAFETY: this status holds a reference to the array.
        unsafe { &*self.array }.state.update_timing(self.index as usize, update);
    }

    fn entry(&self) -> &AtomicI32 {
        // SAFETY: we hold a reference; the index was checked when enqueued.
        &unsafe { &*self.array }.state.entries[self.index as usize]
    }
}

extern "system" fn enqueue_request(this: QueueRef, request: *const Request) {
    // SAFETY: the title passes its request (null tolerated).
    let Some(&request) = (unsafe { request.as_ref() }) else {
        return;
    };
    let into = request
        .address_destination()
        .map(|(at, len)| larp_gpu::mips::destination(at, len));
    queue(this, Command::Read(QueuedRequest::new(request), into));
}

extern "system" fn enqueue_status(this: QueueRef, array: Array, index: u32) {
    // SAFETY: the title passes an array we created (null tolerated).
    let Some(state) = (unsafe { array.as_ref() }).map(|a| &a.state) else {
        return;
    };
    let Some(entry) = state.entries.get(index as usize) else {
        tracing::warn!(index, "dstorage: status entry out of range");
        return;
    };
    state.update_timing(index as usize, |timing| *timing = StatusTiming::default());
    entry.store(E_PENDING, Ordering::Release);
    add_ref_instance(array);
    queue(
        this,
        Command::Status(Status {
            array,
            index,
            submitted: Stamp::now(),
        }),
    );
}

/// Adds a command to the queue; blocks while the queue is full. A queue's
/// requests start at the title's Submit and not before.
///
/// The title fills a batch of up to 4,095 requests into a queue of 4,159
/// (`g_xmem_stream_batch_request_limit` 4095, set by sub_1428CB7D0; the
/// queue line in the log says its capacity) and only at its own Submit
/// (`xmem_pager_submit_vfn` 0x1400E88F0) makes their destinations: first
/// `xmem_pager_flush` 0x140F2C470 maps the batch's pages in its CPU window
/// (`XMemMapPhysicalPagesScatter`) and its GPU window (the page-mapping
/// copies) and writes each mapped page's physical frame into
/// `g_xmem_pager_page_frames` (`xmem_pager_set_page_frame` 0x1455AA6A0,
/// called only there), the array a page-destination request names; then
/// it enqueues the status entry and submits. A request started before
/// that reads the page array of the last mapping of those pages (no code
/// clears an entry when a page is unmapped: `xmem_pager_take_page_frame`
/// 0x14221BA60 leaves it) or zeros (`filled`), and an address destination
/// in the CPU window is written before its pages are mapped there: the
/// bytes go to the pages of the range's previous owner, and the pages the
/// title's resource gets keep what they held. The title sees the request
/// complete all the same and places the resource.
///
/// A queue submits on its own only when it is full and the title could
/// otherwise wait for room forever (never with the title's batches, which
/// fit).
fn queue(this: QueueRef, command: Command) {
    // SAFETY: a queue we created and the title still holds.
    let id = unsafe { &*this }.state.id;
    let Some(scheduler) = scheduler() else {
        drop_unrun(command);
        return;
    };
    let mut lanes = scheduler.lock();
    loop {
        let Some(lane) = lanes.lanes.get(&id).filter(|l| !l.closed) else {
            drop(lanes);
            drop_unrun(command);
            return; // closed: dropped (a status releases its array; mip reads land failed)
        };
        // One slot stays free, as the console's count of empty slots says.
        if lane.entries() + 1 < lane.capacity.max(2) {
            break;
        }
        // Full with commands the title has not submitted: nothing would
        // ever make room. They go now.
        if !lane.unsubmitted.is_empty() {
            let added = lanes.submit(id);
            wake(scheduler, added);
            continue;
        }
        lanes = scheduler
            .finished
            .wait(lanes)
            .unwrap_or_else(|e| e.into_inner());
    }
    let Lanes { lanes: queues, destinations, .. } = &mut *lanes;
    let Some(lane) = queues.get_mut(&id) else {
        drop(lanes);
        drop_unrun(command);
        return;
    };
    if let Command::Read(r, _) = &command { destinations.add(r.address_destination()); }
    lane.unsubmitted.push(command);
}

extern "system" fn submit(this: QueueRef) {
    let _zone = larp_tracy::zone!("dstorage: the title submits");
    // SAFETY: as above.
    let id = unsafe { &*this }.state.id;
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut lanes = scheduler.lock();
    let pending = lanes.lanes.get(&id).map_or(0, |l| l.unsubmitted.len());
    tracing::trace!(commands = pending, "dstorage: submit");
    let added = lanes.submit(id);
    wake(scheduler, added);
}

/// Ends the queue whatever its reference count: what was not started never
/// completes, and this returns once the reads already running have
/// finished. The title calls this, not `Release`.
extern "system" fn close(this: QueueRef) {
    // SAFETY: as above.
    close_lane(unsafe { &*this }.state.id);
}

/// Says why a request failed; its result.
fn fail(request: &Request, hr: HRESULT, why: &str) -> HRESULT {
    tracing::warn!(
        options = format_args!("{:#x}", request.options),
        offset = request.offset,
        source_size = request.source_size,
        destination_size = request.destination_size,
        intermediate_size = request.intermediate_size,
        tag = request.tag,
        name = text(request.name),
        hr = format_args!("{:#010x}", hr as u32),
        "dstorage: request failed: {why}"
    );
    hr
}

/// Reads, inflates and/or unpacks, and writes one request; how it was
/// served.
fn execute(request: &Request, into: Option<&Destination>) -> Result<Served, HRESULT> {
    let _zone = larp_tracy::zone!("dstorage: request", "{} B", request.destination_size);
    let options = request.options;
    let fail = |hr: HRESULT, why: &str| fail(request, hr, why);
    if options & PAGE_DESTINATION != 0 {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                options = format_args!("{options:#x}"),
                destination_size = request.destination_size,
                name = text(request.name),
                "dstorage: requests that name their destination by physical pages are not supported: they fail \
                 with their destinations unwritten"
            );
        });
        return Err(E_NOTIMPL);
    }
    if options & !(ZLIB | BCPACK | MEMORY_SOURCE) != 0 {
        return Err(fail(E_NOTIMPL, "unsupported options"));
    }
    if request.source.is_null() || request.destination.is_null() {
        return Err(fail(E_INVALIDARG, "no source or destination"));
    }
    let bc = ((options & BCPACK) >> 1) as u8;
    let size = request.destination_size as usize;
    if options & (ZLIB | BCPACK) == 0 {
        if request.source_size > request.destination_size {
            return Err(fail(E_INVALIDARG, "source larger than destination"));
        }
        let size = request.source_size as usize;
        if !matches!(into, Some(Destination::Title | Destination::Buffer(_))) {
            return Err(fail(E_INVALIDARG, "copying"));
        }
        // A file read into a title address is the kernel's write, and the
        // kernel does not fault into the GPU side's guard: a block guarded
        // again between `kernel_write_begins` and the read (the guard over all
        // the views of a page protects other views from other threads) made
        // the read fail with ERROR_INVALID_USER_BUFFER, and the title stops
        // at the failed request (runs amd-C and amd-C2, seconds after the
        // world's first frame). It is read beside and copied in: our copy
        // faults into the guard like the title's own writes.
        // Opening title pages before file I/O leaves them exposed throughout
        // the disk wait, and reports a write even if no bytes could be read.
        if options & MEMORY_SOURCE == 0 {
            let mut scratch = Scratch::take(&SOURCE_SCRATCH, size);
            let read = read_into(request, scratch.as_mut_slice())
                .map_err(|hr| fail(hr, "reading the plain source"))?;
            return stats::timed(Phase::Write, || {
                into_destination(request, into, read, |out| {
                    out.copy_from_slice(&scratch.as_slice()[..read]);
                    Ok(read)
                })
            })
            .map(|()| Served::Plain)
            .map_err(|hr| fail(hr, "copying"));
        }
        return stats::timed(Phase::Write, || {
            into_destination(request, into, size, |out| read_into(request, out))
        })
        .map(|()| Served::Plain)
        .map_err(|hr| fail(hr, "copying"));
    }
    let tables = if bc != 0 { Some(bcpack_tables()?) } else { None };
    // zlib alone from a file: the RAM cache (`ram`), not the store on disk.
    let ram_key = if bc == 0 && ram::on() { file_id(request).map(|f| store::Key::of(f, request)) } else { None };
    if let Some(key) = &ram_key
        && let Some(bytes) = stats::timed(Phase::Store, || ram::get(key))
    {
        let n = bytes.len().min(size);
        stats::timed(Phase::Write, || {
            into_destination(request, into, size, |out| {
                out[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            })
        })?;
        return Ok(Served::Stored);
    }
    // The store: a BCPack request from a file it holds is written from
    // there, through the same destination path as a decode.
    let wanted = store::wanted(request, file_id(request));
    let stored = wanted.as_ref().and_then(|w| stats::timed(Phase::Store, || w.get()));
    if let (Some(wanted), Some(stored)) = (&wanted, stored) {
        let bytes = stored.bytes();
        if store::check() {
            let mut decoded = vec![0; size];
            let n = with_unpacked_source(request, bc, |source| {
                unpack(request, bc, tables, source, &mut decoded)
            })
            .ok();
            wanted.checked(request, bytes, n.map(|n| &decoded[..n]));
        }
        let n = bytes.len().min(size);
        stats::timed(Phase::Write, || {
            into_destination(request, into, size, |out| {
                out[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            })
        })?;
        return Ok(Served::Stored);
    }
    with_unpacked_source(request, bc, |source| {
        let mut kept = None;
        stats::timed(Phase::Write, || {
            into_destination(request, into, size, |out| {
                let n = unpack(request, bc, tables, source, out)?;
                if let Some(wanted) = &wanted {
                    kept = stats::timed(Phase::Store, || wanted.keep(&out[..n]));
                }
                if let Some(key) = ram_key {
                    stats::timed(Phase::Store, || ram::put(key, &out[..n]));
                }
                Ok(n)
            })
        })?;
        if let (Some(wanted), Some(kept)) = (wanted, kept) {
            wanted.put(kept);
        }
        Ok(())
    })?;
    tracing::trace!(
        options = format_args!("{options:#x}"),
        offset = request.offset,
        size,
        "dstorage: request done"
    );
    Ok(Served::Decoded)
}

/// The store's name for a request's file (none for a memory source).
fn file_id(request: &Request) -> Option<&store::FileId> {
    if request.options & MEMORY_SOURCE != 0 {
        return None;
    }
    // SAFETY: a file object we created; `QueuedRequest` holds a reference on
    // it until the request finishes.
    unsafe { &*request.source.cast::<Instance<File>>() }
        .state
        .id
        .as_ref()
}

/// Largest thread-local source/intermediate scratch buffer retained between
/// requests (#1549).
const SCRATCH_RETAIN_CAP: usize = 16 << 20;

thread_local! {
    static SOURCE_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static INTERMEDIATE_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Reusable thread-local byte scratch for file reads and ZLIB intermediates.
/// Outlier allocations above [`SCRATCH_RETAIN_CAP`] are never retained in TLS.
struct Scratch {
    slot: &'static std::thread::LocalKey<std::cell::RefCell<Vec<u8>>>,
    buf: Vec<u8>,
    len: usize,
}

impl Scratch {
    fn take(slot: &'static std::thread::LocalKey<std::cell::RefCell<Vec<u8>>>, len: usize) -> Self {
        if len == 0 {
            return Self { slot, buf: Vec::new(), len: 0 };
        }
        if len > SCRATCH_RETAIN_CAP {
            return Self { slot, buf: vec![0; len], len };
        }
        let mut buf = slot
            .try_with(|cell| cell.try_borrow_mut().ok().map(|mut v| std::mem::take(&mut *v)))
            .ok()
            .flatten()
            .unwrap_or_default();
        if buf.len() < len {
            if buf.capacity() < len {
                let target = len.next_power_of_two().min(SCRATCH_RETAIN_CAP);
                buf.reserve_exact(target - buf.len());
            }
            buf.resize(len, 0);
        }
        Self { slot, buf, len }
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buf[..self.len]
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let buf = std::mem::take(&mut self.buf);
        if buf.capacity() <= SCRATCH_RETAIN_CAP && !buf.is_empty() {
            let _ = self.slot.try_with(|cell| {
                if let Ok(mut held) = cell.try_borrow_mut()
                    && buf.capacity() >= held.capacity()
                {
                    *held = buf;
                }
            });
        }
    }
}

/// Runs `f` on a compressed request's source as the last stage takes it:
/// borrowed from memory or read into [`SOURCE_SCRATCH`], and with zlib before
/// BCPack (the console's order) inflated into [`INTERMEDIATE_SCRATCH`] using
/// the exact inflated byte count.
fn with_unpacked_source<R>(
    request: &Request,
    bc: u8,
    f: impl FnOnce(&[u8]) -> Result<R, HRESULT>,
) -> Result<R, HRESULT> {
    let source_size = request.source_size as usize;
    let zlib_before_bcpack = bc != 0 && request.options & ZLIB != 0;
    if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `source_size` bytes until completion.
        let source = unsafe { std::slice::from_raw_parts(request.source.cast(), source_size) };
        if !zlib_before_bcpack {
            return f(source);
        }
        let intermediate_size = request.intermediate_size as usize;
        let mut packed = Scratch::take(&INTERMEDIATE_SCRATCH, intermediate_size);
        let n = inflate(source, packed.as_mut_slice()).map_err(|hr| fail(request, hr, "zlib"))?;
        return f(&packed.as_slice()[..n]);
    }
    let mut src_scratch = Scratch::take(&SOURCE_SCRATCH, source_size);
    let read = read_into(request, src_scratch.as_mut_slice())
        .map_err(|hr| fail(request, hr, "reading the source"))?;
    if !zlib_before_bcpack {
        return f(&src_scratch.as_slice()[..read]);
    }
    let intermediate_size = request.intermediate_size as usize;
    let mut packed = Scratch::take(&INTERMEDIATE_SCRATCH, intermediate_size);
    let n = match inflate(&src_scratch.as_slice()[..read], packed.as_mut_slice()) {
        Ok(n) => n,
        Err(hr) => {
            if let Some(fresh) = retry_read_uncached(request, src_scratch.as_mut_slice()) {
                inflate(&src_scratch.as_slice()[..fresh], packed.as_mut_slice())
                    .map_err(|hr| fail(request, hr, "zlib (uncached retry)"))?
            } else {
                return Err(fail(request, hr, "zlib"));
            }
        }
    };
    drop(src_scratch);
    f(&packed.as_slice()[..n])
}

/// Cold retry path for file-backed zlib streams: if the Windows page cache
/// delivered a corrupted page, reopen the original file handle with
/// `FILE_FLAG_NO_BUFFERING`, read the 4 KiB-aligned sector range directly from
/// disk, and copy the requested slice into `out`.
#[cold]
fn retry_read_uncached(request: &Request, out: &mut [u8]) -> Option<usize> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_NO_BUFFERING, FILE_SHARE_READ, ReOpenFile,
    };

    const GENERIC_READ: u32 = 0x8000_0000;
    const ALIGN: usize = 4096;
    if request.options & MEMORY_SOURCE != 0 || out.is_empty() || out.len() > (64 << 20) {
        return None;
    }
    let skip = (request.offset % ALIGN as u64) as usize;
    let start = request.offset - skip as u64;
    let end = skip.checked_add(out.len())?;
    let span = end.next_multiple_of(ALIGN);
    if start.checked_add(span as u64)? > i64::MAX as u64 {
        return None;
    }
    // SAFETY: `request.source` is a live `Instance<File>` held by `QueuedRequest`.
    let state = &unsafe { &*request.source.cast::<Instance<File>>() }.state;
    // SAFETY: reopens the already-open file handle for unbuffered sector reads.
    let handle = unsafe {
        ReOpenFile(
            state.file.as_raw_handle(),
            GENERIC_READ,
            FILE_SHARE_READ,
            FILE_FLAG_NO_BUFFERING,
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `handle` is an owned Win32 file handle returned by `ReOpenFile`.
    let uncached = unsafe { std::fs::File::from_raw_handle(handle) };
    let layout = std::alloc::Layout::from_size_align(span, ALIGN).ok()?;
    // SAFETY: `span > 0` and `ALIGN` is a power of two.
    let ptr = unsafe { std::alloc::alloc(layout) };
    if ptr.is_null() {
        return None;
    }
    struct AlignedBuf(*mut u8, std::alloc::Layout);
    impl Drop for AlignedBuf {
        fn drop(&mut self) {
            // SAFETY: allocated with `self.1`.
            unsafe { std::alloc::dealloc(self.0, self.1) };
        }
    }
    let guard = AlignedBuf(ptr, layout);
    // SAFETY: `guard.0` points to `span` writable bytes.
    let aligned = unsafe { std::slice::from_raw_parts_mut(guard.0, span) };
    let mut done = 0;
    while done < span {
        match uncached.seek_read(&mut aligned[done..], start + done as u64) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(_) => return None,
        }
    }
    if done < end {
        return None;
    }
    out.copy_from_slice(&aligned[skip..end]);
    tracing::warn!(
        offset = request.offset,
        len = out.len(),
        "dstorage: retried failed zlib read with FILE_FLAG_NO_BUFFERING"
    );
    Some(out.len())
}

/// The last stage into `out` (the destination's size): BCPack with
/// `tables`, else zlib. Returns the bytes it produced.
fn unpack(request: &Request, bc: u8, tables: Option<&Tables>, source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    match tables {
        Some(tables) => stats::timed(Phase::Unpack, || bcpack::decode(bc, source, out, tables))
            .map(|()| out.len())
            .map_err(|e| fail(request, INVALID_DATA, &e.to_string())),
        None => match inflate(source, out) {
            Ok(n) => Ok(n),
            Err(hr) => {
                if request.options & MEMORY_SOURCE == 0 {
                    let mut fresh = vec![0u8; request.source_size as usize];
                    if let Some(read) = retry_read_uncached(request, &mut fresh) {
                        return inflate(&fresh[..read], out)
                            .map_err(|hr| fail(request, hr, "zlib (uncached retry)"));
                    }
                }
                Err(fail(request, hr, "zlib"))
            }
        },
    }
}

/// Inflates a zlib stream into `out`, returning the bytes written. A stream
/// that ends short of `out` passes: the title's chunks fill it exactly, and
/// nothing says that is required.
fn inflate(source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    let _zone = larp_tracy::zone!("dstorage: inflate");
    stats::timed(Phase::Inflate, || inflate_into(source, out))
}

fn inflate_into(source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    if inflate::fast() {
        return inflate::fast_into(source, out);
    }
    zlib_rs_into(source, out)
}

/// [`inflate_into`] by zlib-rs (the default; `LARP_INFLATE=fast`: libdeflate, [`inflate`]).
fn zlib_rs_into(source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    thread_local! {
        static INFLATE: std::cell::RefCell<zlib_rs::Inflate> =
            std::cell::RefCell::new(zlib_rs::Inflate::new(true, 15));
    }
    INFLATE.with_borrow_mut(|state| {
        state.reset(true);
        // `Inflate::decompress` cannot distinguish a valid empty stream from
        // an insufficient buffer when `avail_out == 0`, so use a 1-byte scratch
        // destination and verify `written <= out_len` afterward.
        let out_len = out.len();
        let mut scratch = [0u8; 1];
        let dest = if out_len == 0 { &mut scratch[..] } else { out };
        let (mut in_pos, mut out_pos) = (0usize, 0usize);
        let status = loop {
            match state.decompress(
                &source[in_pos..],
                &mut dest[out_pos..],
                zlib_rs::InflateFlush::NoFlush,
            ) {
                Ok(zlib_rs::Status::StreamEnd) => break Ok(zlib_rs::Status::StreamEnd),
                Ok(zlib_rs::Status::Ok) => {
                    let next_in = state.total_in() as usize;
                    let next_out = state.total_out() as usize;
                    if next_in == in_pos && next_out == out_pos {
                        break Ok(zlib_rs::Status::BufError);
                    }
                    in_pos = next_in;
                    out_pos = next_out;
                }
                other => break other,
            }
        };
        let written = state.total_out() as usize;
        match status {
            Ok(zlib_rs::Status::StreamEnd) if written <= out_len => Ok(written),
            other => {
                tracing::debug!(?other, "dstorage: zlib stream");
                Err(INVALID_DATA)
            }
        }
    })
}

/// The BCPack format's constant tables, parsed once for the process. If
/// they do not parse every BCPack request fails: one warning, then debug.
fn bcpack_tables() -> Result<&'static Tables, HRESULT> {
    static TABLES: OnceLock<Result<Tables, String>> = OnceLock::new();
    static WARNED: AtomicBool = AtomicBool::new(false);
    match TABLES.get_or_init(load_bcpack_tables) {
        Ok(tables) => Ok(tables),
        Err(why) if !WARNED.swap(true, Ordering::Relaxed) => {
            tracing::warn!("dstorage: BCPack requests fail: {why}");
            Err(E_NOTIMPL)
        }
        Err(_) => {
            tracing::trace!("dstorage: BCPack request failed: no tables");
            Err(E_NOTIMPL)
        }
    }
}

/// The tables larp ships with; logs once which lanes decode
/// (`LARP_BCPACK_SCALAR=1` forces the scalar ones).
fn load_bcpack_tables() -> Result<Tables, String> {
    tracing::info!("dstorage: BCPack lanes {}", bcpack::lanes_in_use());
    Tables::builtin().map_err(|e| format!("the built-in BCPack tables: {e}"))
}

/// Fills `out` from the request's file or memory, returning the exact byte count read.
fn read_into(request: &Request, out: &mut [u8]) -> Result<usize, HRESULT> {
    let _zone = larp_tracy::zone!("dstorage: read");
    stats::timed(Phase::Read, || read_from(request, out))
}

fn read_from(request: &Request, out: &mut [u8]) -> Result<usize, HRESULT> {
    if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `out.len()` bytes until completion.
        out.copy_from_slice(unsafe { std::slice::from_raw_parts(request.source.cast(), out.len()) });
        return Ok(out.len());
    }
    // A merged read's span holding these bytes ([`run_merged`]).
    let from_span = SPAN.with_borrow(|span| {
        let (file, start, bytes) = span.as_ref()?;
        let at = request.offset.checked_sub(*start)? as usize;
        let piece = bytes.get(at..at + out.len())?;
        (*file == request.source as usize).then(|| out.copy_from_slice(piece))
    });
    if from_span.is_some() {
        return Ok(out.len());
    }
    FILE_READS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: a file object we created; `QueuedRequest` holds a reference on
    // it until the request finishes.
    let state = &unsafe { &*request.source.cast::<Instance<File>>() }.state;
    let reader = state.reader();
    let file = reader.as_ref().unwrap_or(&state.file);
    let mut done = 0;
    let read = loop {
        if done == out.len() {
            break Ok(done);
        }
        match file.seek_read(&mut out[done..], request.offset + done as u64) {
            Ok(0) => break Err(END_OF_FILE),
            Ok(n) => done += n,
            Err(error) => break Err(from_win32(&error)),
        }
    };
    if let Some(reader) = reader {
        state.readers.lock().unwrap_or_else(|e| e.into_inner()).push(reader);
    }
    read
}

/// Runs `fill` on the destination's first `len` bytes; `fill` returns how
/// many it produced. GPU-visible destinations are host memory like the
/// rest (GPU address = CPU address), so the address is written in place.
/// `into` is where the destination lies, asked at the request's enqueue
/// ([`Command::Read`]). One inside a mip handle's transient buffer
/// (`larp_gpu::mips::read_into`) is the layer's own memory: written
/// there, with nothing announced. One that is a handle, or that runs past
/// such a buffer, is no memory to write: the request fails.
fn into_destination(
    request: &Request,
    into: Option<&Destination>,
    len: usize,
    fill: impl FnOnce(&mut [u8]) -> Result<usize, HRESULT>,
) -> Result<(), HRESULT> {
    let _zone = larp_tracy::zone!("dstorage: into the destination");
    match into {
        Some(Destination::Title) => {}
        Some(Destination::Buffer(_)) => {
            // SAFETY: the buffer holds the request's `destination_size`
            // bytes, at least `len`, and the request's hold keeps them until
            // it has run.
            let out = unsafe { std::slice::from_raw_parts_mut(request.destination.cast::<u8>(), len) };
            return fill(out).map(drop);
        }
        // (None: a page destination, which `execute` fails before.)
        Some(Destination::Refused) | None => return Err(E_INVALIDARG),
    }
    // Opens the guarded blocks. `fill` writes from user mode (a file read is
    // read beside first, see `execute`), so a block guarded again meanwhile
    // faults into the guard instead of failing the write.
    larp_gpu::kernel_write_begins(request.destination as usize, len);
    // SAFETY: the title's destination holds `destination_size` bytes, at
    // least `len`, and nothing else writes it until completion.
    let out = unsafe { std::slice::from_raw_parts_mut(request.destination.cast::<u8>(), len) };
    let done = fill(out);
    // The GPU side is told the bytes changed once they are in: `fill` reads
    // the file and decodes, and told before it a submission or a texture
    // drain that began meanwhile took the destination half written, with
    // nothing to tell it again. (After a failure too: part may be written.)
    larp_gpu::kernel_wrote(request.destination as usize, len);
    done.map(drop)
}

/// Slots by the 2020 order, which the argument shapes at
/// the title's call sites match (0x18, 0x20, 0x30 and 0x40 are called).
/// Spare slots follow, as on the factory: a method a newer interface adds
/// logs its offset instead of jumping into whatever lies past the table.
static QUEUE_VTABLE: Methods<16> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<Queue> as *const (),
    release::<Queue> as *const (),
    enqueue_request as *const (), // 0x18
    enqueue_status as *const (),  // 0x20
    missing::<5> as *const (),    // 0x28 (2020: fence signal)
    submit as *const (),          // 0x30
    missing::<7> as *const (),    // 0x38 (2020: cancel by tag)
    close as *const (),           // 0x40
    missing::<9> as *const (),    // 0x48 (2020: error event)
    missing::<10> as *const (),   // 0x50 (2020: error record)
    missing::<11> as *const (),   // 0x58 (2020: queue info)
    missing::<12> as *const (),
    missing::<13> as *const (),
    missing::<14> as *const (),
    missing::<15> as *const (),
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dstorage",
        dlls: &["xcrdapi.dll"],
        exports: vec![hle_export!(DStorageGetFactory)],
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    /// The queue's table has spare slots past the 2020 ones, each its own
    /// logging stub, so a newer method never jumps past the table.
    #[test]
    fn the_queue_table_has_room_after_its_last_method() {
        let table = &QUEUE_VTABLE.0;
        assert!(table.len() >= 16, "{} slots", table.len());
        let spares = &table[12..];
        assert!(spares.iter().all(|f| !f.is_null()));
        for (i, f) in spares.iter().enumerate() {
            assert!(!spares[..i].contains(f), "spare slot {} repeats", 12 + i);
        }
    }

    #[test]
    fn the_staging_gate_charges_plain_files_and_the_overlapping_decode_buffers() {
        let base = Request {
            options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 64 << 20,
            source: std::ptr::null(), offset: 0, source_size: 8 << 20, intermediate_size: 24 << 20,
            tag: 0, name: std::ptr::null(),
        };
        let size = |options| staging_bytes(&Request { options, ..base });
        assert_eq!(size(0) * 4, STAGING);
        assert_eq!(size(MEMORY_SOURCE), 0);
        assert_eq!(size(ZLIB), 8 << 20);
        assert_eq!(size(ZLIB | 2), STAGING);
        assert_eq!(size(MEMORY_SOURCE | ZLIB | 2), 24 << 20);
    }

    /// Workers reading one file at once each read through a handle of
    /// their own, which is kept for the next read.
    #[test]
    fn concurrent_reads_of_a_file_take_handles_of_their_own() {
        let path = std::env::temp_dir().join(format!("larp-dstorage-readers-{}", std::process::id()));
        let bytes: Vec<u8> = (0..64u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let state = File {
            file: std::fs::File::open(&path).unwrap(),
            readers: Mutex::new(Vec::new()),
            no_readers: AtomicBool::new(false),
            id: None,
        };
        let (mut a, mut b) = (state.reader().unwrap(), state.reader().unwrap());
        let handles = [state.file.as_raw_handle(), a.as_raw_handle(), b.as_raw_handle()];
        assert!(handles[0] != handles[1] && handles[0] != handles[2] && handles[1] != handles[2]);
        // Each its own file object (a duplicated handle would share one, and
        // its reads would still wait for each other): positions are apart.
        use std::io::Seek;
        a.seek(std::io::SeekFrom::Start(9)).unwrap();
        assert_eq!(b.stream_position().unwrap(), 0);
        state.readers.lock().unwrap().extend([a, b]);

        let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
        let request = Request {
            options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 16,
            source: file.cast_const(), offset: 40, source_size: 16, intermediate_size: 0, tag: 0,
            name: std::ptr::null(),
        };
        let mut out = [0u8; 16];
        assert_eq!(read_from(&request, &mut out), Ok(16));
        assert_eq!(out[..], bytes[40..56]);
        let mut past = [0u8; 32];
        assert_eq!(read_from(&request, &mut past), Err(END_OF_FILE));
        // SAFETY: created above and not shared.
        assert_eq!(unsafe { &*file.cast::<Instance<File>>() }.state.readers.lock().unwrap().len(), 2);
        release::<File>(file.cast());
        std::fs::remove_file(&path).unwrap();
    }

    /// Only a drive known not to seek reads side by side: one that seeks,
    /// or one the host can't tell, keeps reading through its one handle.
    #[test]
    fn only_a_drive_known_not_to_seek_reads_side_by_side() {
        let path = std::env::temp_dir().join(format!("larp-dstorage-seeks-{}", std::process::id()));
        let bytes: Vec<u8> = (0..64u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        for (seeks, side_by_side) in [(Some(false), true), (Some(true), false), (None, false)] {
            let state = File::new(std::fs::File::open(&path).unwrap(), seeks, None);
            assert_eq!(state.reader().is_some(), side_by_side, "{seeks:?}");
            let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
            let request = Request {
                options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 16,
                source: file.cast_const(), offset: 8, source_size: 16, intermediate_size: 0, tag: 0,
                name: std::ptr::null(),
            };
            let mut out = [0u8; 16];
            assert_eq!(read_from(&request, &mut out), Ok(16));
            assert_eq!(out[..], bytes[8..24]);
            // A reopened handle is kept for the next read; none is opened otherwise.
            // SAFETY: created above and not shared.
            let kept = unsafe { &*file.cast::<Instance<File>>() }.state.readers.lock().unwrap().len();
            assert_eq!(kept, usize::from(side_by_side), "{seeks:?}");
            release::<File>(file.cast());
        }

        // The real query, through `open_file`: the file starts the way
        // `File::new` says for whatever this drive answers.
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut raw = std::ptr::null_mut();
        assert_eq!(open_file(std::ptr::null(), wide.as_ptr(), std::ptr::null(), &mut raw), 0);
        // SAFETY: just created and not shared.
        let state = &unsafe { &*raw.cast::<Instance<File>>() }.state;
        assert_eq!(state.no_readers.load(Ordering::Relaxed), seek_penalty(&state.file) != Some(false));
        release::<File>(raw.cast());
        std::fs::remove_file(&path).unwrap();
    }

    /// A file the host refuses to reopen (here: held without sharing)
    /// stops trying and reads through its own handle, to the end and past.
    #[test]
    fn a_file_that_cannot_be_reopened_reads_through_its_own_handle() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = std::env::temp_dir().join(format!("larp-dstorage-unshared-{}", std::process::id()));
        let bytes: Vec<u8> = (0..64u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let state = File {
            file: std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap(),
            readers: Mutex::new(Vec::new()),
            no_readers: AtomicBool::new(false),
            id: None,
        };
        assert!(state.reader().is_none());
        assert!(state.no_readers.load(Ordering::Relaxed));

        let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
        let request = |offset| Request {
            options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 16,
            source: file.cast_const(), offset, source_size: 16, intermediate_size: 0, tag: 0,
            name: std::ptr::null(),
        };
        for _ in 0..2 {
            let mut out = [0u8; 16];
            assert_eq!(read_from(&request(48), &mut out), Ok(16));
            assert_eq!(out[..], bytes[48..64]);
            assert_eq!(read_from(&request(56), &mut out), Err(END_OF_FILE));
        }
        // SAFETY: created above and not shared.
        assert!(unsafe { &*file.cast::<Instance<File>>() }.state.readers.lock().unwrap().is_empty());
        release::<File>(file.cast());
        std::fs::remove_file(&path).unwrap();
    }

    pub(super) fn queue_for_test() -> *mut Instance<Queue> {
        let desc = QueueDesc { source_type: 0, capacity: 8, priority: 0, name: std::ptr::null(), unknown: 1 };
        let mut raw = std::ptr::null_mut();
        assert_eq!(create_queue(std::ptr::null(), &desc, std::ptr::null(), &mut raw), S_OK);
        raw.cast()
    }

    #[test]
    fn cancelling_a_queue_leaves_an_overlapping_running_read_protected() {
        let (a, b) = (queue_for_test(), queue_for_test());
        let mut bytes = [0u8; 96];
        let source = [1u8; 32];
        let at = bytes.as_ptr() as usize;
        let r = Request {
            options: MEMORY_SOURCE, destination: bytes.as_mut_ptr().cast(), _page_offset: 0, destination_size: 32,
            source: source.as_ptr().cast(), offset: 0, source_size: 32, intermediate_size: 0, tag: 0, name: std::ptr::null(),
        };
        enqueue_request(a, &r);
        enqueue_request(b, &r);
        enqueue_request(b, &Request { destination: bytes[64..].as_mut_ptr().cast(), ..r });
        assert!(destination_in_flight(at + 64, 32));

        let scheduler = scheduler().unwrap();
        let job = {
            let mut lanes = scheduler.lock();
            // SAFETY: the test holds its newly created queue until `release`.
            let id = unsafe { (*a).state.id };
            lanes.submit(id);
            assert!(lanes.destinations.meets(at, 32));
            let job = lanes.start().expect("the submitted read");
            assert_eq!(job.lane, id);
            job
        };
        close(b);
        assert!(!destination_in_flight(at + 64, 32));
        assert!(destination_in_flight(at + 31, 1));
        scheduler.lock().finish(&job, Err(E_INVALIDARG));
        assert!(!destination_in_flight(at, 32));
        release(a);
        release(b);
    }

    #[test]
    fn dstorage_workers_are_capped_by_installed_memory() {
        assert_eq!(dstorage_workers_for(Some(15), 16), 4);
        assert_eq!(dstorage_workers_for(Some(16), 16), 4);
        assert_eq!(dstorage_workers_for(Some(17), 16), 6);
        assert_eq!(dstorage_workers_for(Some(23), 16), 6);
        assert_eq!(dstorage_workers_for(Some(24), 16), 6);
        assert_eq!(dstorage_workers_for(Some(25), 16), 12);
        assert_eq!(dstorage_workers_for(Some(31), 24), 12);
        assert_eq!(dstorage_workers_for(Some(32), 16), 12);
        assert_eq!(dstorage_workers_for(Some(33), 32), 16);
        assert_eq!(dstorage_workers_for(Some(63), 32), 16);
        assert_eq!(dstorage_workers_for(Some(64), 32), 16);
        assert_eq!(dstorage_workers_for(Some(65), 32), 24);
        assert_eq!(dstorage_workers_for(Some(128), 32), 24);
        assert_eq!(dstorage_workers_for(None, 12), 8);
        assert_eq!(dstorage_workers_for(Some(32), 4), 4);
        assert_eq!(dstorage_workers_for(Some(16), 0), 1);
    }

    #[test]
    fn shared_workers_are_a_quarter_of_the_processors_within_bounds() {
        assert_eq!(shared_workers(16), 4);
        assert_eq!(shared_workers(12), 3);
        assert_eq!(shared_workers(8), 2);
        assert_eq!(shared_workers(4), 2);
        assert_eq!(shared_workers(1), 2);
        assert_eq!(shared_workers(0), 2);
        assert_eq!(shared_workers(32), 8);
        assert_eq!(shared_workers(64), 8);
    }

    #[test]
    fn the_workers_switch_is_auto_a_count_or_the_default() {
        assert_eq!(workers_from(None, 16, 12), 12);
        assert_eq!(workers_from(Some("auto"), 16, 12), 4);
        assert_eq!(workers_from(Some(" AUTO "), 12, 12), 3);
        assert_eq!(workers_from(Some("auto"), 64, 24), 8);
        assert_eq!(workers_from(Some("auto"), 16, 2), 2);
        assert_eq!(workers_from(Some("auto"), 16, 1), 1);
        assert_eq!(workers_from(Some("auto"), 16, 0), 1);
        assert_eq!(workers_from(Some("4"), 16, 12), 4);
        assert_eq!(workers_from(Some(" 6 "), 16, 12), 6);
        assert_eq!(workers_from(Some("1"), 16, 12), 1);
        assert_eq!(workers_from(Some("20"), 16, 2), 20);
        assert_eq!(workers_from(Some("64"), 16, 12), 64);
        assert_eq!(workers_from(Some("65"), 16, 12), 64);
        assert_eq!(workers_from(Some("0"), 16, 12), 1);
        assert_eq!(workers_from(Some("-3"), 16, 12), 12);
        assert_eq!(workers_from(Some("many"), 16, 12), 12);
        assert_eq!(workers_from(Some(""), 16, 12), 12);
    }

    #[test]
    fn the_priority_switch_defaults_below_normal_and_is_clamped() {
        assert_eq!(priority_from(None), -1);
        assert_eq!(priority_from(Some("")), -1);
        assert_eq!(priority_from(Some("high")), -1);
        assert_eq!(priority_from(Some("0")), 0);
        assert_eq!(priority_from(Some(" 1 ")), 1);
        assert_eq!(priority_from(Some("-2")), -2);
        assert_eq!(priority_from(Some("2")), 2);
        assert_eq!(priority_from(Some("15")), 2);
        assert_eq!(priority_from(Some("-15")), -2);
    }

    fn test_lanes(staging: u64) -> Lanes {
        Lanes {
            lanes: HashMap::new(),
            destinations: Default::default(),
            next_id: 0,
            next_seq: 0,
            staged: 0,
            staging,
            starved: false,
            blocked: None,
            clock: [0; PRIORITY_CLASSES],
            now: 0,
            lane_now: [0; PRIORITY_CLASSES],
            oldest: false,
        }
    }

    fn test_req(source_size: u32, options: u64) -> Request {
        Request {
            options,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: source_size,
            source: std::ptr::null(),
            offset: 0,
            source_size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    #[test]
    fn submit_keeps_command_capacity_and_global_read_order_across_batches() {
        let mut lanes = test_lanes(32 << 20);
        lanes.lanes.insert(1, Lane::new(0, 8));
        lanes.lanes.insert(2, Lane::new(0, 8));
        let mut capacity = None;
        let mut address = None;
        for (batch, id) in [1, 2, 1].into_iter().enumerate() {
            let lane = lanes.lanes.get_mut(&id).unwrap();
            for item in 0..4 {
                let mut request = test_req(16, 0);
                request.tag = (batch * 4 + item) as u64;
                lane.unsubmitted.push(Command::Read(QueuedRequest::new(request), None));
            }
            if id == 1 {
                let held = *capacity.get_or_insert(lane.unsubmitted.capacity());
                let at = *address.get_or_insert(lane.unsubmitted.as_ptr());
                assert_eq!(lane.unsubmitted.capacity(), held);
                assert_eq!(lane.unsubmitted.as_ptr(), at);
            }
            lanes.submit(id);
            let lane = &lanes.lanes[&id];
            assert!(lane.unsubmitted.is_empty());
            if id == 1 {
                assert_eq!(lane.unsubmitted.capacity(), capacity.unwrap());
                assert_eq!(lane.unsubmitted.as_ptr(), address.unwrap());
            }
        }
        assert_eq!(lanes.next_seq, 12);
        let mut reads: Vec<_> = lanes.lanes.values().flat_map(|lane| {
            lane.reads.iter().map(|(seq, request, _, _)| (*seq, request.tag))
        }).collect();
        reads.sort_unstable();
        assert_eq!(reads, (0..12).map(|n| (n, n)).collect::<Vec<_>>());
        lanes.submit(1);
        assert_eq!(lanes.next_seq, 12);
        assert_eq!(lanes.lanes[&1].unsubmitted.capacity(), capacity.unwrap());
    }

    pub(super) fn status_array_for_test(count: u32) -> Array {
        let mut raw = std::ptr::null_mut();
        assert_eq!(create_status_array(std::ptr::null(), count, std::ptr::null(), std::ptr::null(), &mut raw), S_OK);
        raw.cast()
    }

    fn test_status(array: Array, index: u32) -> Command {
        add_ref_instance(array);
        unsafe { &*array }.state.entries[index as usize].store(E_PENDING, Ordering::Release);
        Command::Status(Status { array, index, submitted: Stamp::now() })
    }

    #[test]
    fn repeated_submit_preserves_status_boundaries_and_releases_status_ownership() {
        let array = status_array_for_test(2);
        let mut lanes = test_lanes(32 << 20);
        lanes.lanes.insert(1, Lane::new(0, 8));
        for _ in 0..3 {
            let lane = lanes.lanes.get_mut(&1).unwrap();
            lane.unsubmitted.push(Command::Read(QueuedRequest::new(test_req(16, 0)), None));
            lane.unsubmitted.push(test_status(array, 0));
            lane.unsubmitted.push(Command::Read(QueuedRequest::new(test_req(16, 0)), None));
            lane.unsubmitted.push(test_status(array, 1));
            lanes.submit(1);
            assert_eq!(unsafe { &*array }.refs.load(Ordering::Acquire), 3);
            let first = lanes.start().unwrap();
            let second = lanes.start().unwrap();
            lanes.finish(&second, Err(E_INVALIDARG));
            assert_eq!(status_result(array, 0), E_PENDING);
            assert_eq!(status_result(array, 1), E_PENDING);
            lanes.finish(&first, Ok(()));
            assert_eq!(status_result(array, 0), S_OK);
            assert_eq!(status_result(array, 1), E_INVALIDARG);
            assert_eq!(unsafe { &*array }.refs.load(Ordering::Acquire), 1);
            assert!(lanes.lanes[&1].statuses.is_empty());
            assert!(lanes.lanes[&1].running.is_empty());
        }
        release(array);
    }

    #[test]
    fn closing_unsubmitted_status_releases_ownership_without_completing_it() {
        let queue = queue_for_test();
        let array = status_array_for_test(1);
        enqueue_status(queue, array, 0);
        assert_eq!(unsafe { &*array }.refs.load(Ordering::Acquire), 2);
        close(queue);
        assert_eq!(status_result(array, 0), E_PENDING);
        assert_eq!(unsafe { &*array }.refs.load(Ordering::Acquire), 1);
        release(queue);
        release(array);
    }

    include!("dstorage/submit_bench.rs");

    fn push_read(lanes: &mut Lanes, id: u64, source_size: u32) {
        lanes
            .lanes
            .get_mut(&id)
            .unwrap()
            .unsubmitted
            .push(Command::Read(QueuedRequest::new(test_req(source_size, 0)), None));
        lanes.submit(id);
    }

    #[test]
    fn equal_service_prefers_urgent_reads_first() {
        let mut lanes = test_lanes(16 << 20);
        for (id, priority) in [(1, -1), (2, 1), (3, 2)] {
            lanes.lanes.insert(id, Lane::new(priority, 32));
            push_read(&mut lanes, id, 1 << 20);
        }
        let first = lanes.start().expect("a read");
        assert_eq!(first.lane, 3, "the realtime lane wins the tie");
    }

    #[test]
    fn queue_priority_preserves_all_four_console_classes() {
        let classes = [-1, 0, 1, 2].map(|priority| Lane::new(priority, 8).class);
        assert_eq!(classes, [0, 1, 2, 3]);
        assert_eq!(Lane::new(i8::MIN, 8).class, 0);
        assert_eq!(Lane::new(i8::MAX, 8).class, 3);
    }

    #[test]
    fn realtime_lane_has_its_own_virtual_clock_after_high_starts() {
        let mut lanes = test_lanes(32 << 20);
        lanes.lanes.insert(1, Lane::new(1, 8));
        lanes.lanes.insert(2, Lane::new(1, 8));
        lanes.lanes.insert(3, Lane::new(2, 8));
        push_read(&mut lanes, 1, 1 << 20);
        push_read(&mut lanes, 2, 1 << 20);
        push_read(&mut lanes, 3, 1 << 20);

        // All tie at virtual time zero and real-time, the more urgent class,
        // starts first (1.3.44: urgent wins ties). Once real-time advances its
        // own class clock, high must win before real-time again; the old
        // three-class clamp merged the two classes' clocks.
        let realtime = lanes.start().expect("real-time request starts");
        assert_eq!(realtime.lane, 3);
        lanes.finish(&realtime, Ok(()));

        let high = lanes.start().expect("high-priority request starts next");
        assert_eq!(high.lane, 1);
        lanes.finish(&high, Ok(()));
    }

    #[test]
    fn start_bypasses_head_of_line_blocking_across_lanes_and_allows_first_large_request() {
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 8));
        lanes.lanes.insert(2, Lane::new(0, 8));

        // First large request (> staging) is still allowed when staged == 0.
        push_read(&mut lanes, 1, 20 << 20);
        let mut large = lanes.start().expect("first large request allowed");
        assert_eq!(large.lane, 1);
        assert_eq!(lanes.staged, 20 << 20);
        lanes.release_staging(&mut large);
        assert_eq!(lanes.staged, 0);
        assert_eq!(large.staging, 0);
        lanes.finish(&large, Ok(()));
        assert_eq!(lanes.staged, 0);

        // Hold 10 MiB in flight; high-priority lane 1 wants 12 MiB (doesn't fit),
        // normal-priority lane 2 wants 4 MiB (fits) -> lane 2 starts instead of HoL blocking.
        push_read(&mut lanes, 2, 10 << 20);
        let hold = lanes.start().expect("10 MiB request fits");
        assert_eq!(lanes.staged, 10 << 20);

        push_read(&mut lanes, 1, 12 << 20);
        push_read(&mut lanes, 2, 4 << 20);

        let small = lanes.start().expect("smaller lane 2 request bypasses HoL");
        assert_eq!(small.lane, 2);
        assert_eq!(lanes.staged, 14 << 20);
        assert!(!lanes.starved);

        // Now only lane 1's 12 MiB remains and doesn't fit -> starved.
        assert!(lanes.start().is_none());
        assert!(lanes.starved);

        lanes.finish(&hold, Ok(()));
        lanes.finish(&small, Ok(()));
        assert_eq!(lanes.staged, 0);
        let now_fits = lanes.start().expect("lane 1 fits once staging freed");
        assert_eq!(now_fits.lane, 1);
        lanes.finish(&now_fits, Ok(()));
    }

    fn push_file_read(lanes: &mut Lanes, id: u64, file: usize, offset: u64, source_size: u32) {
        let request = Request { source: file as *const c_void, offset, ..test_req(source_size, 0) };
        lanes.lanes.get_mut(&id).unwrap().unsubmitted.push(Command::Read(QueuedRequest::unretained(request), None));
        lanes.submit(id);
    }

    #[test]
    fn start_merged_takes_the_run_of_reads_that_continue_each_other_and_stops_at_a_break() {
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 16));
        let k = 48 << 10;
        // Three reads one after another in file 0x1000, one 64 KiB on (still merged), then one of
        // another file, then one back at the start of the first.
        push_file_read(&mut lanes, 1, 0x1000, 0, k);
        push_file_read(&mut lanes, 1, 0x1000, u64::from(k), k);
        push_file_read(&mut lanes, 1, 0x1000, u64::from(2 * k) + (64 << 10), k);
        push_file_read(&mut lanes, 1, 0x2000, u64::from(4 * k), k);
        push_file_read(&mut lanes, 1, 0x1000, 0, k);
        let merged = lanes.start_merged().expect("reads queued");
        assert_eq!(merged.iter().map(|j| j.request.offset).collect::<Vec<_>>(), [0, u64::from(k), u64::from(2 * k) + (64 << 10)]);
        // Each is a job of its own: each holds its own staging, and finishing them frees it all.
        assert_eq!(lanes.staged, 3 * u64::from(k));
        let other = lanes.start_merged().expect("the other file's read");
        assert_eq!(other.len(), 1);
        let back = lanes.start_merged().expect("the read back at the start");
        assert_eq!(back.len(), 1);
        for job in merged.iter().chain(&other).chain(&back) {
            lanes.finish(job, Ok(()));
        }
        assert_eq!(lanes.staged, 0);
    }

    #[test]
    fn start_merged_stops_where_the_staging_buffer_is_full() {
        // Room for two of three 1 MiB reads: the third waits.
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 16));
        let m = 1 << 20;
        for i in 0..3u64 {
            push_file_read(&mut lanes, 1, 0x1000, i * u64::from(m), m);
        }
        lanes.staging = 2 * u64::from(m) + 1;
        let merged = lanes.start_merged().expect("reads queued");
        assert_eq!(merged.len(), 2);
        assert_eq!(lanes.staged, 2 * u64::from(m));
    }

    #[test]
    fn start_prevents_hol_starvation_under_sustained_small_requests() {
        // 1. Sustained stream of small requests while a holding job keeps staging > 0.
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 32));
        lanes.lanes.insert(2, Lane::new(0, 64));

        push_read(&mut lanes, 2, 10 << 20);
        let hold = lanes.start().expect("10 MiB hold starts");
        assert_eq!(lanes.staged, 10 << 20);

        push_read(&mut lanes, 1, 12 << 20);
        for _ in 0..8 {
            push_read(&mut lanes, 2, 2 << 20);
        }

        let mut bypasses = 0usize;
        for _ in 0..(MAX_HOL_BYPASS + 4) {
            if let Some(job) = lanes.start() {
                assert_eq!(job.lane, 2, "only small fitting requests may bypass hold");
                bypasses += 1;
                lanes.finish(&job, Ok(()));
                push_read(&mut lanes, 2, 2 << 20);
            } else {
                assert!(lanes.starved);
                break;
            }
        }
        assert_eq!(bypasses, MAX_HOL_BYPASS);

        lanes.finish(&hold, Ok(()));
        assert_eq!(lanes.staged, 0);
        let large = lanes
            .start()
            .expect("blocked large winner starts immediately after drain");
        assert_eq!(large.lane, 1);
        assert_eq!(large.staging, 12 << 20);
        lanes.finish(&large, Ok(()));

        // 2. Partial drain where hold finishes while a 6 MiB bypass stays in flight:
        //    subsequent 6 MiB requests cannot keep staged >= 6 MiB forever.
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 32));
        lanes.lanes.insert(2, Lane::new(0, 64));

        push_read(&mut lanes, 2, 8 << 20);
        let hold = lanes.start().expect("8 MiB hold starts");
        push_read(&mut lanes, 1, 12 << 20);
        push_read(&mut lanes, 2, 6 << 20);
        push_read(&mut lanes, 2, 6 << 20);

        let mut in_flight = lanes.start().expect("first 6 MiB bypasses hold");
        assert_eq!(in_flight.lane, 2);
        lanes.finish(&hold, Ok(()));
        assert_eq!(lanes.staged, 6 << 20);

        let mut total_bypasses = 1usize;
        for _ in 0..MAX_HOL_BYPASS {
            push_read(&mut lanes, 2, 6 << 20);
            if let Some(next) = lanes.start() {
                assert_eq!(next.lane, 2);
                total_bypasses += 1;
                lanes.finish(&in_flight, Ok(()));
                in_flight = next;
            } else {
                assert!(lanes.starved);
                break;
            }
        }
        assert_eq!(total_bypasses, MAX_HOL_BYPASS);
        assert!(lanes.start().is_none());
        assert!(lanes.starved);

        lanes.finish(&in_flight, Ok(()));
        assert_eq!(lanes.staged, 0);
        let large = lanes
            .start()
            .expect("12 MiB winner starts once remaining bypass drains");
        assert_eq!(large.lane, 1);
        lanes.finish(&large, Ok(()));

        // 3. Oversized winner (> staging) still starts at staged == 0 even with small stream.
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 32));
        lanes.lanes.insert(2, Lane::new(0, 64));

        push_read(&mut lanes, 2, 10 << 20);
        let hold = lanes.start().expect("10 MiB hold starts");
        push_read(&mut lanes, 1, 20 << 20);
        for _ in 0..8 {
            push_read(&mut lanes, 2, 2 << 20);
        }

        for _ in 0..MAX_HOL_BYPASS {
            let job = lanes.start().expect("bypass within budget");
            assert_eq!(job.lane, 2);
            lanes.finish(&job, Ok(()));
            push_read(&mut lanes, 2, 2 << 20);
        }
        assert!(lanes.start().is_none());
        assert!(lanes.starved);

        lanes.finish(&hold, Ok(()));
        assert_eq!(lanes.staged, 0);
        let oversized = lanes
            .start()
            .expect("oversized request starts when staged == 0");
        assert_eq!(oversized.lane, 1);
        assert_eq!(lanes.staged, 20 << 20);
        lanes.finish(&oversized, Ok(()));

        let resumed = lanes
            .start()
            .expect("small stream resumes once oversized finishes");
        assert_eq!(resumed.lane, 2);
        lanes.finish(&resumed, Ok(()));
    }

    /// One at a time for the tests that hand out a mip buffer. They ask
    /// `larp_gpu::mips` what lies at their buffer's address after it is
    /// freed, and that table is the process's: run together, one test's new
    /// buffer can be given the address another's has just left, which then
    /// reads as a buffer where the test expects the title's own memory.
    fn mip_buffers() -> std::sync::MutexGuard<'static, ()> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        ONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mip_handle_with_buffer(len: u64) -> (u64, *mut u8) {
        let handle = larp_gpu::mips::hand_out(&larp_gpu::mips::Range {
            kind: larp_gpu::mips::Kind::Whole,
            texinfo: 0x1000,
            class: 0,
            desc: [0; 14],
            first: 0,
            size: len,
            cpu_read: true,
            shifted: false,
            content: None,
            slot: None,
        });
        let ptr = larp_gpu::mips::read_into(handle, 0, len);
        larp_gpu::mips::issued(handle);
        assert!(larp_gpu::mips::reads_pending(handle));
        assert!(matches!(
            larp_gpu::mips::destination(ptr as usize, len as usize),
            Destination::Buffer(_)
        ));
        (handle, ptr)
    }

    #[test]
    fn close_lane_releases_unsubmitted_mip_destinations() {
        let _one = mip_buffers();
        let q = queue_for_test();
        let (handle, ptr) = mip_handle_with_buffer(64);
        let req = Request {
            options: MEMORY_SOURCE,
            destination: ptr.cast(),
            _page_offset: 0,
            destination_size: 64,
            source: std::ptr::null(),
            offset: 0,
            source_size: 64,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        enqueue_request(q, &req);
        close(q);

        assert!(
            !larp_gpu::mips::reads_pending(handle),
            "closing a queue with an unsubmitted mip read must land it failed"
        );
        assert!(
            matches!(larp_gpu::mips::destination(ptr as usize, 64), Destination::Title),
            "transient mip buffer must be removed after unsubmitted read is dropped"
        );
        larp_gpu::mips::release(handle);
        release(q);
    }

    #[test]
    fn close_lane_releases_submitted_unstarted_mip_destinations() {
        let _one = mip_buffers();
        let q = queue_for_test();
        let (handle, ptr) = mip_handle_with_buffer(64);
        let scheduler = scheduler().unwrap();

        // Reserve 1 byte of staging while submitting a read whose staging size
        // equals `lanes.staging`, so workers cannot start it before `close(q)`
        // drains `lane.reads` (without blocking other tests' 0-staging reads).
        let source_size = {
            let mut lanes = scheduler.lock();
            lanes.staged += 1;
            u32::try_from(lanes.staging.max(1)).unwrap_or(u32::MAX)
        };

        let req = Request {
            options: 0,
            destination: ptr.cast(),
            _page_offset: 0,
            destination_size: 64,
            source: std::ptr::null(),
            offset: 0,
            source_size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        enqueue_request(q, &req);
        {
            let mut lanes = scheduler.lock();
            // SAFETY: test holds `q` until `release(q)`.
            let q_id = unsafe { (*q).state.id };
            lanes.submit(q_id);
            assert_eq!(lanes.lanes[&q_id].reads.len(), 1);
        }

        close(q);
        {
            let mut lanes = scheduler.lock();
            lanes.staged -= 1;
            scheduler.work.notify_all();
        }

        assert!(
            !larp_gpu::mips::reads_pending(handle),
            "closing a queue with a submitted unstarted mip read must land it failed"
        );
        assert!(
            matches!(larp_gpu::mips::destination(ptr as usize, 64), Destination::Title),
            "transient mip buffer must be removed after queued read is dropped"
        );
        larp_gpu::mips::release(handle);
        release(q);
    }

    #[test]
    fn enqueue_on_closed_queue_releases_mip_destination() {
        let _one = mip_buffers();
        let q = queue_for_test();
        close(q);

        let (handle, ptr) = mip_handle_with_buffer(64);
        let req = Request {
            options: MEMORY_SOURCE,
            destination: ptr.cast(),
            _page_offset: 0,
            destination_size: 64,
            source: std::ptr::null(),
            offset: 0,
            source_size: 64,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        enqueue_request(q, &req);

        assert!(
            !larp_gpu::mips::reads_pending(handle),
            "enqueueing onto an already-closed queue must land the mip destination failed"
        );
        assert!(
            matches!(larp_gpu::mips::destination(ptr as usize, 64), Destination::Title),
            "transient mip buffer must be removed when enqueue drops a read on a closed queue"
        );
        larp_gpu::mips::release(handle);
        release(q);
    }

    fn zlib_compress(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; data.len() + 64];
        let mut deflate = zlib_rs::Deflate::new(6, true, 15);
        let status = deflate
            .compress(data, &mut out, zlib_rs::DeflateFlush::Finish)
            .expect("deflate");
        assert_eq!(status, zlib_rs::Status::StreamEnd);
        out.truncate(deflate.total_out() as usize);
        out
    }

    #[test]
    fn scratch_reuses_source_and_intermediate_within_cap_and_bounds_slices() {
        SOURCE_SCRATCH.with(|c| *c.borrow_mut() = Vec::new());
        INTERMEDIATE_SCRATCH.with(|c| *c.borrow_mut() = Vec::new());

        let temp_path = std::env::temp_dir().join(format!(
            "larp-dstorage-scratch-{}-{:?}.bin",
            std::process::id(),
            std::thread::current().id()
        ));
        let large_bytes = vec![0xAAu8; 4096];
        std::fs::write(&temp_path, &large_bytes).expect("write temp file");
        let file = std::fs::File::open(&temp_path).expect("open temp file");
        let file_obj = Instance::create(
            Object::new("dstorage file", &FILE_VTABLE),
            File {
                file,
                readers: Mutex::new(Vec::new()),
                no_readers: AtomicBool::new(true),
                id: None,
            },
        )
        .cast::<Instance<File>>();

        // 1. Plain file read: grows SOURCE_SCRATCH, then reuses without exposing trailing bytes.
        let mut dst = vec![0u8; 4096];
        let req_large = Request {
            options: 0,
            destination: dst.as_mut_ptr().cast(),
            _page_offset: 0,
            destination_size: 4096,
            source: file_obj.cast(),
            offset: 0,
            source_size: 4096,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        assert!(matches!(execute(&req_large, Some(&Destination::Title)), Ok(Served::Plain)));
        assert_eq!(dst, large_bytes);
        let (ptr1, cap1) = SOURCE_SCRATCH.with(|c| {
            let b = c.borrow();
            (b.as_ptr() as usize, b.capacity())
        });

        // Shorter file read into a differently-patterned prefix leaves trailing scratch bytes untouched.
        let small_bytes = vec![0x55u8; 512];
        std::fs::write(&temp_path, &small_bytes).expect("rewrite temp file");
        let mut dst_small = vec![0u8; 512];
        let req_small = Request {
            destination: dst_small.as_mut_ptr().cast(),
            destination_size: 512,
            source_size: 512,
            ..req_large
        };
        assert!(matches!(execute(&req_small, Some(&Destination::Title)), Ok(Served::Plain)));
        assert_eq!(dst_small, small_bytes);
        let (ptr2, cap2) = SOURCE_SCRATCH.with(|c| {
            let b = c.borrow();
            (b.as_ptr() as usize, b.capacity())
        });
        assert_eq!(ptr1, ptr2, "steady-state SOURCE_SCRATCH allocation must be reused");
        assert_eq!(cap1, cap2);

        // 2. ZLIB + BCPack intermediate: oversized intermediate_size must only expose exact inflated bytes.
        let first_payload = vec![0x7Eu8; 1024];
        let first_zlib = zlib_compress(&first_payload);
        let req_z1 = Request {
            options: MEMORY_SOURCE | ZLIB | BCPACK,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: 1024,
            source: first_zlib.as_ptr().cast(),
            offset: 0,
            source_size: first_zlib.len() as u32,
            intermediate_size: 2048,
            tag: 0,
            name: std::ptr::null(),
        };
        let seen1 = with_unpacked_source(&req_z1, 1, |s| Ok(s.to_vec())).expect("first inflate");
        assert_eq!(seen1, first_payload);
        let inter_ptr1 = INTERMEDIATE_SCRATCH.with(|c| c.borrow().as_ptr() as usize);

        let second_payload = vec![0x23u8; 256];
        let second_zlib = zlib_compress(&second_payload);
        let req_z2 = Request {
            options: MEMORY_SOURCE | ZLIB | BCPACK,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: 256,
            source: second_zlib.as_ptr().cast(),
            offset: 0,
            source_size: second_zlib.len() as u32,
            intermediate_size: 1024,
            tag: 0,
            name: std::ptr::null(),
        };
        let seen2 = with_unpacked_source(&req_z2, 1, |s| Ok(s.to_vec())).expect("second inflate");
        assert_eq!(seen2, second_payload);
        let inter_ptr2 = INTERMEDIATE_SCRATCH.with(|c| c.borrow().as_ptr() as usize);
        assert_eq!(inter_ptr1, inter_ptr2, "INTERMEDIATE_SCRATCH must reuse buffer across requests");

        // 3. Outlier (> SCRATCH_RETAIN_CAP) must not inflate retained TLS capacities.
        {
            let _outlier_src = Scratch::take(&SOURCE_SCRATCH, SCRATCH_RETAIN_CAP + 4096);
            let _outlier_int = Scratch::take(&INTERMEDIATE_SCRATCH, SCRATCH_RETAIN_CAP + 4096);
        }
        assert!(SOURCE_SCRATCH.with(|c| c.borrow().capacity()) <= SCRATCH_RETAIN_CAP);
        assert!(INTERMEDIATE_SCRATCH.with(|c| c.borrow().capacity()) <= SCRATCH_RETAIN_CAP);

        release(file_obj);
        let _ = std::fs::remove_file(&temp_path);
    }
}

#[cfg(test)]
mod merge_tests {
    use super::queue_tests::{queue_for_test, status_array_for_test};
    use super::*;

    /// A stand-in file object: only its address is compared, never read through.
    const FILE_A: usize = 0x1000;
    const FILE_B: usize = 0x2000;
    /// A read's size in these tests, as a typical texture run's source.
    const READ_BYTES: u32 = 48 << 10;

    fn file_read(file: usize, offset: u64, size: u32) -> Request {
        Request {
            options: ZLIB,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: size,
            source: file as *const c_void,
            offset,
            source_size: size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    #[test]
    fn a_read_that_starts_where_the_last_ends_in_the_same_file_continues_it() {
        let last = file_read(FILE_A, 0, READ_BYTES);
        let next = file_read(FILE_A, u64::from(READ_BYTES), READ_BYTES);
        assert!(continues(&last, &next));
    }

    #[test]
    fn a_read_after_a_gap_continues_only_within_the_merge_gap() {
        let last = file_read(FILE_A, 0, READ_BYTES);
        let end = u64::from(READ_BYTES);
        assert!(continues(&last, &file_read(FILE_A, end + MERGE_GAP, READ_BYTES)));
        assert!(!continues(&last, &file_read(FILE_A, end + MERGE_GAP + 1, READ_BYTES)));
    }

    #[test]
    fn reads_of_another_file_or_earlier_bytes_or_memory_do_not_continue() {
        let last = file_read(FILE_A, 1 << 20, READ_BYTES);
        assert!(!continues(&last, &file_read(FILE_B, (1 << 20) + u64::from(READ_BYTES), READ_BYTES)));
        assert!(!continues(&last, &file_read(FILE_A, 0, READ_BYTES)));
        let mut from_memory = file_read(FILE_A, (1 << 20) + u64::from(READ_BYTES), READ_BYTES);
        from_memory.options |= MEMORY_SOURCE;
        assert!(!continues(&last, &from_memory));
    }

    #[test]
    fn a_merged_read_covers_from_the_first_request_not_held_to_the_last() {
        let of = |held: &[u8]| to_read(held.iter().map(|h| *h == 1));
        assert_eq!(of(&[1, 1, 1]), None);
        assert_eq!(of(&[0, 0, 0]), Some(0..3));
        assert_eq!(of(&[1, 0, 1, 0, 1]), Some(1..4));
        assert_eq!(of(&[1, 1, 0]), Some(2..3));
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn a_request_inside_a_merged_span_gets_exactly_its_own_bytes() {
        // The span: 256 bytes of file A from offset 1000, byte i holding i.
        let span_start = 1000;
        let span: Vec<u8> = (0..=255).collect();
        SPAN.set(Some((FILE_A, span_start, span)));
        let request = file_read(FILE_A, span_start + 16, 8);
        let mut out = [0u8; 8];
        assert_eq!(read_from(&request, &mut out), Ok(8));
        let expected: Vec<u8> = (16..24).collect();
        assert_eq!(out.as_slice(), expected.as_slice());
        SPAN.set(None);
    }

    #[test]
    fn a_request_execute_refuses_is_never_held_nor_looked_at() {
        // `FILE_A` is no file: looking at it would fault.
        let mut pages = file_read(FILE_A, 0, READ_BYTES);
        pages.options |= PAGE_DESTINATION | ZLIB;
        assert!(!held(&pages));
        let mut nothing = file_read(FILE_A, 0, READ_BYTES);
        nothing.options |= ZLIB;
        nothing.source = std::ptr::null_mut();
        assert!(!held(&nothing));
        let mut plain = file_read(FILE_A, 0, READ_BYTES);
        plain.options = 0;
        assert!(!held(&plain));
    }

    #[test]
    fn a_request_not_wholly_inside_the_span_reads_its_own_bytes_from_the_file() {
        let bytes: Vec<u8> = (0..4096_u32).map(|i| (i * 7 + i / 256) as u8).collect();
        let path = std::env::temp_dir().join(format!("larp-span-{}.bin", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let file = open_file_for_test(&path);
        // The span says other bytes than the file, so who answered can be told.
        SPAN.set(Some((file as usize, 1000, vec![0xEE; 1000])));
        for (at, len, from_span) in [(0, 64, false), (990, 20, false), (1000, 1000, true), (1990, 20, false), (3000, 96, false)] {
            let mut request = file_read(FILE_A, at as u64, len as u32);
            request.source = file.cast();
            let mut out = vec![0; len];
            assert_eq!(read_from(&request, &mut out), Ok(len));
            assert!(if from_span { out.iter().all(|b| *b == 0xEE) } else { out == bytes[at..at + len] }, "at {at}");
        }
        SPAN.set(None);
        release(file);
        let _ = std::fs::remove_file(&path);
    }

    fn open_file_for_test(path: &std::path::Path) -> *mut Instance<File> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut raw = std::ptr::null_mut();
        assert_eq!(open_file(std::ptr::null(), wide.as_ptr(), std::ptr::null(), &mut raw), S_OK);
        raw.cast()
    }

    #[test]
    fn file_read_completes_after_title_releases_file_handle() {
        let path = std::env::temp_dir().join(format!("larp-dstorage-file-addref-{}", std::process::id()));
        let expected: Vec<u8> = (0..64u8).map(|b| b.wrapping_mul(3).wrapping_add(7)).collect();
        std::fs::write(&path, &expected).unwrap();

        let file = open_file_for_test(&path);
        // SAFETY: newly created file with refcount 1.
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);

        let q = queue_for_test();
        let array = status_array_for_test(1);
        let mut out = [0u8; 32];
        let req = Request {
            options: 0,
            destination: out.as_mut_ptr().cast(),
            _page_offset: 0,
            destination_size: out.len() as u32,
            source: file.cast(),
            offset: 16,
            source_size: out.len() as u32,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        enqueue_request(q, &req);
        // SAFETY: queue now holds a second reference on `file`.
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 2);

        // Title drops its own reference immediately after enqueueing, before Submit.
        assert_eq!(release::<File>(file), 1);

        enqueue_status(q, array, 0);
        submit(q);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !is_complete(array, 0) {
            assert!(std::time::Instant::now() < deadline, "file read did not complete in time");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        assert_eq!(status_result(array, 0), S_OK);
        assert_eq!(&out[..], &expected[16..48]);
        // `open_file` opens without `FILE_SHARE_DELETE`; immediate removal proves
        // the worker released the last `IDStorageFile` reference and closed its
        // OS handles before publishing status completion.
        std::fs::remove_file(&path).unwrap();

        release(array);
        release(q);
    }

    #[test]
    fn closing_queue_and_closed_enqueue_release_file_reference() {
        let path = std::env::temp_dir().join(format!("larp-dstorage-file-close-{}", std::process::id()));
        std::fs::write(&path, [0x5Au8; 64]).unwrap();
        let file = open_file_for_test(&path);

        let make_req = |options: u64, source_size: u32| Request {
            options,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: source_size,
            source: file.cast(),
            offset: 0,
            source_size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };

        // 1. Unsubmitted file read dropped by `close(q)` releases its reference.
        let q1 = queue_for_test();
        enqueue_request(q1, &make_req(0, 16));
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 2);
        close(q1);
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);
        release(q1);

        // 2. Submitted-but-unstarted file read dropped by `close(q)` releases its reference.
        let q2 = queue_for_test();
        let scheduler = scheduler().unwrap();
        let source_size = {
            let mut lanes = scheduler.lock();
            lanes.staged += 1;
            u32::try_from(lanes.staging.max(1)).unwrap_or(u32::MAX)
        };
        enqueue_request(q2, &make_req(0, source_size));
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 2);
        {
            let mut lanes = scheduler.lock();
            // SAFETY: test holds `q2` until `release(q2)`.
            let q_id = unsafe { (*q2).state.id };
            lanes.submit(q_id);
            assert_eq!(lanes.lanes[&q_id].reads.len(), 1);
        }
        close(q2);
        {
            let mut lanes = scheduler.lock();
            lanes.staged -= 1;
            scheduler.work.notify_all();
        }
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);
        release(q2);

        // 3. Enqueueing onto an already-closed queue releases its reference immediately.
        let q3 = queue_for_test();
        close(q3);
        enqueue_request(q3, &make_req(0, 16));
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);

        // 4. Memory-source and unsupported-option requests do not touch `file`'s refcount.
        let q4 = queue_for_test();
        enqueue_request(q4, &make_req(MEMORY_SOURCE, 16));
        enqueue_request(q4, &make_req(PAGE_DESTINATION, 16));
        enqueue_request(q4, &make_req(1 << 23, 16));
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);
        close(q4);
        release(q3);
        release(q4);

        assert_eq!(release::<File>(file), 0);
        std::fs::remove_file(&path).unwrap();
    }
}
