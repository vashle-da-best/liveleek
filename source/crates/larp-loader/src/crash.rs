//! Names the faulting code when title code crashes.
//!
//! A vectored handler sees every exception first, so it only prints the
//! kinds that end a process (access violations and the like, and
//! breakpoints: titles assert with `int3`, fatal without a debugger) as
//! first-chance, since a handler may still take them (ntdll's loader does
//! with its own probes). What nobody handles, of any kind (an uncaught C++
//! exception too), is reported from the unhandled-exception filter
//! (`report_unhandled`, which the runtime calls ahead of the title's own)
//! and appended to the crash log, with the title's last debug output, which
//! often states the reason, and a memory dump is written beside the log
//! (`crash_dump`). Panics of ours go to the crash log too.
//!
//! The crash log comes first and the console after it: the launcher that reads
//! our output may be gone, and then printing cannot be relied on. What a
//! report may do inside the filter is in [`crate::crash_out`].

use std::fmt::Write;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{
    EXCEPTION_ACCESS_VIOLATION, EXCEPTION_BREAKPOINT, EXCEPTION_ILLEGAL_INSTRUCTION,
    EXCEPTION_INT_DIVIDE_BY_ZERO, EXCEPTION_PRIV_INSTRUCTION, EXCEPTION_STACK_OVERFLOW,
};

use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, CONTEXT, EXCEPTION_POINTERS, M128A, RtlLookupFunctionEntry,
    RtlVirtualUnwind, SetUnhandledExceptionFilter, UNW_FLAG_NHANDLER,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits;

use crate::crash_out::{self, Entry, Text, Turn, put_module, put_place};

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
/// Frames listed per report.
pub(crate) const MAX_FRAMES: usize = 40;

/// Also appends every unhandled-exception report and panic to `file`, so a
/// crash can be read after the console is gone.
/// Also makes the thread that writes a crash's memory dump next to it
/// ([`crate::crash_dump::prepare`]).
pub fn log_crashes_to(file: std::path::PathBuf) {
    if let Some(folder) = file.parent() {
        crate::crash_dump::prepare(folder);
    }
    crash_out::prepare();
    if crash_out::log_to(&file) {
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            append_to_log(&with_last_words(&format!("larp: panic on thread {:?}: {info}", thread.name().unwrap_or("?"))));
            print(info);
        }));
    }
}

/// Appends a failure that is not an exception (the host GPU's) to the crash
/// log, with the title's last debug output, and prints it. Waits for the
/// printing a second at most, so it may stand before the end of the process.
pub fn log_crash(text: &str) {
    let text = with_last_words(text);
    append_to_log(&text);
    crash_out::print_whole(text);
}

/// `text` as a line, the title's last debug output below it. One text, so
/// that nothing comes between its lines and [`SAID`] is not held while it is
/// written.
fn with_last_words(text: &str) -> Vec<u8> {
    let mut whole = format!("{text}\n").into_bytes();
    with_title_output(|said| whole.extend_from_slice(said));
    whole
}

/// An entry of its own.
fn append_to_log(text: &[u8]) {
    let _turn = crash_out::turn();
    if let Some(entry) = Entry::open() {
        entry.write(text);
    }
}

/// The title's last lines of debug output, kept for crash reports.
static SAID: std::sync::Mutex<std::collections::VecDeque<String>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
const SAID_LINES: usize = 8;

/// Keeps a line of the title's debug output for the next crash report.
pub fn note_title_output(line: &str) {
    if line.is_empty() {
        return;
    }
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.len() == SAID_LINES {
        said.pop_front();
    }
    said.push_back(line.to_owned());
}

/// Hands on the kept lines, one per report line; nothing if another thread
/// holds them (it may be the one that faulted). `each` only copies them: the
/// title's threads wait here to say more.
fn with_title_output(mut each: impl FnMut(&[u8])) {
    use std::sync::TryLockError;
    let said = match SAID.try_lock() {
        Ok(said) => said,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    for line in said.iter() {
        each(b"  title said: ");
        each(line.as_bytes());
        each(b"\n");
    }
}

/// Installs the handlers; call once before running title code.
pub fn report_crashes() {
    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes the exception being dispatched.
        unsafe { report_unhandled(info) };
        EXCEPTION_CONTINUE_SEARCH
    }
    crate::console_insn::configure();
    crash_out::prepare();
    // SAFETY: registers handlers that only read the exception they are
    // given; the title's own filter, once it sets one, takes the place of
    // ours and calls `report_unhandled` first.
    unsafe {
        AddVectoredExceptionHandler(0, Some(handler));
        SetUnhandledExceptionFilter(Some(filter));
    }
    #[cfg(feature = "diagnostics")]
    crate::tls_watch::install();
}

/// What the vectored handler reports as it happens.
const FATAL: [i32; 6] = [
    EXCEPTION_ACCESS_VIOLATION,
    EXCEPTION_ILLEGAL_INSTRUCTION,
    EXCEPTION_PRIV_INSTRUCTION,
    EXCEPTION_INT_DIVIDE_BY_ZERO,
    EXCEPTION_STACK_OVERFLOW,
    EXCEPTION_BREAKPOINT,
];

/// Console CPUs are Zen 2: titles use AMD-only instructions Intel CPUs
/// lack. Does their job instead: `clzero` (`0f 01 fc`) zeroes the 64-byte
/// line at `rax`; `monitorx`/`mwaitx` (`0f 01 fa`/`fb`) are wait hints, so
/// a spin loop around them works with mwaitx as a yield.
unsafe fn emulate_amd_only(info: *mut EXCEPTION_POINTERS) -> bool {
    // SAFETY: the system passes valid exception pointers; the faulting
    // instruction's bytes are readable, as the CPU just fetched them.
    unsafe {
        let record = &*(*info).ExceptionRecord;
        let context = &mut *(*info).ContextRecord;
        if record.ExceptionCode != EXCEPTION_ILLEGAL_INSTRUCTION {
            return false;
        }
        let code = context.Rip as *const u8;
        match code.cast::<[u8; 3]>().read_unaligned() {
            [0x0f, 0x01, 0xfc] => ((context.Rax & !63) as *mut u8).write_bytes(0, 64),
            [0x0f, 0x01, 0xfa] => {}
            [0x0f, 0x01, 0xfb] => std::thread::yield_now(),
            _ => {
                // Only bytes inside the faulting instruction's page are read: the next page may
                // not be mapped.
                let room = 0x1000 - (context.Rip as usize & 0xfff);
                let mut bytes = [0u8; 32];
                let n = room.min(bytes.len());
                std::ptr::copy_nonoverlapping(code, bytes.as_mut_ptr(), n);
                if let Some(pass) = clwb_loop(&bytes[..n]) {
                    // A whole write-back loop in one exception (see `clwb_loop`).
                    let limit = *gpr(context, pass.limit);
                    let base = gpr(context, pass.base);
                    *base = if *base <= limit {
                        base.wrapping_add(((limit - *base) / 64 + 1).wrapping_mul(64))
                    } else {
                        base.wrapping_add(64)
                    };
                    let flags = cmp_flags(*base, limit);
                    context.EFlags = context.EFlags & !CMP_FLAGS | flags;
                    context.Rip += pass.len as u64;
                    return true;
                }
                if n >= 15
                    && let Some(len) = clwb_len(bytes[..15].try_into().unwrap_or([0; 15]))
                {
                    // A write-back hint: the PC's memory is coherent, so it has nothing to do.
                    context.Rip += len as u64;
                    return true;
                }
                let Some(len) = sse4a(code, &mut context.Anonymous.FltSave.XmmRegisters) else {
                    return false;
                };
                context.Rip += len as u64;
                return true;
            }
        }
        context.Rip += 3;
    }
    true
}

/// `clwb m8` (`66 [rex] 0f ae /6`, a memory operand), which Intel CPUs before
/// Ice Lake lack: its length, or `None` for any other instruction.
fn clwb_len(code: [u8; 15]) -> Option<usize> {
    let at = if code[1] & 0xf0 == 0x40 { 2 } else { 1 };
    if code[0] != 0x66 || code[at] != 0x0f || code[at + 1] != 0xae {
        return None;
    }
    let modrm = code[at + 2];
    let (mode, rm) = (modrm >> 6, modrm & 7);
    if mode == 3 || (modrm >> 3) & 7 != 6 {
        return None;
    }
    let mut len = at + 3;
    let mut base = rm;
    if rm == 4 {
        base = code[len] & 7;
        len += 1;
    }
    len += match mode {
        0 if rm == 5 || (rm == 4 && base == 5) => 4,
        1 => 1,
        2 => 4,
        _ => 0,
    };
    Some(len)
}

/// A `clwb` write-back loop as the title's compilers build it, one cache line a
/// pass (`base` and `limit` any registers):
///
/// ```text
/// top: clwb [base]
///      add  base, 0x40
///      cmp  base, limit
///      jbe  top
/// ```
///
/// An exception costs about a microsecond and the title writes back whole
/// buffers this way while it loads, so the loop is done in one: `clwb` has
/// nothing to do on the PC, `base` ends past `limit` as the last pass leaves it.
struct ClwbLoop {
    base: u8,
    limit: u8,
    /// Bytes from `clwb` to the instruction after `jbe`.
    len: usize,
}

fn clwb_loop(code: &[u8]) -> Option<ClwbLoop> {
    // clwb [base]: 66 [40|41] 0f ae, ModRM mod 00, reg 6, no SIB or displacement.
    let (rex, at) = match code.get(1)? {
        0x40 | 0x41 => (code[1], 2),
        _ => (0, 1),
    };
    if *code.first()? != 0x66 || code.get(at..at + 2)? != [0x0f, 0xae] {
        return None;
    }
    let modrm = *code.get(at + 2)?;
    let rm = modrm & 7;
    if modrm >> 6 != 0 || (modrm >> 3) & 7 != 6 || rm == 4 || rm == 5 {
        return None;
    }
    let base = rm | (rex & 1) << 3;
    // add base, 0x40: REX.W(+B) 83 /0 ib.
    let add = at + 3;
    if *code.get(add..add + 4)? != [0x48 | base >> 3, 0x83, 0xc0 | (base & 7), 0x40] {
        return None;
    }
    // cmp base, limit: REX.W 39 /r with base in r/m.
    let cmp = add + 4;
    let &[cmp_rex @ 0x48..=0x4f, 0x39, cmp_modrm] = code.get(cmp..cmp + 3)? else {
        return None;
    };
    if cmp_modrm >> 6 != 3 || (cmp_modrm & 7 | (cmp_rex & 1) << 3) != base {
        return None;
    }
    let limit = (cmp_modrm >> 3) & 7 | (cmp_rex & 4) << 1;
    // jbe top.
    let jump = cmp + 3;
    let len = jump + 2;
    if *code.get(jump)? != 0x76 || i64::from(*code.get(jump + 1)? as i8) != -(len as i64) {
        return None;
    }
    (limit != base).then_some(ClwbLoop { base, limit, len })
}

/// The general register numbered `n` as instructions encode it.
fn gpr(context: &mut CONTEXT, n: u8) -> &mut u64 {
    match n & 15 {
        0 => &mut context.Rax,
        1 => &mut context.Rcx,
        2 => &mut context.Rdx,
        3 => &mut context.Rbx,
        4 => &mut context.Rsp,
        5 => &mut context.Rbp,
        6 => &mut context.Rsi,
        7 => &mut context.Rdi,
        8 => &mut context.R8,
        9 => &mut context.R9,
        10 => &mut context.R10,
        11 => &mut context.R11,
        12 => &mut context.R12,
        13 => &mut context.R13,
        14 => &mut context.R14,
        _ => &mut context.R15,
    }
}

/// The status flags `cmp a, b` leaves (CF, PF, AF, ZF, SF, OF) as `EFLAGS` bits.
fn cmp_flags(a: u64, b: u64) -> u32 {
    let r = a.wrapping_sub(b);
    u32::from(a < b)
        | u32::from((r as u8).count_ones().is_multiple_of(2)) << 2
        | (((a ^ b ^ r) >> 4) as u32 & 1) << 4
        | u32::from(r == 0) << 6
        | ((r >> 63) as u32) << 7
        | ((((a ^ b) & (a ^ r)) >> 63) as u32) << 11
}
const CMP_FLAGS: u32 = 0x8d5;

/// SSE4a's `extrq`/`insertq` (register forms, the only ones there are) on
/// the saved XMM registers; returns the instruction's length.
unsafe fn sse4a(code: *const u8, xmm: &mut [M128A; 16]) -> Option<usize> {
    // SAFETY: the caller's code bytes are readable up to the instruction's end.
    let b = |i: usize| unsafe { code.add(i).read() };
    let prefix = b(0);
    let (rex, at) = if b(1) & 0xf0 == 0x40 {
        (b(1), 2)
    } else {
        (0, 1)
    };
    if !matches!(prefix, 0x66 | 0xf2) || b(at) != 0x0f || !matches!(b(at + 1), 0x78 | 0x79) {
        return None;
    }
    let modrm = b(at + 2);
    if modrm >> 6 != 3 {
        return None;
    }
    let dst = usize::from((modrm >> 3) & 7 | (rex & 4) << 1);
    let src = usize::from(modrm & 7 | (rex & 1) << 3);
    let immediate = b(at + 1) == 0x78;
    let (fields, len) = if immediate {
        ((b(at + 3), b(at + 4)), at + 5)
    } else {
        // extrq reads its fields from src's low half, insertq from its high.
        let f = if prefix == 0x66 { xmm[src].Low } else { xmm[src].High as u64 };
        ((f as u8, (f >> 8) as u8), at + 3)
    };
    let (n, at_bit) = (u32::from(fields.0 & 63), u32::from(fields.1 & 63));
    let bits = if n == 0 { 64 } else { n };
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    if prefix == 0x66 {
        // extrq: register form takes its fields from src, works on dst.
        if immediate && (modrm >> 3) & 7 != 0 {
            return None;
        }
        let target = if immediate { src } else { dst };
        xmm[target].Low = (xmm[target].Low >> at_bit) & mask;
    } else {
        let value = (xmm[src].Low & mask) << at_bit;
        xmm[dst].Low = xmm[dst].Low & !(mask << at_bit) | value;
    }
    Some(len)
}

unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    if info.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    // SAFETY: the system passes a valid EXCEPTION_POINTERS structure.
    let pointers = unsafe { &*info };
    if pointers.ExceptionRecord.is_null() || pointers.ContextRecord.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }

    // an instruction of the console's CPU this one lacks: emulated, the title goes on
    // SAFETY: the system passed a non-null exception record above.
    if unsafe { (*pointers.ExceptionRecord).ExceptionCode } == EXCEPTION_ILLEGAL_INSTRUCTION {
        // SAFETY: the faulting thread's context, for the exception being dispatched.
        let r = unsafe { crate::console_insn::emulate(&mut *(*info).ContextRecord) };
        if r != 0 {
            return r;
        }
    }
    // SAFETY: the system passes valid exception pointers.
    if unsafe { emulate_amd_only(info) } {
        return -1; // EXCEPTION_CONTINUE_EXECUTION
    }
    // SAFETY: as above.
    if FATAL.contains(&unsafe { (*(*info).ExceptionRecord).ExceptionCode }) {
        // SAFETY: as above.
        unsafe { report("first-chance exception", info, false) };
        // SAFETY: as above.
        if unsafe { writes_zero(&*(*info).ExceptionRecord) } && stacks_at_kill() {
            crate::stacks::dump_stacks();
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// A write to address 0: how the title kills itself on purpose. Its
/// watchdog (`hooks::HEARTBEAT`) writes there 30 s after the frame loop
/// stops (`+0x23cf683`).
fn writes_zero(record: &windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD) -> bool {
    record.ExceptionCode == EXCEPTION_ACCESS_VIOLATION
        && record.NumberParameters >= 2
        && record.ExceptionInformation[0] == 1
        && record.ExceptionInformation[1] == 0
}

/// `LARP_STACKS_AT_KILL=1`: on the first such write, every other thread's
/// stack, to name what the frame loop was stuck in.
fn stacks_at_kill() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    *ON.get_or_init(|| std::env::var_os("LARP_STACKS_AT_KILL").is_some_and(|v| v == "1"))
        && !DONE.swap(true, std::sync::atomic::Ordering::Relaxed)
}

/// For an unhandled-exception filter: reports the exception that is about
/// to end the process, and appends it to the crash log.
///
/// # Safety
/// `info` comes from the system, for an exception being dispatched.
pub unsafe fn report_unhandled(info: *const EXCEPTION_POINTERS) {
    // SAFETY: forwarded from the caller.
    unsafe { report("unhandled exception", info, true) };
    // SAFETY: as above.
    unsafe { dump(info) };
    // The process ends when the filter returns: the lines before the crash
    // may still be on their way. (Unless their thread has ended already.)
    if !crash_out::ending() {
        larp_core::logging::flush();
    }
    crate::crash_dump::leave_the_end();
}

/// Writes a memory dump next to the crash log (`LARP_CRASH_DUMP`, see
/// [`crate::crash_dump`]) and says where, on the console and in the log.
///
/// # Safety
/// See [`report_unhandled`].
unsafe fn dump(info: *const EXCEPTION_POINTERS) {
    // The dump stops every thread: not while the sampler has this one stopped.
    crate::sampling::hold().for_good();
    // SAFETY: forwarded from the caller.
    let written = unsafe { crate::crash_dump::write(info) };
    let mut room = [0; 1024];
    let mut line = Text::new(&mut room);
    let _ = match &written {
        Ok((path, size)) => writeln!(line, "larp: memory dump written: {} ({} MB)", path.display(), size >> 20),
        Err(why) => writeln!(line, "larp: no memory dump: {why}"),
    };
    if let Some(entry) = Entry::open() {
        entry.write(line.bytes());
    }
    crash_out::print(line.bytes());
    crate::crash_dump::over();
}

/// The bytes at `at` as hex, as many as the longest x86 instruction (15),
/// but none past the end of `at`'s page: the next page may not be mapped.
/// For an instruction the CPU refused, they name it (`0f 01 fd` is
/// `rdpru`), which the address alone does not.
///
/// # Safety
/// `at`'s page is readable.
unsafe fn put_instruction_bytes(out: &mut Text, at: usize) {
    let n = (0x1000 - (at & 0xfff)).min(15);
    // SAFETY: `n` bytes from `at` stay inside its page, which the caller
    // says is readable.
    let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, n) };
    for (i, b) in bytes.iter().enumerate() {
        let _ = write!(out, "{}{b:02x}", if i == 0 { "" } else { " " });
    }
}

/// Whether `len` bytes at `address` are committed memory that reads do not
/// fault on (no guard page, some access), by the address space's bookkeeping:
/// nothing at `address` is read.
fn readable(address: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    let Some(end) = address.checked_add(len) else {
        return false;
    };
    let mut at = address;
    while at < end {
        // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: reads the address space's bookkeeping, not `at` itself.
        let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
        if n == 0
            || info.State != MEM_COMMIT
            || info.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0
            || info.Protect & 0xff == 0
        {
            return false;
        }
        let next = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        if next <= at {
            return false;
        }
        at = next;
    }
    true
}

/// Reads a `u32` only when `[at, at + 4)` is committed readable memory.
fn read_u32_if_readable(at: usize) -> Option<u32> {
    if at == 0 || !readable(at, size_of::<u32>()) {
        return None;
    }
    // SAFETY: `[at, at + 4)` is committed readable memory per `readable`.
    Some(unsafe { (at as *const u32).read_unaligned() })
}

/// Reads a `usize` only when `[at, at + size_of::<usize>())` is committed
/// readable memory.
fn read_usize_if_readable(at: usize) -> Option<usize> {
    if at == 0 || !readable(at, size_of::<usize>()) {
        return None;
    }
    // SAFETY: `[at, at + size_of::<usize>())` is committed readable memory per `readable`.
    Some(unsafe { (at as *const usize).read_unaligned() })
}

/// Reads a NUL-terminated byte string of up to `room.len()` bytes, checking
/// page-by-page with [`readable`] so short strings near page boundaries work
/// while dangling or unterminated pointers never fault inside the crash
/// handler. The bytes, and whether they are all.
fn read_cstr_if_readable(at: usize, room: &mut [u8]) -> Option<(&[u8], bool)> {
    if at == 0 || room.is_empty() {
        return None;
    }
    let (mut cur, mut len) = (at, 0);
    while len < room.len() {
        let take = (room.len() - len).min(0x1000 - (cur & 0xfff));
        if !readable(cur, take) {
            return None;
        }
        // SAFETY: `[cur, cur + take)` is committed readable memory per `readable`.
        let slice = unsafe { std::slice::from_raw_parts(cur as *const u8, take) };
        let nul = slice.iter().position(|&b| b == 0);
        let n = nul.unwrap_or(take);
        room[len..len + n].copy_from_slice(&slice[..n]);
        len += n;
        if nul.is_some() {
            return Some((&room[..len], true));
        }
        cur = cur.checked_add(take)?;
    }
    Some((&room[..len], false))
}

/// Writes such a string, `...` after one that is longer. False: unreadable,
/// nothing written.
fn put_cstr(out: &mut Text, at: usize, room: &mut [u8]) -> bool {
    let Some((bytes, all)) = read_cstr_if_readable(at, room) else { return false };
    out.put_lossy(bytes);
    if !all {
        let _ = out.write_str("...");
    }
    true
}

/// Reads the title TLS slot for `index` and its `+0x180..+0x1d0` diagnostic
/// words only when both the TLS pointer slot and the block are readable.
fn read_tls_block_words(array: usize, index: u32) -> Option<(usize, [u64; 10])> {
    let slot = (array != 0)
        .then(|| {
            usize::try_from(index)
                .ok()
                .and_then(|i| i.checked_mul(size_of::<usize>()))
                .and_then(|off| array.checked_add(off))
        })
        .flatten()?;
    let block = read_usize_if_readable(slot)?;
    if block == 0 || block.checked_add(0x1D0).is_none() || !readable(block, 0x1D0) {
        return None;
    }
    let mut words = [0u64; 10];
    for (i, word) in words.iter_mut().enumerate() {
        // SAFETY: `[block, block + 0x1D0)` is committed readable memory per `readable`.
        *word = unsafe { ((block + 0x180 + i * 8) as *const u64).read_unaligned() };
    }
    Some((block, words))
}

/// MSVC's code for a C++ `throw`, and its magic first parameter.
const CPP_EXCEPTION: i32 = 0xE06D_7363_u32 as i32;
const CPP_MAGIC: usize = 0x1993_0520;

/// Writes what a C++ throw threw: the decorated name of its type, then its value
/// where that names the cause (an integer, e.g. an HRESULT; a standard
/// exception's message). False if it cannot be read, with nothing written.
///
/// # Safety
/// `p` are the parameters of a live MSVC throw (`p[0]` the magic).
unsafe fn put_thrown(out: &mut Text, p: &[usize]) -> bool {
    // SAFETY: forwarded from the caller.
    unsafe { try_put_thrown(out, p) }.is_some()
}

/// # Safety
/// See [`put_thrown`].
unsafe fn try_put_thrown(out: &mut Text, p: &[usize]) -> Option<()> {
    if p.len() < 4 || p[0] != CPP_MAGIC || p[2] == 0 || p[3] == 0 {
        return None;
    }

    // A corrupted count must not make the crash handler walk an unbounded
    // array while the process is already failing.
    const MAX_CATCHABLE_TYPES: usize = 64;
    let rva = |at: usize| -> Option<usize> {
        let value = read_u32_if_readable(at)? as usize;
        (value != 0).then_some(value)
    };

    let types = p[3].checked_add(rva(p[2].checked_add(12)?)?)?;
    let count = read_u32_if_readable(types)? as usize;
    if count == 0 || count > MAX_CATCHABLE_TYPES {
        return None;
    }

    // Where the name of a type the exception can be caught as is.
    let name = |i: usize| -> Option<usize> {
        let entry = types.checked_add(4usize.checked_add(i.checked_mul(4)?)?)?;
        let catchable = p[3].checked_add(rva(entry)?)?;
        let descriptor = p[3].checked_add(rva(catchable.checked_add(4)?)?)?;
        descriptor.checked_add(16)
    };
    let is = |i: usize, wanted: &[u8]| {
        let mut room = [0; 32];
        name(i).and_then(|at| read_cstr_if_readable(at, &mut room)).is_some_and(|(n, all)| all && n == wanted)
    };

    // Do not read the first entry until the array's count has been checked.
    let mut room = [0; 512];
    if !put_cstr(out, name(0)?, &mut room[..256]) {
        return None;
    }
    // int, unsigned, long (HRESULT), unsigned long
    if p[1] != 0 && [b".H", b".I", b".J", b".K"].iter().any(|n| is(0, *n)) {
        if let Some(value) = read_u32_if_readable(p[1]) {
            let _ = write!(out, " = {value:#010x}");
        }
    // std::exception keeps its message after the table pointer.
    } else if p[1] != 0
        && (0..count).any(|i| is(i, b".?AVexception@std@@"))
        && let Some(at) = p[1].checked_add(size_of::<usize>())
        && let Some(message) = read_usize_if_readable(at)
        && let Some((text, all)) = read_cstr_if_readable(message, &mut room)
    {
        let _ = out.write_str(": ");
        out.put_lossy(text);
        if !all {
            let _ = out.write_str("...");
        }
    }
    Some(())
}

fn put_access_violation_detail(
    out: &mut Text,
    record: &windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD,
) {
    if record.NumberParameters < 2 {
        let _ = write!(
            out,
            " (access violation details unavailable: {} exception parameter(s))",
            record.NumberParameters
        );
        return;
    }

    let p = record.ExceptionInformation;
    let kind = match p[0] {
        0 => "read",
        1 => "write",
        _ => "execute",
    };
    let _ = write!(out, " ({kind} {:#x}: ", p[1]);
    put_memory_at(out, p[1]);
    let _ = out.write_str(")");
}

/// Writes the report of an exception: into the crash log (`to_file`) as it
/// comes, a fault or a hang further on must not lose it, then to the console.
///
/// # Safety
/// See [`report_unhandled`].
unsafe fn report(what: &str, info: *const EXCEPTION_POINTERS, to_file: bool) {
    match crash_out::turn() {
        // SAFETY (all): forwarded from the caller.
        Turn::Ours(mut ours) => unsafe { report_in(ours.room(), what, info, to_file, true) },
        Turn::Late => unsafe { report_in_own_room(what, info, to_file, true) },
        // The unwinding may be what faults.
        Turn::Inside => unsafe { report_in_own_room(what, info, to_file, false) },
        Turn::Enough => {}
    }
}

/// [`report_in`] on the stack. A function of its own: the usual report
/// leaves that room to a stack that is nearly full.
///
/// # Safety
/// See [`report_unhandled`].
#[inline(never)]
unsafe fn report_in_own_room(what: &str, info: *const EXCEPTION_POINTERS, to_file: bool, frames: bool) {
    // SAFETY: forwarded from the caller.
    unsafe { report_in(&mut [0; 4096], what, info, to_file, frames) };
}

/// # Safety
/// See [`report_unhandled`].
unsafe fn report_in(room: &mut [u8], what: &str, info: *const EXCEPTION_POINTERS, to_file: bool, frames: bool) {
    let entry = if to_file { Entry::open() } else { None };
    let mut text = Text::new(room);
    // How much of the text is in the file, and on the console.
    let (mut filed, mut printed) = (0, 0);
    let mut file = |text: &Text| {
        if let Some(entry) = &entry {
            entry.write(&text.bytes()[filed..]);
            filed = text.bytes().len();
        }
    };
    // SAFETY: forwarded from the caller.
    if let Some((record, context)) = unsafe { put_head(&mut text, what, info) } {
        file(&text);
        if !to_file {
            crash_out::print(text.bytes());
            printed = text.bytes().len();
        }
        if frames {
            put_rest(&mut text, record, context);
        }
    }
    if to_file {
        with_title_output(|said| text.put_lossy(said));
    }
    file(&text);
    // The file is closed before anything is printed.
    drop(entry);
    crash_out::print(&text.bytes()[printed..]);
}

/// Writes what is known without following any pointer of the crash: the
/// exception, its place and the registers. Returns its record and context,
/// or none if there are none.
///
/// # Safety
/// See [`report_unhandled`].
unsafe fn put_head<'a>(
    text: &mut Text,
    what: &str,
    info: *const EXCEPTION_POINTERS,
) -> Option<(&'a windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD, &'a CONTEXT)> {
    if info.is_null() {
        let _ = writeln!(text, "larp: {what}: null exception pointers");
        return None;
    }
    // SAFETY: the system passes a valid EXCEPTION_POINTERS structure.
    let pointers = unsafe { &*info };
    if pointers.ExceptionRecord.is_null() || pointers.ContextRecord.is_null() {
        let _ = writeln!(text, "larp: {what}: exception record or context is null");
        return None;
    }
    // SAFETY: both pointers were checked above and come from the system.
    let (record, context) = unsafe { (&*pointers.ExceptionRecord, &*pointers.ContextRecord) };
    let code = record.ExceptionCode;
    let at = record.ExceptionAddress as usize;
    let p = record.ExceptionInformation;
    let _ = write!(text, "larp: {what} {:#010x} at ", code as u32);
    put_place(text, at);
    if code == EXCEPTION_ACCESS_VIOLATION {
        put_access_violation_detail(text, record);
    } else if code == CPP_EXCEPTION && record.NumberParameters >= 4 && p[0] == CPP_MAGIC {
        let _ = text.write_str(" (C++ ");
        // SAFETY: the exception record has the four parameters required for an MSVC throw.
        let _ = if unsafe { put_thrown(text, &p) } {
            text.write_str(" thrown)")
        } else {
            text.write_str("exception metadata unavailable)")
        };
    } else if (code == EXCEPTION_ILLEGAL_INSTRUCTION || code == EXCEPTION_PRIV_INSTRUCTION) && readable(at, 1) {
        let _ = text.write_str(" (code ");
        // SAFETY: `at`'s page is readable, checked above.
        unsafe { put_instruction_bytes(text, at) };
        let _ = text.write_str(")");
    }
    let _ = writeln!(
        text,
        "\n  rax {:#x} rbx {:#x} rcx {:#x} rdx {:#x} rsi {:#x} rdi {:#x} rsp {:#x} rbp {:#x}",
        context.Rax,
        context.Rbx,
        context.Rcx,
        context.Rdx,
        context.Rsi,
        context.Rdi,
        context.Rsp,
        context.Rbp
    );
    let _ = writeln!(
        text,
        "  r8 {:#x} r9 {:#x} r10 {:#x} r11 {:#x} r12 {:#x} r13 {:#x} r14 {:#x} r15 {:#x}",
        context.R8,
        context.R9,
        context.R10,
        context.R11,
        context.R12,
        context.R13,
        context.R14,
        context.R15
    );
    Some((record, context))
}

/// Writes the frames, and for an assertion the thread's static block.
fn put_rest(
    text: &mut Text,
    record: &windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD,
    context: &CONTEXT,
) {
    for (i, &pc) in unwind(*context).iter().enumerate() {
        let _ = write!(text, "  #{i:<2} ");
        put_place(text, pc as usize);
        let _ = text.write_str("\n");
    }
    // A breakpoint is a title assertion. One of them fires on a pointer
    // read from the thread's static block (the texture-request job's lists
    // at +0x188 to +0x1C8): the words
    // there say how wide the write that spoiled it was.
    if record.ExceptionCode as u32 == 0x8000_0003
        && let Some(index) = crate::tls::title_tls_index()
    {
        let array: usize;
        // SAFETY: the thread's TLS array pointer, a plain load.
        unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
        if let Some((block, words)) = read_tls_block_words(array, index) {
            let _ = write!(text, "  the title's thread-local block at {block:#x}, +0x180 to +0x1c8:");
            for w in words {
                let _ = write!(text, " {w:#x}");
            }
            let _ = text.write_str("\n");
            #[cfg(feature = "diagnostics")]
            let _ = writeln!(text, "{}", crate::tls_watch::at_assertion(block));
        }
    }
}

/// Return addresses of a thread, [`MAX_FRAMES`] at most. No heap.
pub(crate) struct Frames {
    at: [u64; MAX_FRAMES],
    len: usize,
}

impl Frames {
    /// Beyond the last place nothing is kept.
    fn push(&mut self, pc: u64) {
        if let Some(at) = self.at.get_mut(self.len) {
            *at = pc;
            self.len += 1;
        }
    }
}

impl std::ops::Deref for Frames {
    type Target = [u64];
    fn deref(&self) -> &[u64] {
        &self.at[..self.len]
    }
}

/// Return addresses of the faulting thread's frames, from the faulting
/// instruction up, by the unwind data of each image (the Windows loader
/// registered it for title images too). Code without unwind data (our
/// thunks, leaf functions) is taken to have its return address at `rsp`.
pub(crate) fn unwind(context: CONTEXT) -> Frames {
    let (mut low, mut high) = (0, 0);
    // SAFETY: writes the current thread's stack bounds.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    let mut frames = Frames { at: [0; MAX_FRAMES], len: 0 };
    unwind_into(context, low, high, &mut frames);
    frames
}

/// A `CONTEXT` at the 16-byte alignment the unwind and capture functions need.
#[repr(C, align(16))]
pub(crate) struct Aligned16(pub(crate) CONTEXT);

/// [`unwind`] for any thread of the process, its stack being `low..high`;
/// pushes no more than `MAX_FRAMES`, and does not allocate (another thread
/// may be suspended holding the heap).
fn unwind_into(context: CONTEXT, low: usize, high: usize, frames: &mut Frames) {
    // `RtlVirtualUnwind` writes the context with 16-byte aligned stores, and
    // windows-sys declares `CONTEXT` without that alignment: a by-value copy on
    // the stack can land 8 bytes off and fault (seen in a debug build).
    let mut aligned = Aligned16(context);
    let context = &mut aligned.0;
    frames.push(context.Rip);
    while frames.len() < MAX_FRAMES {
        // Stop where reading the stack would fault inside this handler.
        let rsp = context.Rsp as usize;
        if rsp < low || rsp + 8 > high {
            break;
        }
        let mut image = 0;
        // SAFETY: looks up the function table entry covering `Rip`, if any.
        let entry = unsafe { RtlLookupFunctionEntry(context.Rip, &mut image, null_mut()) };
        if entry.is_null() {
            // SAFETY: `rsp` is inside this thread's stack.
            context.Rip = unsafe { (rsp as *const u64).read() };
            context.Rsp += 8;
        } else {
            // A function that keeps a frame register is unwound through it:
            // RtlVirtualUnwind reads the stack at that register. Walking a
            // thread that was stopped anywhere (`stacks::dump_stacks`), the
            // register can hold anything, and the read faulted inside ntdll.
            // Stop where it does not point into this thread's stack.
            // SAFETY: `entry` is the table entry the lookup gave for `image`;
            // its unwind information lies in that image, the frame register
            // in the low four bits of its fourth byte.
            let frame_register = unsafe {
                let info = image as usize + (*entry).Anonymous.UnwindInfoAddress as usize;
                (info as *const u8).add(3).read() & 0x0F
            };
            if frame_register != 0 {
                let value = register(context, frame_register) as usize;
                if value < low || value >= high {
                    break;
                }
            }
            let (mut data, mut frame) = (null_mut(), 0);
            // SAFETY: `entry` belongs to `image`; the context is our copy.
            unsafe {
                RtlVirtualUnwind(
                    UNW_FLAG_NHANDLER,
                    image,
                    context.Rip,
                    entry,
                    context,
                    &mut data,
                    &mut frame,
                    null_mut(),
                )
            };
        }
        if context.Rip == 0 {
            break;
        }
        frames.push(context.Rip);
    }
}

/// The general register an unwind code numbers `n` (0 rax .. 15 r15).
fn register(context: &CONTEXT, n: u8) -> u64 {
    match n {
        1 => context.Rcx,
        2 => context.Rdx,
        3 => context.Rbx,
        4 => context.Rsp,
        5 => context.Rbp,
        6 => context.Rsi,
        7 => context.Rdi,
        8 => context.R8,
        9 => context.R9,
        10 => context.R10,
        11 => context.R11,
        12 => context.R12,
        13 => context.R13,
        14 => context.R14,
        15 => context.R15,
        _ => context.Rax,
    }
}

/// [`unwind_into`] over a copy of a thread's stack: `copy` holds the bytes
/// from `context.Rsp` up (`len` of them, then zeros), taken while the
/// thread was suspended. Every address the unwind data makes it read is
/// then in the copy, never in a live stack the thread may have grown or
/// left (walking live threads read reserved stack pages and faulted).
/// Registers that point into the copied range are moved into the copy; a
/// frame register that points elsewhere ends the walk.
pub(crate) fn unwind_copy(context: CONTEXT, copy: &[u8], len: usize, frames: &mut Vec<u64>) {
    let mut aligned = Aligned16(context);
    let context = &mut aligned.0;
    frames.push(context.Rip);
    let (real_lo, buf_lo) = (context.Rsp as usize, copy.as_ptr() as usize);
    let (real_hi, buf_hi) = (real_lo + len, buf_lo + len);
    let moved = |x: u64| -> u64 {
        let x = x as usize;
        (if x >= real_lo && x < real_hi { x - real_lo + buf_lo } else { x }) as u64
    };
    let move_all = |c: &mut CONTEXT| {
        for r in [
            &mut c.Rbx, &mut c.Rbp, &mut c.Rsi, &mut c.Rdi, &mut c.R12, &mut c.R13, &mut c.R14,
            &mut c.R15,
        ] {
            *r = moved(*r);
        }
    };
    context.Rsp = buf_lo as u64;
    move_all(context);
    while frames.len() < MAX_FRAMES {
        let rsp = context.Rsp as usize;
        if rsp < buf_lo || rsp + 8 > buf_hi {
            break;
        }
        let mut image = 0;
        // SAFETY: looks up the function table entry covering `Rip`, if any.
        let entry = unsafe { RtlLookupFunctionEntry(context.Rip, &mut image, null_mut()) };
        if entry.is_null() {
            // SAFETY: `rsp` is inside the copy.
            context.Rip = unsafe { (rsp as *const u64).read_unaligned() };
            context.Rsp += 8;
        } else {
            // SAFETY: as in `unwind_into`.
            let frame_register = unsafe {
                let info = image as usize + (*entry).Anonymous.UnwindInfoAddress as usize;
                (info as *const u8).add(3).read() & 0x0F
            };
            if frame_register != 0 {
                let register = match frame_register {
                    1 => &mut context.Rcx,
                    2 => &mut context.Rdx,
                    3 => &mut context.Rbx,
                    5 => &mut context.Rbp,
                    6 => &mut context.Rsi,
                    7 => &mut context.Rdi,
                    8 => &mut context.R8,
                    9 => &mut context.R9,
                    10 => &mut context.R10,
                    11 => &mut context.R11,
                    12 => &mut context.R12,
                    13 => &mut context.R13,
                    14 => &mut context.R14,
                    15 => &mut context.R15,
                    _ => break,
                };
                *register = moved(*register);
                let at = *register as usize;
                if at < buf_lo || at >= buf_hi {
                    break;
                }
            }
            let (mut data, mut frame) = (null_mut(), 0);
            // SAFETY: `entry` belongs to `image`; the context is our copy and
            // its stack registers point into `copy`, whose zeros after `len`
            // take reads past the frames copied.
            unsafe {
                RtlVirtualUnwind(
                    UNW_FLAG_NHANDLER,
                    image,
                    context.Rip,
                    entry,
                    context,
                    &mut data,
                    &mut frame,
                    null_mut(),
                )
            };
            move_all(context);
        }
        if context.Rip == 0 {
            break;
        }
        frames.push(context.Rip);
    }
}

/// `module+rva`, or the bare address.
pub fn locate(address: usize) -> String {
    let mut place = String::new();
    put_place(&mut place, address);
    place
}

/// Writes what is at `address`, for an access violation there: nothing, memory
/// reserved but never committed, a guard page, or the protection the access
/// broke (with the module, for an image's pages). Each points at a different
/// cause: a wild pointer, an allocation whose commit failed, a stack
/// overrun, a write to code or constants.
fn put_memory_at(out: &mut Text, address: usize) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_FREE, MEM_IMAGE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE,
        PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: reads the address space's bookkeeping, not `address` itself.
    let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
    if n == 0 {
        // Above the process's address space: Windows reports a
        // non-canonical address as all ones.
        let _ = out.write_str("outside the address space");
        return;
    }
    let kind = match info.State {
        MEM_FREE => "nothing mapped there",
        MEM_RESERVE => "reserved, never committed",
        _ if info.Protect & PAGE_GUARD != 0 => "a guard page",
        _ => match info.Protect & 0xff {
            PAGE_NOACCESS => "no access",
            PAGE_READONLY => "read-only",
            PAGE_READWRITE => "read-write",
            PAGE_WRITECOPY => "copy-on-write",
            PAGE_EXECUTE => "execute-only",
            PAGE_EXECUTE_READ => "read-execute",
            PAGE_EXECUTE_READWRITE => "read-write-execute",
            PAGE_EXECUTE_WRITECOPY => "copy-on-write, executable",
            other => {
                let _ = write!(out, "protection {other:#x}");
                ""
            }
        },
    };
    let _ = out.write_str(kind);
    if info.State == MEM_COMMIT && info.Protect & PAGE_GUARD == 0 && info.Type == MEM_IMAGE {
        // The module's name comes with its own ", in " only if there is one.
        let mut room = [0; 300];
        let mut module = Text::new(&mut room);
        if put_module(&mut module, address) {
            let _ = out.write_str(", in ");
            out.put_lossy(module.bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn written(put: impl FnOnce(&mut Text) -> bool) -> Option<String> {
        let mut room = [0; 2048];
        let mut text = Text::new(&mut room);
        put(&mut text).then(|| String::from_utf8(text.bytes().to_vec()).unwrap())
    }

    pub(super) unsafe fn thrown(p: &[usize]) -> Option<String> {
        // SAFETY: forwarded from the caller.
        written(|out| unsafe { put_thrown(out, p) })
    }

    #[repr(C, align(8))]
    struct ThrowStorage([u8; 128]);

    fn put_u32(storage: &mut ThrowStorage, offset: usize, value: u32) {
        // SAFETY: callers use offsets within the 128-byte test buffer.
        unsafe {
            storage
                .0
                .as_mut_ptr()
                .add(offset)
                .cast::<u32>()
                .write_unaligned(value);
        }
    }

    #[test]
    fn access_violation_without_two_parameters_has_no_memory_detail() {
        let mut record: windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD =
            // SAFETY: EXCEPTION_RECORD is a C record; zero is a valid empty value.
            unsafe { std::mem::zeroed() };
        for count in [0, 1] {
            record.NumberParameters = count;
            assert_eq!(
                written(|out| {
                    put_access_violation_detail(out, &record);
                    true
                }),
                Some(format!(" (access violation details unavailable: {count} exception parameter(s))"))
            );
        }
    }

    #[test]
    fn thrown_rejects_null_throw_metadata() {
        let parameters = [CPP_MAGIC, 0, 0, 0];
        assert_eq!(unsafe { thrown(&parameters) }, None);
    }

    #[test]
    fn thrown_rejects_empty_catchable_type_array() {
        let mut storage = ThrowStorage([0; 128]);
        let base = storage.0.as_mut_ptr() as usize;
        put_u32(&mut storage, 12, 32); // ThrowInfo::pCatchableTypeArray RVA.
        put_u32(&mut storage, 32, 0); // Empty catchable type array.
        let parameters = [CPP_MAGIC, 0, base, base];

        assert_eq!(unsafe { thrown(&parameters) }, None);
    }

    #[test]
    fn thrown_handles_null_std_exception_object() {
        let mut storage = ThrowStorage([0; 128]);
        let base = storage.0.as_mut_ptr() as usize;
        put_u32(&mut storage, 12, 32); // ThrowInfo::pCatchableTypeArray RVA.
        put_u32(&mut storage, 32, 1); // One catchable type.
        put_u32(&mut storage, 36, 48); // CatchableType RVA.
        put_u32(&mut storage, 52, 64); // TypeDescriptor RVA.
        let name = b".?AVexception@std@@\0";
        // SAFETY: the name and its NUL terminator fit in the test buffer.
        unsafe {
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                storage.0.as_mut_ptr().add(80),
                name.len(),
            );
        }
        let parameters = [CPP_MAGIC, 0, base, base];

        assert_eq!(
            unsafe { thrown(&parameters) },
            Some(".?AVexception@std@@".into())
        );
    }
}


#[cfg(test)]
mod handler_tests {
    use super::*;

    #[test]
    fn handler_ignores_null_exception_pointers() {
        assert_eq!(
            unsafe { handler(std::ptr::null_mut()) },
            EXCEPTION_CONTINUE_SEARCH
        );
    }
}


#[cfg(test)]
mod handler_record_tests {
    use super::*;

    #[test]
    fn handler_ignores_missing_record_or_context() {
        let mut record: windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD =
            // SAFETY: EXCEPTION_RECORD is a C record; zero is a valid empty value.
            unsafe { std::mem::zeroed() };
        let mut context: CONTEXT =
            // SAFETY: CONTEXT is a C record; zero is a valid empty value.
            unsafe { std::mem::zeroed() };

        let mut pointers = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: std::ptr::null_mut(),
        };
        assert_eq!(
            unsafe { handler(&mut pointers) },
            EXCEPTION_CONTINUE_SEARCH
        );

        pointers.ExceptionRecord = std::ptr::null_mut();
        pointers.ContextRecord = &mut context;
        assert_eq!(
            unsafe { handler(&mut pointers) },
            EXCEPTION_CONTINUE_SEARCH
        );
    }
}

#[cfg(test)]
mod clwb_loop_tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD;

    #[repr(align(32))]
    struct AlignedCode([u8; 32]);

    #[repr(align(16))]
    struct AlignedContext(CONTEXT);

    #[test]
    fn clwb_loop_does_not_overflow_near_u64_max() {
        // clwb [rax]; add rax, 0x40; cmp rax, rdx; jbe -13
        let mut code = AlignedCode([0u8; 32]);
        let loop_bytes = [
            0x66, 0x0f, 0xae, 0x30, 0x48, 0x83, 0xc0, 0x40, 0x48, 0x39, 0xd0, 0x76, 0xf3,
        ];
        code.0[..loop_bytes.len()].copy_from_slice(&loop_bytes);

        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;

        let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
        ctx.0.Rip = code.0.as_ptr() as u64;
        ctx.0.Rax = 0;
        ctx.0.Rdx = u64::MAX - 63;

        let mut ptrs = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut ctx.0,
        };

        assert!(unsafe { emulate_amd_only(&mut ptrs) });
        assert_eq!(ctx.0.Rip, code.0.as_ptr() as u64 + loop_bytes.len() as u64);
        assert_eq!(ctx.0.Rax, 0);
    }
}

#[cfg(test)]
mod readable_metadata_tests {
    use super::*;
    use super::tests::{thrown, written};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    /// Two-page virtual region whose first page is committed R/W and whose
    /// second page stays uncommitted (`MEM_RESERVE`), letting tests place
    /// pointers near or across an unreadable boundary safely.
    struct HalfCommittedPages {
        base: *mut u8,
    }

    impl HalfCommittedPages {
        fn new() -> Self {
            // SAFETY: reserves 2 pages and commits only the first.
            unsafe {
                let base = VirtualAlloc(std::ptr::null(), 0x2000, MEM_RESERVE, PAGE_READWRITE).cast::<u8>();
                assert!(!base.is_null(), "VirtualAlloc reserve failed");
                let page0 = VirtualAlloc(base.cast(), 0x1000, MEM_COMMIT, PAGE_READWRITE);
                assert!(!page0.is_null(), "VirtualAlloc commit failed");
                Self { base }
            }
        }

        fn page0(&self) -> usize {
            self.base as usize
        }

        fn page1(&self) -> usize {
            self.base as usize + 0x1000
        }

        fn put_u32(&self, offset: usize, value: u32) {
            assert!(offset + 4 <= 0x1000);
            // SAFETY: inside committed page 0.
            unsafe { self.base.add(offset).cast::<u32>().write_unaligned(value) };
        }

        fn put_u64(&self, offset: usize, value: u64) {
            assert!(offset + 8 <= 0x1000);
            // SAFETY: inside committed page 0.
            unsafe { self.base.add(offset).cast::<u64>().write_unaligned(value) };
        }

        fn put_bytes(&self, offset: usize, bytes: &[u8]) {
            assert!(offset + bytes.len() <= 0x1000);
            // SAFETY: inside committed page 0.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(offset), bytes.len()) };
        }
    }

    impl Drop for HalfCommittedPages {
        fn drop(&mut self) {
            // SAFETY: releases the reserved+committed region owned by `self`.
            unsafe { VirtualFree(self.base.cast(), 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn thrown_guards_unreadable_throw_info_object_and_message() {
        let pages = HalfCommittedPages::new();
        let base = pages.page0();
        let unmapped = pages.page1();

        // Unreadable ThrowInfo pointer must return None instead of faulting.
        assert_eq!(unsafe { thrown(&[CPP_MAGIC, 0, unmapped, base]) }, None);

        // Build valid ThrowInfo + CatchableType + TypeDescriptor (".?AVexception@std@@").
        pages.put_u32(12, 32); // ThrowInfo::pCatchableTypeArray
        pages.put_u32(32, 1);  // CatchableTypeArray::nCatchableTypes
        pages.put_u32(36, 48); // array[0] -> CatchableType
        pages.put_u32(52, 64); // CatchableType::pType
        pages.put_bytes(80, b".?AVexception@std@@\0");

        // Dangling exception object pointer (`p[1]` in uncommitted page 1).
        assert_eq!(
            unsafe { thrown(&[CPP_MAGIC, unmapped, base, base]) },
            Some(".?AVexception@std@@".into())
        );

        // Valid exception object at +0x100 whose `_What` pointer points to uncommitted page 1.
        let exc_obj = base + 0x100;
        pages.put_u64(0x100 + size_of::<usize>(), unmapped as u64);
        assert_eq!(
            unsafe { thrown(&[CPP_MAGIC, exc_obj, base, base]) },
            Some(".?AVexception@std@@".into())
        );

        // Short NUL-terminated message sitting at the very tail of page 0 succeeds cleanly.
        let tail_offset = 0x1000 - 5;
        pages.put_bytes(tail_offset, b"boom\0");
        pages.put_u64(0x100 + size_of::<usize>(), (base + tail_offset) as u64);
        assert_eq!(
            unsafe { thrown(&[CPP_MAGIC, exc_obj, base, base]) },
            Some(".?AVexception@std@@: boom".into())
        );

        // Unterminated message running into uncommitted page 1 returns type without faulting.
        pages.put_bytes(tail_offset, b"boomm");
        assert_eq!(
            unsafe { thrown(&[CPP_MAGIC, exc_obj, base, base]) },
            Some(".?AVexception@std@@".into())
        );

        // Primitive integer throw with unreadable `p[1]` degrades to bare type name.
        pages.put_bytes(80, b".H\0");
        assert_eq!(
            unsafe { thrown(&[CPP_MAGIC, unmapped, base, base]) },
            Some(".H".into())
        );
    }

    #[test]
    fn read_cstr_if_readable_handles_boundaries_and_truncates_at_max_len() {
        let pages = HalfCommittedPages::new();
        let read = |at, most| written(|out| put_cstr(out, at, &mut [0; 64][..most]));
        assert_eq!(read(0, 64), None);
        assert_eq!(read(pages.page1(), 64), None);

        pages.put_bytes(0x200, b"abcdefghij");
        assert_eq!(read(pages.page0() + 0x200, 4), Some("abcd...".into()));
    }

    #[test]
    fn read_tls_block_words_guards_unmapped_slots_and_short_blocks() {
        let pages = HalfCommittedPages::new();
        let base = pages.page0();
        let unmapped = pages.page1();

        assert_eq!(read_tls_block_words(0, 0), None);
        assert_eq!(read_tls_block_words(unmapped, 0), None);

        // Slot points into an index whose slot address lies on uncommitted page 1.
        assert_eq!(read_tls_block_words(base, (0x1000 / size_of::<usize>()) as u32), None);

        // Valid slot containing a block whose `+0x180..+0x1D0` crosses into uncommitted page 1.
        let short_block = base + 0x1000 - 0x190;
        pages.put_u64(0, short_block as u64);
        assert_eq!(read_tls_block_words(base, 0), None);

        // Valid 0x1D0-byte block entirely in page 0.
        let valid_block = base + 0x100;
        pages.put_u64(0, valid_block as u64);
        for i in 0..10u64 {
            pages.put_u64(0x100 + 0x180 + i as usize * 8, 0x1111_0000 + i);
        }
        let expected = std::array::from_fn(|i| 0x1111_0000 + i as u64);
        assert_eq!(read_tls_block_words(base, 0), Some((valid_block, expected)));
    }
}

/// Real processes (this test program again) that crash on purpose.
#[cfg(test)]
mod child_tests {
    use super::*;
    use std::io::{Read, Write as _};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        RaiseException, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
    };

    const CHILD: &str = "LARP_TEST_CRASH_CHILD";
    const READY: &str = "ready to crash";
    const LOG_FILE: &str = "LARP_TEST_CRASH_LOG";

    #[inline(never)]
    fn read_at(address: usize) -> u8 {
        // SAFETY: none; the fault is what is wanted.
        unsafe { (address as *const u8).read_volatile() }
    }

    #[inline(never)]
    #[expect(unconditional_recursion, reason = "uses the stack up")]
    fn endless(n: u64) -> u64 {
        let room = std::hint::black_box([n; 64]);
        endless(n + 1).wrapping_add(room[7])
    }

    const FAILURES: usize = 10;
    /// Threads that crash at the same time.
    const TOGETHER: usize = 4;

    fn long_failure() -> String {
        format!("larp: host GPU failure: {} breadcrumbs end", "b".repeat(200_000))
    }

    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
        fn exit(code: i32) -> !;
    }

    unsafe extern "system" fn takes_it(_: *mut EXCEPTION_POINTERS) -> i32 {
        -1 // EXCEPTION_CONTINUE_EXECUTION
    }

    /// As the title's filter behind ours: takes its time, then ends the process.
    unsafe extern "system" fn title_filter(info: *const EXCEPTION_POINTERS) -> i32 {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: the system's pointers.
        unsafe { report_unhandled(info) };
        append_to_log(b"the title's filter\n");
        std::thread::sleep(Duration::from_millis(700));
        // SAFETY: ends this process.
        unsafe { TerminateProcess(GetCurrentProcess(), 9) };
        0
    }

    extern "C" fn end_code() {
        std::hint::black_box(read_at(0x13));
    }

    /// How long an exception that is handled takes there, as the exit code.
    extern "C" fn end_code_handled() {
        let start = Instant::now();
        // SAFETY: a handler that goes on, and an exception for it.
        unsafe {
            AddVectoredExceptionHandler(0, Some(takes_it));
            RaiseException(EXCEPTION_ACCESS_VIOLATION as u32, 0, 2, [0, 0x13].as_ptr());
        }
        larp_core::logging::flush();
        let code = if start.elapsed() < Duration::from_millis(900) { 5 } else { 6 };
        // SAFETY: ends this process.
        unsafe {
            windows_sys::Win32::System::Threading::TerminateProcess(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                code,
            )
        };
    }

    /// Not a test by itself: what the others start.
    #[test]
    fn child() {
        let Ok(what) = std::env::var(CHILD) else { return };
        // SAFETY: no window and no report by Windows for a crash meant.
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
        report_crashes();
        log_crashes_to(PathBuf::from(std::env::var_os(LOG_FILE).unwrap()));
        note_title_output("the last words");
        // The test program's own lines are out; then until the parent has done
        // with our pipes what it wants to.
        println!("{READY}");
        let _ = std::io::stdin().read(&mut [0]);
        if what == "unread" {
            // Fills the pipe and stops in it, with the output's lock held.
            std::thread::spawn(|| loop {
                let _ = std::io::stderr().write_all(&[b'.'; 4096]);
            });
            std::thread::sleep(Duration::from_millis(500));
        }
        let crash = std::thread::Builder::new().name("title 7".into());
        let crash = match what.as_str() {
            "handled" => {
                // SAFETY: a handler that goes on, and an exception for it.
                unsafe {
                    AddVectoredExceptionHandler(0, Some(takes_it));
                    RaiseException(EXCEPTION_ACCESS_VIOLATION as u32, 0, 2, [0, 0x13].as_ptr());
                }
                std::process::exit(5);
            }
            "failure" => {
                log_crash("larp: host GPU failure: on purpose");
                std::process::exit(5);
            }
            "mixed" => {
                larp_core::logging::init();
                for i in 1..SAID_LINES {
                    note_title_output(&format!("{i} {}", "w".repeat(200)));
                }
                let stop = std::sync::atomic::AtomicBool::new(false);
                let noise = std::sync::atomic::AtomicUsize::new(0);
                std::thread::scope(|s| {
                    for _ in 0..3 {
                        s.spawn(|| while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                            tracing::info!("noise {} end", "n".repeat(100));
                            noise.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        });
                    }
                    // (On a full machine all failures may be said before one of
                    // these threads has begun.)
                    while noise.load(std::sync::atomic::Ordering::Relaxed) < 200 {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    for _ in 0..FAILURES {
                        log_crash(&long_failure());
                    }
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                });
                larp_core::logging::flush();
                std::process::exit(5);
            }
            "ending" | "ending held" | "ending handled" => {
                larp_core::logging::init();
                if what == "ending held" {
                    // Ended with the report's turn and the output's lock.
                    std::thread::spawn(|| {
                        let _held = (crash_out::turn(), std::io::stderr().lock());
                        loop {
                            std::thread::park();
                        }
                    });
                    std::thread::sleep(Duration::from_millis(200));
                }
                // The last registered goes first: the end of the other
                // threads, then the title's end code, which faults.
                // SAFETY: a function for the C runtime's exit.
                unsafe { atexit(if what == "ending handled" { end_code_handled } else { end_code }) };
                crate::threads::attached(0);
                // SAFETY: the exit titles call; `std::process::exit` is Windows' own.
                unsafe { exit(7) };
            }
            "panic" => {
                let _ = std::thread::Builder::new().name("title 7".into()).spawn(|| panic!("on purpose")).unwrap().join();
                std::process::exit(5);
            }
            "overflow" => crash.spawn(|| {
                std::hint::black_box(endless(0));
            }),
            "together" | "together title" => {
                if what == "together title" {
                    // SAFETY: a filter of the right kind.
                    unsafe { SetUnhandledExceptionFilter(Some(title_filter)) };
                }
                let at_once = std::sync::Arc::new(std::sync::Barrier::new(TOGETHER));
                for _ in 1..TOGETHER {
                    let at_once = at_once.clone();
                    std::thread::spawn(move || {
                        at_once.wait();
                        std::hint::black_box(read_at(0x13));
                    });
                }
                crash.spawn(move || {
                    at_once.wait();
                    std::hint::black_box(read_at(0x13));
                })
            }
            _ => crash.spawn(|| {
                std::hint::black_box(read_at(0x13));
            }),
        };
        let _ = crash.unwrap().join();
        std::process::exit(6);
    }

    struct Run {
        child: Child,
        folder: PathBuf,
        started: Instant,
    }

    impl Run {
        fn start(what: &str) -> Run {
            let folder = std::env::temp_dir().join(format!("larp-crash-test-{what}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "crash::child_tests::child", "--nocapture", "--test-threads=1"])
                .env(CHILD, what)
                .env(LOG_FILE, folder.join("crashes.log"))
                // Dumps are asked for where there is no thread left for them.
                .env("LARP_CRASH_DUMP", if what.starts_with("ending") || what.starts_with("together") { "small" } else { "0" })
                .env("NO_COLOR", "1")
                .env_remove("LARP_STACKS_AT_KILL")
                .env_remove("LARP_LOG")
                .env_remove("RUST_LOG")
                .env_remove("LARP_SYNC_LOG")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let (mut said, mut byte) = (Vec::new(), [0]);
            while !said.ends_with(READY.as_bytes()) {
                assert_eq!(child.stdout.as_mut().unwrap().read(&mut byte).unwrap(), 1, "the child did not start");
                said.push(byte[0]);
            }
            Run { child, folder, started: Instant::now() }
        }

        /// Lets it crash; its exit code and its entries in the crash log.
        fn end(mut self) -> (u32, String) {
            self.child.stdin.take().unwrap().write_all(b"\n").unwrap();
            let status = loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    break status;
                }
                if self.started.elapsed() > Duration::from_secs(60) {
                    let _ = self.child.kill();
                    panic!("the child did not end; crashes.log: {}", self.log());
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            let log = self.log();
            let head = format!(", process {}", self.child.id());
            assert!(log.lines().next().is_some_and(|l| l.starts_with("unix time ") && l.ends_with(&head)), "{log}");
            let _ = std::fs::remove_dir_all(&self.folder);
            (status.code().unwrap() as u32, log)
        }

        fn log(&self) -> String {
            let file: &Path = &self.folder.join("crashes.log");
            std::fs::read_to_string(file).unwrap_or_else(|e| format!("({e})"))
        }

        /// Reads all it prints on its error output, as the launcher does.
        fn read(&mut self) -> std::thread::JoinHandle<String> {
            let mut out = self.child.stderr.take().unwrap();
            std::thread::spawn(move || {
                let mut text = Vec::new();
                out.read_to_end(&mut text).unwrap();
                String::from_utf8_lossy(&text).into_owned()
            })
        }

        fn nobody_reads(&mut self) {
            drop(self.child.stdout.take());
            drop(self.child.stderr.take());
        }
    }

    /// The crash as the launcher looks for it, with all that belongs to it.
    fn whole(log: &str) {
        let exe = std::env::current_exe().unwrap();
        let at = format!(" at {}+0x", exe.file_name().unwrap().to_str().unwrap());
        let line = log.lines().nth(1).unwrap_or_default();
        assert!(line.starts_with("larp: unhandled exception 0xc0000005"), "{log}");
        assert!(line.contains(&at) && line.ends_with(" (read 0x13: nothing mapped there)"), "{log}");
        for part in ["\n  rax 0x", "\n  r8 0x", "\n  #0  ", "\n  #3  ", "kernel32.dll+0x", "\n  title said: the last words\n"] {
            assert!(log.to_lowercase().contains(part), "{part:?} in {log}");
        }
        assert!(log.contains("larp: no memory dump: off (LARP_CRASH_DUMP=0)\n"), "{log}");
        assert_eq!(log.matches("unix time ").count(), 2, "{log}");
    }

    #[test]
    fn a_crash_with_the_reader_gone_is_in_the_log() {
        let _alone = crate::alone();
        let mut run = Run::start("gone");
        run.nobody_reads();
        let (code, log) = run.end();
        assert_eq!(code, 0xC000_0005);
        whole(&log);
    }

    /// Threads that crash at once: one whole dump, and no part of one.
    #[test]
    fn the_first_of_several_crashes_has_its_dump_whole() {
        together("together", 0xC000_0005);
    }

    /// The same with a title's filter behind ours: only the first gets to it.
    #[test]
    fn only_the_first_of_several_crashes_gets_to_the_titles_filter() {
        let log = together("together title", 9);
        assert_eq!(log.matches("the title's filter\n").count(), 1, "{log}");
    }

    /// Runs several crashes at once; the crash log.
    fn together(what: &str, code: u32) -> String {
        let _alone = crate::alone();
        let mut run = Run::start(what);
        run.nobody_reads();
        run.child.stdin.take().unwrap().write_all(b"\n").unwrap();
        assert_eq!(run.child.wait().unwrap().code().unwrap() as u32, code);
        let log = run.log();
        let dumps: Vec<PathBuf> = std::fs::read_dir(&run.folder)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap() != "crashes.log")
            .collect();
        assert!(dumps.len() == 1 && dumps[0].extension().unwrap() == "dmp", "{dumps:?}\n{log}");
        assert_eq!(&std::fs::read(&dumps[0]).unwrap()[..4], b"MDMP");
        assert_eq!(log.matches("larp: memory dump written: ").count(), 1, "{log}");
        // Each crash is in the log, the first one's among them.
        assert_eq!(log.matches("larp: unhandled exception 0xc0000005").count(), TOGETHER, "{log}");
        let _ = std::fs::remove_dir_all(&run.folder);
        log
    }

    /// The reader is there, but reads nothing, and another thread waits for
    /// it with the output's lock held.
    #[test]
    fn a_crash_does_not_wait_for_a_reader_that_does_not_read() {
        let _alone = crate::alone();
        let run = Run::start("unread");
        let start = Instant::now();
        let (code, log) = run.end();
        assert_eq!(code, 0xC000_0005);
        whole(&log);
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    }

    #[test]
    fn a_crash_is_printed_as_it_is_logged() {
        let _alone = crate::alone();
        let mut run = Run::start("read");
        let reader = run.read();
        let (code, log) = run.end();
        let printed = reader.join().unwrap();
        assert_eq!(code, 0xC000_0005);
        whole(&log);
        let report = log.split_once('\n').unwrap().1.split_once("\n\n").unwrap().0;
        assert_eq!(printed.matches(report).count(), 1, "{printed}\n---- {log}");
        assert!(printed.contains("larp: first-chance exception 0xc0000005 at "), "{printed}");
    }

    /// An exception the title takes itself does not end a run whose
    /// launcher is gone, and is no entry of the crash log.
    #[test]
    fn an_exception_that_is_handled_ends_nothing() {
        let _alone = crate::alone();
        let mut run = Run::start("handled");
        run.nobody_reads();
        run.child.stdin.take().unwrap().write_all(b"\n").unwrap();
        assert_eq!(run.child.wait().unwrap().code(), Some(5));
        assert!(!run.folder.join("crashes.log").exists());
        let _ = std::fs::remove_dir_all(&run.folder);
    }

    #[test]
    fn failures_and_panics_with_the_reader_gone_are_in_the_log() {
        let _alone = crate::alone();
        for (what, line) in [
            ("failure", "larp: host GPU failure: on purpose\n"),
            ("panic", "larp: panic on thread \"title 7\": panicked at "),
        ] {
            let mut run = Run::start(what);
            run.nobody_reads();
            let (code, log) = run.end();
            assert_eq!(code, 5, "{log}");
            assert!(log.split_once('\n').unwrap().1.starts_with(line), "{log}");
            assert!(log.ends_with("  title said: the last words\n\n"), "{log}");
        }
    }

    #[test]
    fn a_stack_used_up_is_in_the_log() {
        let _alone = crate::alone();
        let mut run = Run::start("overflow");
        run.nobody_reads();
        let (code, log) = run.end();
        assert_eq!(code, 0xC000_00FD, "{log}");
        assert!(log.contains("larp: unhandled exception 0xc00000fd at "), "{log}");
        assert!(log.contains("\n  #0  "), "{log}");
    }

    /// Long failures while other threads log: every line of either is whole,
    /// and a failure's lines stay together.
    #[test]
    fn what_is_printed_is_not_mixed_with_the_log() {
        let _alone = crate::alone();
        let mut run = Run::start("mixed");
        let reader = run.read();
        let (code, log) = run.end();
        let printed = reader.join().unwrap();
        assert_eq!(code, 5);
        let mut text = long_failure() + "\n  title said: the last words\n";
        for i in 1..SAID_LINES {
            let _ = writeln!(text, "  title said: {i} {}", "w".repeat(200));
        }
        let short = |t: &str| t.lines().map(|l| l.chars().take(150).collect::<String>() + "\n").collect::<String>();
        assert_eq!(log.matches(&text).count(), FAILURES, "{}", short(&log));
        assert_eq!(printed.matches(&text).count(), FAILURES, "{}", short(&printed));
        let noise = format!(": noise {} end", "n".repeat(100));
        let mut lines = 0;
        for line in printed.replace(&text, "").lines().filter(|l| l.contains("nnn")) {
            assert!(line.ends_with(&noise) && line.starts_with("20") && line.matches("INFO").count() == 1, "{line}");
            lines += 1;
        }
        assert!(lines > 100, "{lines}");
    }

    /// The title's end code crashes after the other threads were ended,
    /// whatever they held: the report is whole, on the console too, and
    /// neither it nor the dump waits for a thread that is gone.
    #[test]
    fn a_crash_after_the_other_threads_ended_is_printed() {
        let _alone = crate::alone();
        for what in ["ending", "ending held"] {
            let mut run = Run::start(what);
            let reader = run.read();
            let (code, log) = run.end();
            let printed = reader.join().unwrap();
            // 1: the end's watchdog, after 5 s.
            assert_eq!(code, 0xC000_0005, "{log}\n---- {printed}");
            for text in [&log, &printed] {
                assert!(text.contains("larp: unhandled exception 0xc0000005 at "), "{text}");
                assert!(text.contains("\n  #3  ") && text.contains("\n  title said: the last words\n"), "{text}");
                assert!(text.contains("larp: no memory dump: the process was ending"), "{text}");
            }
        }
    }

    #[test]
    fn an_exception_that_is_handled_then_costs_no_wait() {
        let _alone = crate::alone();
        let mut run = Run::start("ending handled");
        let reader = run.read();
        run.child.stdin.take().unwrap().write_all(b"\n").unwrap();
        assert_eq!(run.child.wait().unwrap().code(), Some(5));
        let printed = reader.join().unwrap();
        assert!(printed.contains("larp: first-chance exception 0xc0000005 at "), "{printed}");
        let _ = std::fs::remove_dir_all(&run.folder);
    }
}
