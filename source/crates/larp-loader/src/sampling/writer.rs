//! The sampler's other half, at the ordinary priority: finds the threads and
//! the images, writes the file, and says the cost in the log. Whatever may
//! wait or allocate is done here and never while a thread is stopped by this
//! thread, which stops none.

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::Ordering;
use std::time::Duration;

use larp_core::marks::counter;
use windows_sys::Wdk::System::Threading::{
    NtQueryInformationThread, ThreadBasicInformation, ThreadQuerySetWin32StartAddress,
};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HMODULE, LocalFree};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GetModuleFileNameW, GetModuleHandleExW, GetProcAddress,
};
use windows_sys::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetModuleInformation, MODULEINFO};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, GetThreadDescription, GetThreadId, GetThreadTimes, THREAD_GET_CONTEXT,
    THREAD_QUERY_INFORMATION, THREAD_SET_INFORMATION, THREAD_SUSPEND_RESUME, WaitForSingleObject,
};

use super::unwind::{HOLES, Image};
use super::{CHUNKS, FREE, FROM_FRAME, FULL, Kind, MAGIC, Newcomer, Shared, second, stamp};

/// Between two looks at the chunks.
pub(super) const LOOK: Duration = Duration::from_millis(50);
/// The file ends at this size.
const MOST: u64 = 3 << 30;
/// `SYNCHRONIZE`: whether a thread has ended.
const SYNCHRONIZE: u32 = 0x0010_0000;

/// A thread as it was written last.
struct Found {
    number: u16,
    handle: usize,
    made: u64,
    start: u64,
    name: String,
    group: &'static str,
    entry: usize,
    /// Passes left in which its name is asked for at once: a thread is named
    /// after it starts.
    young: u8,
}

struct Writer {
    file: std::fs::File,
    size: u64,
    failed: bool,
    threads: HashMap<u32, Found>,
    next: u16,
    images: Vec<usize>,
}

fn time(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

const NONE: FILETIME = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };

type NextThread = unsafe extern "system" fn(HANDLE, HANDLE, u32, u32, u32, *mut HANDLE) -> i32;

/// `NtGetNextThread`: a snapshot (`CreateToolhelp32Snapshot`) lists the whole
/// system's threads and takes some ms.
fn next_thread() -> Option<NextThread> {
    let ntdll: Vec<u16> = "ntdll.dll".encode_utf16().chain([0]).collect();
    // SAFETY: plain lookups in a library always loaded; the function has
    // this signature.
    unsafe {
        let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(ntdll.as_ptr());
        let found = GetProcAddress(module, c"NtGetNextThread".as_ptr().cast())?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, NextThread>(found))
    }
}

/// `THREAD_BASIC_INFORMATION`.
#[repr(C)]
struct Basic {
    status: i32,
    teb: usize,
    id: [usize; 2],
    affinity: usize,
    priority: [i32; 2],
}

/// The thread's start and where its stack ends.
fn start_and_end(thread: HANDLE) -> (u64, u64) {
    let mut start = 0usize;
    let mut basic = Basic { status: 0, teb: 0, id: [0; 2], affinity: 0, priority: [0; 2] };
    let mut end = 0u64;
    let mut read = 0;
    // SAFETY: outputs of the sizes said; the read of the thread's block goes
    // through the system, as the thread may end meanwhile.
    unsafe {
        NtQueryInformationThread(thread, ThreadQuerySetWin32StartAddress, (&raw mut start).cast(), 8, std::ptr::null_mut());
        let size = size_of::<Basic>() as u32;
        if NtQueryInformationThread(thread, ThreadBasicInformation, (&raw mut basic).cast(), size, std::ptr::null_mut()) >= 0
            && basic.teb != 0
        {
            ReadProcessMemory(GetCurrentProcess(), (basic.teb + 8) as *const _, (&raw mut end).cast(), 8, &mut read);
        }
    }
    (start as u64, end)
}

fn name_of(thread: HANDLE) -> String {
    let mut text = std::ptr::null_mut();
    // SAFETY: the system's string, freed with `LocalFree`.
    unsafe {
        if GetThreadDescription(thread, &mut text) < 0 || text.is_null() {
            return String::new();
        }
        let len = (0..256).take_while(|&i| *text.add(i) != 0).count();
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        name
    }
}

/// When the thread was made and when it ended.
fn times(thread: HANDLE) -> (u64, u64) {
    let [mut made, mut ended, mut kernel, mut user] = [NONE; 4];
    // SAFETY: a thread's handle and outputs of the right kind.
    unsafe { GetThreadTimes(thread, &mut made, &mut ended, &mut kernel, &mut user) };
    (time(made), time(ended))
}

/// The stretches of an image that cannot be read; `None` if there are more
/// than are kept, or its headers are among them.
pub(super) fn holes(base: usize, size: usize) -> Option<[(u32, u32); HOLES]> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery};
    let mut holes = [(0, 0); HOLES];
    let mut n = 0;
    let mut at = base;
    while at < base + size {
        // SAFETY: zeroed is valid; an output of the size said.
        let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        let got = unsafe { VirtualQuery(at as *const _, &mut m, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 || m.RegionSize == 0 {
            return None;
        }
        let to = m.BaseAddress as usize + m.RegionSize;
        if m.State != MEM_COMMIT || m.Protect & (PAGE_NOACCESS | PAGE_GUARD | PAGE_EXECUTE) != 0 {
            if at == base {
                return None;
            }
            let (from, to) = ((at - base) as u32, (to.min(base + size) - base) as u32);
            match n {
                1.. if holes[n - 1].1 == from => holes[n - 1].1 = to,
                _ => {
                    *holes.get_mut(n)? = (from, to);
                    n += 1;
                }
            }
        }
        at = to;
    }
    Some(holes)
}

impl Writer {
    fn write(&mut self, bytes: &[u8]) {
        if !self.failed {
            self.size += bytes.len() as u64;
            if let Err(e) = self.file.write_all(bytes) {
                self.failed = true;
                tracing::warn!("sampling: the file cannot be written any more ({e}); sampling ends");
            }
        }
    }

    fn record(&mut self, kind: Kind, parts: &[&[u8]]) {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        let mut bytes = Vec::with_capacity(len + 4);
        bytes.extend_from_slice(&[kind as u8, 0]);
        bytes.extend_from_slice(&(len.min(65_535) as u16).to_le_bytes());
        for part in parts {
            bytes.extend_from_slice(part);
        }
        bytes.truncate(4 + 65_535);
        self.write(&bytes);
    }

    /// The counter, the time stamp counter and the system's time together,
    /// so that any two can be compared.
    fn header(&mut self) {
        let mut now = NONE;
        // SAFETY: an output of the right kind.
        unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime(&mut now) };
        let processors = std::thread::available_parallelism().map_or(1, |n| n.get()) as u32;
        self.record(
            Kind::Header,
            &[
                &second().to_le_bytes(),
                &counter().to_le_bytes(),
                &stamp().to_le_bytes(),
                &time(now).to_le_bytes(),
                &std::process::id().to_le_bytes(),
                &processors.to_le_bytes(),
            ],
        );
    }

    /// Images loaded since the last pass: each is kept loaded from here on,
    /// so that its tables can be read at any time.
    fn images(&mut self, shared: &Shared) {
        let mut modules: Vec<HMODULE> = vec![std::ptr::null_mut(); 2048];
        let mut needed = 0u32;
        let size = (modules.len() * size_of::<HMODULE>()) as u32;
        // SAFETY: an output of the size said.
        if unsafe { K32EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), size, &mut needed) } == 0 {
            return;
        }
        modules.truncate(needed as usize / size_of::<HMODULE>());
        for module in modules {
            let base = module as usize;
            if self.images.contains(&base) {
                continue;
            }
            // SAFETY: plain queries by an address; the reference taken keeps
            // the image loaded.
            let (info, path) = unsafe {
                let mut kept = std::ptr::null_mut();
                if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, module as *const u16, &mut kept) == 0 {
                    continue;
                }
                let mut info: MODULEINFO = std::mem::zeroed();
                if K32GetModuleInformation(GetCurrentProcess(), module, &mut info, size_of::<MODULEINFO>() as u32) == 0 {
                    continue;
                }
                let mut path = [0u16; 1024];
                let len = GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) as usize;
                (info, String::from_utf16_lossy(&path[..len.min(path.len())]))
            };
            self.images.push(base);
            let size = info.SizeOfImage as usize;
            let holes = holes(base, size);
            // The linker's time stamp, by which the reader knows the file again.
            // SAFETY: a header of the image, all of which can be read.
            let made = if holes.is_some() { unsafe { ((base + ((base + 0x3C) as *const u32).read() as usize + 8) as *const u32).read_unaligned() } } else { 0 };
            self.record(
                Kind::Image,
                &[&(base as u64).to_le_bytes(), &(size as u32).to_le_bytes(), &made.to_le_bytes(), &[u8::from(holes.is_some())], path.as_bytes()],
            );
            if holes.is_none() {
                tracing::warn!("sampling: {path} cannot be read here; calls through it are not followed");
            }
            if let Some(holes) = holes {
                // SAFETY: readable but for the holes and kept loaded, as just seen to.
                let image = unsafe { Image::at(base, size, holes) };
                let mut images = shared.images.lock().unwrap_or_else(|e| e.into_inner());
                images.push(image);
                shared.image_count.store(images.len(), Ordering::Release);
            }
        }
    }

    /// Threads come and gone since the last pass; with `all`, the names and
    /// groups of the others too.
    fn threads(&mut self, shared: &Shared, next: NextThread, all: bool) {
        // SAFETY: a plain query.
        let me = unsafe { GetCurrentThreadId() };
        let sampler = shared.own[0].load(Ordering::Acquire);
        let groups: HashMap<u32, (&'static str, usize)> =
            if all { (shared.sources.groups)().into_iter().map(|(id, group, entry)| (id, (group, entry))).collect() } else { HashMap::new() };
        let (mut new, mut gone) = (Vec::new(), Vec::new());
        // The ended first: their ids are given out again only once their
        // handles are closed, which the sampler does.
        let ended: Vec<u32> = self
            .threads
            .iter()
            // SAFETY: a handle that is closed only after this lets go of it.
            .filter(|(_, t)| unsafe { WaitForSingleObject(t.handle as HANDLE, 0) } == 0)
            .map(|(&id, _)| id)
            .collect();
        for id in ended {
            let Some(t) = self.threads.remove(&id) else { continue };
            let (_, at) = times(t.handle as HANDLE);
            self.record(Kind::Ended, &[&t.number.to_le_bytes(), &at.to_le_bytes()]);
            gone.push(t.number);
        }
        let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_INFORMATION | THREAD_QUERY_INFORMATION | SYNCHRONIZE;
        let mut before: HANDLE = std::ptr::null_mut();
        let mut close = false;
        loop {
            let mut thread: HANDLE = std::ptr::null_mut();
            // SAFETY: this process, and the open handle of the thread before.
            let status = unsafe { next(GetCurrentProcess(), before, access, 0, 0, &mut thread) };
            if close {
                // SAFETY: opened by the call before, not kept.
                unsafe { CloseHandle(before) };
            }
            if status < 0 || thread.is_null() {
                break;
            }
            // SAFETY: an open thread's handle.
            let id = unsafe { GetThreadId(thread) };
            (before, close) = (thread, true);
            if id == 0 || id == me || id == sampler || self.threads.contains_key(&id) || self.next == u16::MAX {
                continue;
            }
            // SAFETY: as above.
            if unsafe { WaitForSingleObject(thread, 0) } == 0 {
                continue; // ended already
            }
            close = false;
            let (start, end) = start_and_end(thread);
            let (made, _) = times(thread);
            let number = self.next;
            self.next += 1;
            self.threads.insert(id, Found { number, handle: thread as usize, made, start, name: String::new(), group: "", entry: 0, young: 20 });
            self.say(id);
            new.push(Newcomer { number, handle: thread as usize, end });
        }
        let ids: Vec<u32> = self.threads.iter().filter(|(_, t)| all || t.young > 0).map(|(&id, _)| id).collect();
        for id in ids {
            let Some(t) = self.threads.get_mut(&id) else { continue };
            t.young = t.young.saturating_sub(1);
            let name = name_of(t.handle as HANDLE);
            let (group, entry) = if all { groups.get(&id).copied().unwrap_or((t.group, t.entry)) } else { (t.group, t.entry) };
            if name != t.name || (group, entry) != (t.group, t.entry) {
                (t.name, t.group, t.entry) = (name, group, entry);
                self.say(id);
            }
        }
        if !new.is_empty() || !gone.is_empty() {
            let mut inbox = shared.inbox.lock().unwrap_or_else(|e| e.into_inner());
            inbox.new.append(&mut new);
            inbox.gone.append(&mut gone);
        }
    }

    fn say(&mut self, id: u32) {
        let Some(t) = self.threads.get(&id) else { return };
        let (number, made, start, entry) = (t.number, t.made, t.start, t.entry as u64);
        let text = format!("{}\n{}", t.group, t.name);
        self.record(
            Kind::Thread,
            &[&number.to_le_bytes(), &id.to_le_bytes(), &made.to_le_bytes(), &start.to_le_bytes(), &entry.to_le_bytes(), text.as_bytes()],
        );
    }

    /// The chunks that are full, in the order they were filled.
    fn chunks(&mut self, shared: &Shared, at: &mut usize) {
        for _ in 0..CHUNKS {
            let chunk = &shared.chunks[*at];
            if chunk.state.load(Ordering::Acquire) != FULL {
                return;
            }
            // SAFETY: a full chunk is this thread's until it is free again.
            let bytes = unsafe { &(&*chunk.bytes.get())[..chunk.len.load(Ordering::Relaxed)] };
            self.write(bytes);
            chunk.state.store(FREE, Ordering::Release);
            *at = (*at + 1) % CHUNKS;
        }
    }
}

pub(super) fn run(shared: &Shared, file: std::fs::File) {
    let mut w = Writer { file, size: 0, failed: false, threads: HashMap::new(), next: 0, images: Vec::new() };
    w.write(MAGIC);
    w.header();
    let Some(next) = next_thread() else {
        tracing::warn!("sampling: this system does not list our threads; nothing is sampled");
        shared.ended.store(true, Ordering::Release);
        return;
    };
    while (shared.sources.frame)() < FROM_FRAME || shared.own[0].load(Ordering::Acquire) == 0 {
        if shared.ended.load(Ordering::Acquire) {
            return;
        }
        std::thread::sleep(LOOK);
    }
    let (mut at, mut looks, mut stuck) = (0, 0u32, (0, 0));
    while !shared.ended.load(Ordering::Acquire) {
        if looks % 40 == 0 {
            w.images(shared);
        }
        if looks % 2 == 0 {
            w.threads(shared, next, looks % 20 == 0);
        }
        stuck = super::rescue(stuck);
        w.chunks(shared, &mut at);
        looks = looks.wrapping_add(1);
        if looks % 200 == 0 {
            let [rounds, threads, stopped, own, period, lost, idled] = shared.said.each_ref().map(|v| v.load(Ordering::Relaxed));
            tracing::info!(
                "sampling: {rounds} looks a second at {threads} threads ({:.1} ms apart); the thread stopped most stood {:.2}% of \
                 its time, the sampler ran {:.1}% of one processor; {:.1}% of the looks at a thread at work found it without a \
                 processor since the look before (over ten: how long threads ran is not to be trusted; under it one \
                 thread among many may still have gone without); {lost} samples or marks \
                 lost so far; the file {} MB",
                period as f64 / 1e3,
                stopped as f64 / 1e4,
                own as f64 / 1e4,
                idled as f64 / 1e4,
                w.size >> 20
            );
        }
        if w.size > MOST || w.failed {
            tracing::info!("sampling: ended, the file is {} MB", w.size >> 20);
            shared.ended.store(true, Ordering::Release);
            break;
        }
        std::thread::sleep(LOOK);
    }
    // What the sampler had in hand; it looks at `ended` at each round.
    std::thread::sleep(LOOK * 2);
    w.chunks(shared, &mut at);
    let _ = w.file.sync_all();
}
