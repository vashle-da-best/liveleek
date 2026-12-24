//! What a crash report is written with, made for use inside an exception
//! filter: the faulting thread may hold any lock, its heap may be broken,
//! and nobody may be reading our output any more.
//!
//! - [`Text`]: a report's text in memory set aside at the start. No heap.
//! - [`Entry`]: an entry of `crashes.log`, by plain file calls on a path made
//!   ready at the start. No heap and no lock of ours or Rust's. What is
//!   written is safe even if the process ends in the middle of a report.
//! - [`print`]: the console or the launcher's pipe. `eprintln!` panics when
//!   the reader is gone and waits for ever when it is there but does not
//!   read (or when another thread stopped while holding the output's lock),
//!   so a thread of its own prints, and the report waits [`PRINT_LIMIT`] at
//!   most. Always after the file. One text is one write: the log's thread
//!   prints too, and would come between two.
//! - [`alone`]: the process is ending and the other threads are gone.
//! - [`put_place`]: `module+rva` from the address space's bookkeeping, not
//!   from the loader, whose lock may be held.

use std::fmt::{self, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_ALWAYS, SYNCHRONIZE, WriteFile,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId, INFINITE};

use crate::crash_dump::Event;

/// How long a report waits for its own text to be printed.
const PRINT_LIMIT: Duration = Duration::from_secs(1);
/// How long one report waits for another thread's to be done.
const TURN_LIMIT: Duration = Duration::from_secs(2);
/// The room for one report: 40 frames and the title's last words.
const ROOM: usize = 64 << 10;
/// Faults inside a report that are reported themselves, in the whole run.
/// Beyond it nothing is: a report that faults each time must come to an end.
const FAULTS_INSIDE: u32 = 4;

/// Text in a buffer of fixed size; what does not fit is left out. Writing to
/// it never fails.
pub(crate) struct Text<'a> {
    room: &'a mut [u8],
    len: usize,
}

impl<'a> Text<'a> {
    pub(crate) fn new(room: &'a mut [u8]) -> Self {
        Text { room, len: 0 }
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.room[..self.len]
    }

    /// Bytes that should be UTF-8; what is not shows as U+FFFD.
    pub(crate) fn put_lossy(&mut self, bytes: &[u8]) {
        for part in bytes.utf8_chunks() {
            let _ = self.write_str(part.valid());
            if !part.invalid().is_empty() {
                let _ = self.write_char(char::REPLACEMENT_CHARACTER);
            }
        }
    }
}

impl Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut n = s.len().min(self.room.len() - self.len);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.room[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// Memory one thread at a time writes to.
struct Shared(std::cell::UnsafeCell<[u8; ROOM]>);
// SAFETY: `REPORT` is used by the holder of `TURN` only, `OUT` as `STATE` says.
unsafe impl Sync for Shared {}

// ------------------------------------------------------------------- turns

/// The thread that writes a report, 0: none.
static TURN: AtomicU32 = AtomicU32::new(0);
static REPORT: Shared = Shared(std::cell::UnsafeCell::new([0; ROOM]));

/// Whose report it is.
pub(crate) enum Turn {
    /// This thread's alone, with [`ROOM`] to write in.
    Ours(Ours),
    /// Another thread is still at its report after [`TURN_LIMIT`]: go on
    /// beside it, with memory of one's own.
    Late,
    /// This thread faulted inside its own report: keep it short.
    Inside,
    /// It did so too often: nothing more.
    Enough,
}

pub(crate) struct Ours(());

impl Ours {
    pub(crate) fn room(&mut self) -> &mut [u8] {
        // SAFETY: this thread holds `TURN`, and `&mut self` lends it once.
        unsafe { &mut *REPORT.0.get() }
    }
}

impl Drop for Ours {
    fn drop(&mut self) {
        TURN.store(0, Ordering::Release);
    }
}

/// Takes the turn to report. So two threads that crash at once do not mix
/// their lines, and neither waits for ever.
pub(crate) fn turn() -> Turn {
    turn_within(TURN_LIMIT)
}

fn turn_within(limit: Duration) -> Turn {
    static INSIDE: AtomicU32 = AtomicU32::new(0);
    // SAFETY: a plain query.
    let me = unsafe { GetCurrentThreadId() };
    let start = Instant::now();
    loop {
        match TURN.compare_exchange(0, me, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => return Turn::Ours(Ours(())),
            Err(holder) if holder == me => {
                return if INSIDE.fetch_add(1, Ordering::Relaxed) < FAULTS_INSIDE { Turn::Inside } else { Turn::Enough };
            }
            Err(_) if start.elapsed() >= limit => return Turn::Late,
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

// -------------------------------------------------------------- crashes.log

/// `crashes.log`'s path as Windows takes it, with its closing zero.
static LOG: OnceLock<Vec<u16>> = OnceLock::new();

/// Sets the crash log's file. False if there is one already.
pub(crate) fn log_to(file: &Path) -> bool {
    LOG.set(wide(file)).is_ok()
}

/// Made at the start, so a crash has nothing left to work out: absolute, and
/// past the old length limit in the form that has none.
fn wide(file: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let units = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let full = std::path::absolute(file).unwrap_or_else(|_| file.to_owned());
    let path = units(&full);
    if path.len() < 240 {
        return path;
    }
    match (full.parent().and_then(|p| p.canonicalize().ok()), full.file_name()) {
        (Some(folder), Some(name)) => units(&folder.join(name)),
        _ => path,
    }
}

/// An entry of the crash log, open: `unix time N, process P`, the text, an
/// empty line. The launcher looks for the first line.
pub(crate) struct Entry(HANDLE);

impl Entry {
    /// None if there is no crash log, or it cannot be opened.
    pub(crate) fn open() -> Option<Entry> {
        let path = LOG.get()?;
        // SAFETY: `path` ends in a zero; no security attributes, no template.
        let file = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_APPEND_DATA | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if file == INVALID_HANDLE_VALUE {
            return None;
        }
        let entry = Entry(file);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut room = [0; 64];
        let mut head = Text::new(&mut room);
        // SAFETY: a plain query.
        let _ = writeln!(head, "unix time {now}, process {}", unsafe { GetCurrentProcessId() });
        entry.write(head.bytes());
        Some(entry)
    }

    pub(crate) fn write(&self, bytes: &[u8]) {
        write_to(self.0, bytes);
    }
}

/// Writes to a file or pipe by plain calls, until it is all written or it
/// cannot be.
fn write_to(file: HANDLE, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        let mut done = 0;
        let n = bytes.len().min(1 << 20) as u32;
        // SAFETY: a handle that is open or refused; `n` bytes are readable.
        let ok = unsafe { WriteFile(file, bytes.as_ptr(), n, &mut done, std::ptr::null_mut()) };
        if ok == 0 || done == 0 {
            return;
        }
        bytes = &bytes[done as usize..];
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.write(b"\n");
        // SAFETY: ours, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

// ------------------------------------------------------------------ printing

/// Nothing to print; `OUT` belongs to nobody.
const IDLE: u32 = 0;
/// `OUT` belongs to a thread that fills it.
const FILLING: u32 = 1;
/// `OUT` belongs to the printing thread.
const ASKED: u32 = 2;
/// The same, and nobody waits for it any more.
const LEFT: u32 = 3;

struct Printer {
    ask: Event,
    done: Event,
    /// The printing thread's id, once it runs.
    thread: AtomicU32,
    state: AtomicU32,
    len: AtomicUsize,
    /// Printed instead of `OUT` if not null: a `Box` handed over with the state.
    whole: AtomicPtr<Vec<u8>>,
}

static PRINTER: OnceLock<Option<Printer>> = OnceLock::new();
static OUT: Shared = Shared(std::cell::UnsafeCell::new([0; ROOM]));

/// Makes the printing thread, parked. Once, before title code runs: at a
/// crash no thread can be started safely.
pub(crate) fn prepare() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    let printer = PRINTER.get_or_init(|| {
        Some(Printer {
            ask: Event::new().ok()?,
            done: Event::new().ok()?,
            thread: AtomicU32::new(0),
            state: AtomicU32::new(IDLE),
            len: AtomicUsize::new(0),
            whole: AtomicPtr::new(std::ptr::null_mut()),
        })
    });
    let Some(printer) = printer else { return };
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let run = move || {
        // SAFETY: a plain query.
        printer.thread.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        loop {
            printer.ask.wait(INFINITE);
            let whole = printer.whole.swap(std::ptr::null_mut(), Ordering::AcqRel);
            // SAFETY: not null, it is `print_whole`'s box, handed over once.
            let whole = (!whole.is_null()).then(|| unsafe { Box::from_raw(whole) });
            match &whole {
                Some(whole) => put(whole),
                None => {
                    let len = printer.len.load(Ordering::Acquire);
                    // SAFETY: the state is `ASKED` or `LEFT`: `OUT` is this thread's.
                    put(unsafe { &(&*OUT.0.get())[..len] });
                }
            }
            if printer.state.compare_exchange(ASKED, FILLING, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                printer.done.set();
            } else {
                printer.state.store(IDLE, Ordering::Release);
            }
        }
    };
    let _ = std::thread::Builder::new().name("larp-crash-print".into()).stack_size(256 << 10).spawn(run);
}

/// Every other thread of ours but the printing one was ended ([`alone`]).
static ALONE: AtomicBool = AtomicBool::new(false);

/// The printing thread's id, 0 if there is none: the end of the process
/// (`threads::detach_all`) lets it live, as the title's end code may crash.
pub(crate) fn printing_thread() -> u32 {
    match PRINTER.get() {
        Some(Some(printer)) => printer.thread.load(Ordering::Acquire),
        _ => 0,
    }
}

/// The other threads were ended, wherever they were: what they held of a
/// report is free again. Called by the thread that ended them.
pub(crate) fn alone() {
    // SAFETY: a plain query.
    let me = unsafe { GetCurrentThreadId() };
    let holder = TURN.load(Ordering::Acquire);
    if holder != me {
        let _ = TURN.compare_exchange(holder, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
    if let Some(Some(printer)) = PRINTER.get() {
        // Asked by a thread that is gone, or being filled by it.
        if printer.state.compare_exchange(ASKED, LEFT, Ordering::AcqRel, Ordering::Acquire).is_err() {
            let _ = printer.state.compare_exchange(FILLING, IDLE, Ordering::AcqRel, Ordering::Relaxed);
        }
    }
    ALONE.store(true, Ordering::Release);
}

/// Whether threads that wait for work of ours are gone: after [`alone`], or
/// once Windows itself has ended them all (`ExitProcess`).
pub(crate) fn ending() -> bool {
    ALONE.load(Ordering::Acquire) || shutting_down()
}

/// Windows has ended every other thread, the printing one too.
fn shutting_down() -> bool {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlDllShutdownInProgress() -> u8;
    }
    // SAFETY: a plain query, which takes no lock.
    unsafe { RtlDllShutdownInProgress() != 0 }
}

/// Straight to the error output, in one piece. What nobody reads is no reason
/// to stop.
fn put(bytes: &[u8]) {
    let mut out = std::io::stderr();
    if ALONE.load(Ordering::Acquire) {
        // Not through Rust's lock on it: a thread that was ended may hold it.
        write_to(std::os::windows::io::AsRawHandle::as_raw_handle(&out), bytes);
    } else {
        let _ = std::io::Write::write_all(&mut out, bytes);
    }
}

/// Prints `bytes`, [`ROOM`] at most, waiting [`PRINT_LIMIT`] at most. False
/// if it was not done by then; so is everything after it, left out, until the
/// reader has taken what was begun. No heap.
pub(crate) fn print(bytes: &[u8]) -> bool {
    match printer() {
        By::Thread(printer) => print_by(printer, || {
            let n = bytes.len().min(ROOM);
            // SAFETY: called with the state `FILLING`, set by this thread:
            // `OUT` is ours.
            unsafe { (&mut *OUT.0.get())[..n].copy_from_slice(&bytes[..n]) };
            printer.len.store(n, Ordering::Release);
        }),
        By::Us => {
            put(bytes);
            true
        }
        By::Nobody => false,
    }
}

/// [`print`] for a text of any length, in one piece too. Not inside an
/// exception filter: it uses the heap.
pub(crate) fn print_whole(text: Vec<u8>) -> bool {
    match printer() {
        By::Thread(printer) => {
            let text = Box::new(text);
            print_by(printer, move || printer.whole.store(Box::into_raw(text), Ordering::Release))
        }
        By::Us => {
            put(&text);
            true
        }
        By::Nobody => false,
    }
}

/// Who prints.
enum By {
    Thread(&'static Printer),
    /// Before `prepare`, or a fault of the printing thread itself.
    Us,
    /// Windows is ending the process: nobody could stop a write that hangs.
    Nobody,
}

fn printer() -> By {
    if shutting_down() {
        return By::Nobody;
    }
    // SAFETY: a plain query.
    let me = unsafe { GetCurrentThreadId() };
    match PRINTER.get() {
        Some(Some(printer)) => match printer.thread.load(Ordering::Acquire) {
            // It had not run yet when the other threads were ended.
            0 if ALONE.load(Ordering::Acquire) => By::Us,
            id if id == me => By::Us,
            _ => By::Thread(printer),
        },
        _ => By::Us,
    }
}

/// `fill` says what: called once the thread is free, not at all if it is not
/// in time.
fn print_by(printer: &Printer, fill: impl FnOnce()) -> bool {
    let end = Instant::now() + PRINT_LIMIT;
    while let Err(now) = printer.state.compare_exchange(IDLE, FILLING, Ordering::AcqRel, Ordering::Acquire) {
        if now == LEFT || Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    fill();
    printer.state.store(ASKED, Ordering::Release);
    printer.ask.set();
    loop {
        // Rounded up, or the last millisecond is a busy one.
        let left = end.saturating_duration_since(Instant::now()).as_millis() as u32 + 1;
        let said = printer.done.wait(left);
        // By the state, not by the signal alone: that may be an earlier one's.
        if printer.state.load(Ordering::Acquire) != ASKED {
            break;
        }
        if !said && printer.state.compare_exchange(ASKED, LEFT, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            return false;
        }
    }
    printer.state.store(IDLE, Ordering::Release);
    true
}

// ------------------------------------------------------------------- places

/// Room for a path of 536 characters: the stack may be nearly used up.
const PATH: usize = 136;

/// Writes `module+rva`, or the bare address.
pub(crate) fn put_place(out: &mut dyn Write, address: usize) {
    if !put_module(out, address) {
        let _ = write!(out, "{address:#x}");
    }
}

/// Writes `module+rva` if `address` is in an image; false if not, with
/// nothing written.
pub(crate) fn put_module(out: &mut dyn Write, address: usize) -> bool {
    let mut path = [0u64; PATH];
    let (base, path) = match mapped_path(address, &mut path) {
        Some(found) => found,
        None => match loader_path(address, &mut path) {
            Some(found) => found,
            None => return false,
        },
    };
    let name = path.rsplit(|&u| u == u16::from(b'\\') || u == u16::from(b'/')).next().unwrap_or(path);
    for c in char::decode_utf16(name.iter().copied()) {
        let _ = out.write_char(c.unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    let _ = write!(out, "+{:#x}", address - base);
    true
}

/// The image at `address`: its base, and the file it was mapped from, as the
/// kernel knows it. Two system calls, no lock of this process.
fn mapped_path(address: usize, room: &mut [u64; PATH]) -> Option<(usize, &[u16])> {
    use windows_sys::Wdk::Storage::FileSystem::NtQueryVirtualMemory;
    use windows_sys::Win32::Foundation::UNICODE_STRING;
    use windows_sys::Win32::System::Memory::{MEM_IMAGE, MEMORY_BASIC_INFORMATION, VirtualQuery};
    /// `MemoryMappedFilenameInformation`: a `UNICODE_STRING` and its text.
    const FILE_NAME: i32 = 2;
    // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: reads the address space's bookkeeping, not `address` itself.
    let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
    if n == 0 || info.Type != MEM_IMAGE {
        return None;
    }
    let size = size_of_val(room);
    // SAFETY: our own process (-1); the buffer's size is passed.
    let status = unsafe {
        NtQueryVirtualMemory(
            -1isize as HANDLE,
            info.AllocationBase,
            FILE_NAME,
            room.as_mut_ptr().cast(),
            size,
            std::ptr::null_mut(),
        )
    };
    if status < 0 {
        return None;
    }
    // SAFETY: the call filled in a UNICODE_STRING, for which the buffer is
    // aligned and large enough.
    let name = unsafe { room.as_ptr().cast::<UNICODE_STRING>().read() };
    let (from, len) = ((name.Buffer as usize).checked_sub(room.as_ptr() as usize)?, usize::from(name.Length));
    if len == 0 || !from.is_multiple_of(2) || from + len > size {
        return None;
    }
    // SAFETY: inside the buffer, as checked, and aligned for u16.
    let path = unsafe { std::slice::from_raw_parts(room.as_ptr().cast::<u16>().add(from / 2), len / 2) };
    Some((info.AllocationBase as usize, path))
}

/// The same from the loader, where the kernel does not say.
fn loader_path(address: usize, room: &mut [u64; PATH]) -> Option<(usize, &[u16])> {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    let mut module = std::ptr::null_mut();
    // SAFETY: looks up the module containing `address`; no reference taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return None;
    }
    let most = size_of_val(room) / 2;
    // SAFETY: `module` is a loaded module; the buffer's length is passed.
    let len = unsafe { GetModuleFileNameW(module, room.as_mut_ptr().cast(), most as u32) } as usize;
    // SAFETY: inside the buffer, whatever length came back.
    let path = unsafe { std::slice::from_raw_parts(room.as_ptr().cast::<u16>(), len.min(most)) };
    Some((module as usize, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_that_does_not_fit_is_cut_between_characters() {
        let mut room = [0; 6];
        let mut text = Text::new(&mut room);
        write!(text, "abcd\u{e9}\u{e9}").unwrap();
        assert_eq!(text.bytes(), "abcd\u{e9}".as_bytes());
        write!(text, "more").unwrap();
        assert_eq!(text.bytes(), "abcd\u{e9}".as_bytes());
        let mut room = [0; 16];
        let mut text = Text::new(&mut room);
        text.put_lossy(b"a\xffb");
        assert_eq!(text.bytes(), "a\u{fffd}b".as_bytes());
    }

    /// The kernel names an image as the loader does.
    #[test]
    fn both_ways_name_the_same_image() {
        unsafe extern "system" {
            fn GetModuleHandleA(name: *const u8) -> HANDLE;
        }
        let name = |path: &[u16]| {
            String::from_utf16_lossy(path).rsplit('\\').next().unwrap().to_ascii_lowercase()
        };
        // SAFETY: names that end in a zero.
        let dlls = [c"ntdll.dll", c"kernel32.dll", c"kernelbase.dll"]
            .map(|n| unsafe { GetModuleHandleA(n.as_ptr().cast()) } as usize + 0x1234);
        for address in dlls.into_iter().chain([both_ways_name_the_same_image as *const () as usize]) {
            let (mut a, mut b) = ([0; PATH], [0; PATH]);
            let kernel = mapped_path(address, &mut a).unwrap();
            let loader = loader_path(address, &mut b).unwrap();
            assert_eq!(kernel.0, loader.0);
            assert_eq!(name(kernel.1), name(loader.1));
        }
        let on_the_stack = 0u8;
        assert!(!put_module(&mut String::new(), &raw const on_the_stack as usize));
        assert!(!put_module(&mut String::new(), 8));
    }

    #[test]
    fn a_long_path_is_made_ready_too() {
        assert!(wide(Path::new("crashes.log")).ends_with(&[u16::from(b'g'), 0]));
        let name = "x".repeat(200) + ".log";
        let folder = std::env::temp_dir().canonicalize().unwrap();
        let path = wide(&std::env::temp_dir().join(name.clone() + &"y".repeat(20)));
        assert_eq!(path.last(), Some(&0));
        let text = String::from_utf16_lossy(&path);
        if path.len() >= 240 {
            assert!(text.starts_with(r"\\?\") && text.starts_with(folder.to_str().unwrap()), "{text}");
        }
    }

    /// One thread at a time, within a limit; a fault inside a report is told
    /// from another thread's, and comes to an end.
    #[test]
    fn turns() {
        let Turn::Ours(ours) = turn() else { panic!("nobody else reports") };
        let other = std::thread::spawn(|| {
            let start = Instant::now();
            (matches!(turn_within(Duration::from_millis(50)), Turn::Late), start.elapsed())
        });
        let (late, waited) = other.join().unwrap();
        assert!(late && waited >= Duration::from_millis(50));
        for _ in 0..FAULTS_INSIDE {
            assert!(matches!(turn(), Turn::Inside));
        }
        assert!(matches!(turn(), Turn::Enough));
        drop(ours);
        assert!(matches!(turn(), Turn::Ours(_)));
    }
}
