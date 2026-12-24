//! The walk up a stopped thread's stack, done after it runs again: over a
//! copy of the top of its stack, by the unwind tables of the images it
//! runs in (Microsoft, "x64 exception handling": `RUNTIME_FUNCTION`,
//! `UNWIND_INFO` and its codes, and the few forms an epilogue has).
//!
//! Not `RtlVirtualUnwind`: that reads the live stack and whatever a register
//! points at, and finds the tables with `RtlLookupFunctionEntry`, which may
//! wait for the loader's lock. Here every read of a stack is a checked read
//! of the copy, and every image was taken note of (and kept loaded) before.
//! The test compares the two over every function of several system images.

/// `CONTEXT`'s general registers by the number an unwind code has for them.
pub(super) const RSP: usize = 4;

/// The registers a walk needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Registers {
    pub(super) rip: u64,
    pub(super) general: [u64; 16],
}

/// The top of a thread's stack as it was: `bytes` from address `at` on.
#[derive(Clone, Copy)]
pub(super) struct Stack<'a> {
    pub(super) at: u64,
    pub(super) bytes: &'a [u8],
}

impl Stack<'_> {
    fn word(&self, address: u64) -> Option<u64> {
        let from = usize::try_from(address.checked_sub(self.at)?).ok()?;
        let word = self.bytes.get(from..from.checked_add(8)?)?;
        Some(u64::from_le_bytes(word.try_into().ok()?))
    }
}

/// `RUNTIME_FUNCTION`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Function {
    pub(super) begin: u32,
    pub(super) end: u32,
    pub(super) unwind: u32,
}

/// An image of the process, kept loaded while this is used.
#[derive(Clone, Copy, Debug)]
pub(super) struct Image {
    pub(super) base: usize,
    pub(super) size: usize,
    functions: *const Function,
    count: usize,
    /// Its stretches that cannot be read (from, to; both 0: none): the
    /// linker leaves some sections without any access, the title's too.
    holes: [(u32, u32); HOLES],
}

pub(super) const HOLES: usize = 8;

// SAFETY: addresses of an image's own constant tables, which stay while it
// is loaded.
unsafe impl Send for Image {}
// SAFETY: as above.
unsafe impl Sync for Image {}

impl Image {
    /// The image mapped at `base`, `size` bytes; one whose headers name no
    /// function table has none.
    ///
    /// # Safety
    /// An image the loader mapped there, all of it readable but for `holes`,
    /// which stays loaded as long as the result is used.
    pub(super) unsafe fn at(base: usize, size: usize, holes: [(u32, u32); HOLES]) -> Image {
        let none = Image { base, size, functions: std::ptr::null(), count: 0, holes };
        let word = |rva: usize| {
            let b = none.bytes(u32::try_from(rva).ok()?, 4)?;
            Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        let found = || {
            let pe = word(0x3C)? as usize;
            // PE32+: the optional header at 24, its data directories at 112.
            // The fourth is the exception directory.
            if word(pe)? != 0x4550 || word(pe + 24)? & 0xFFFF != 0x20B || word(pe + 24 + 108)? < 4 {
                return None;
            }
            let (rva, bytes) = (word(pe + 24 + 112 + 24)? as usize, word(pe + 24 + 116 + 24)? as usize);
            let whole = rva != 0 && rva % 4 == 0 && none.bytes(rva as u32, bytes).is_some();
            whole.then_some((rva, bytes / size_of::<Function>()))
        };
        match found() {
            Some((rva, count)) => Image { functions: (base + rva) as *const Function, count, ..none },
            None => none,
        }
    }

    pub(super) fn functions(&self) -> &[Function] {
        if self.count == 0 {
            return &[];
        }
        // SAFETY: the table [`Image::at`] found inside the image.
        unsafe { std::slice::from_raw_parts(self.functions, self.count) }
    }

    fn holds(&self, address: u64) -> bool {
        (address as usize).wrapping_sub(self.base) < self.size
    }

    /// The function at `address`, which the image holds.
    fn function(&self, address: u64) -> Option<Function> {
        let rva = (address as usize - self.base) as u32;
        let functions = self.functions();
        let after = functions.partition_point(|f| f.begin <= rva);
        functions[..after].last().copied().filter(|f| rva < f.end)
    }

    /// The entry a piece of a function belongs to: the end of its chain.
    fn first_piece(&self, mut entry: Function) -> Function {
        for _ in 0..32 {
            let other = if entry.unwind & 1 != 0 {
                entry.unwind & !1
            } else {
                match self.bytes(entry.unwind, 4) {
                    Some(head) if head[0] >> 3 & CHAINED != 0 => entry.unwind + 4 + (u32::from(head[2]) + 1) / 2 * 4,
                    _ => break,
                }
            };
            let Some(next) = self.bytes(other, 12).and_then(function) else { break };
            entry = next;
        }
        entry
    }

    /// `n` bytes of the image at `rva`.
    fn bytes(&self, rva: u32, n: usize) -> Option<&[u8]> {
        let rva = rva as usize;
        let to = rva.checked_add(n)?;
        let clear = self.holes.iter().all(|&(a, b)| to <= a as usize || rva >= b as usize);
        // SAFETY: inside the image, readable as [`Image::at`] was promised.
        (to <= self.size && clear).then(|| unsafe { std::slice::from_raw_parts((self.base + rva) as *const u8, n) })
    }
}

/// The image of `images`, sorted by their base, that holds `address`.
pub(super) fn image_of(images: &[Image], address: u64) -> Option<&Image> {
    let after = images.partition_point(|i| i.base as u64 <= address);
    images[..after].last().filter(|i| i.holds(address))
}

/// Of `UNWIND_INFO`: its flag for "goes on in another entry".
const CHAINED: u8 = 4;

/// Takes `at` from inside a function to its caller. `returned`: the address
/// is one a call returns to, not where the thread stood. `None` where the
/// tables or the copy do not lead further.
pub(super) fn step(images: &[Image], stack: Stack, at: &Registers, returned: bool) -> Option<Registers> {
    let mut now = *at;
    let image = image_of(images, now.rip);
    let entry = image.and_then(|i| i.function(now.rip));
    let (Some(image), Some(entry)) = (image, entry) else {
        // Code without an entry is a leaf, or a bridge of ours made at run
        // time: only the thread's own place can be in one of those.
        if returned {
            return None;
        }
        return leave(stack, now);
    };
    let offset = (now.rip as usize - image.base) as u32 - entry.begin;
    if !returned && let Some(caller) = epilogue(image, entry, stack, now) {
        return Some(caller);
    }
    let mut entry = entry;
    let mut whole = false;
    // (A chain is a few entries long; a table that goes round ends here.)
    for _ in 0..32 {
        // An odd address names another entry (the hot part of a function).
        if entry.unwind & 1 != 0 {
            let other = image.bytes(entry.unwind & !1, 12)?;
            entry = function(other)?;
            continue;
        }
        let head = image.bytes(entry.unwind, 4)?;
        let (flags, prologue, count) = (head[0] >> 3, u32::from(head[1]), usize::from(head[2]));
        let (register, scaled) = (usize::from(head[3] & 15), u64::from(head[3] >> 4) * 16);
        let codes = image.bytes(entry.unwind + 4, count * 2)?;
        let code = |i: usize| codes.get(i * 2..i * 2 + 2).map(|c| (c[0], c[1] & 15, c[1] >> 4));
        let done = |by: u8| whole || u32::from(by) <= offset;
        // Where the saves are counted from: the frame register, once set.
        let mut set = register != 0 && (whole || offset >= prologue);
        let mut i = 0;
        while !set && register != 0 && i < count {
            let (by, op, info) = code(i)?;
            set = op == 3 && done(by);
            i += slots(op, info)?;
        }
        let frame = if set { now.general[register].wrapping_sub(scaled) } else { now.general[RSP] };
        let mut i = 0;
        while i < count {
            let (by, op, info) = code(i)?;
            let more = slots(op, info)?;
            let at = i;
            i += more;
            if !done(by) {
                continue;
            }
            let short = |k: usize| codes.get(k * 2..k * 2 + 2).map(|c| u64::from(u16::from_le_bytes([c[0], c[1]])));
            let long = || Some(short(at + 1)? | short(at + 2)? << 16);
            let rsp = now.general[RSP];
            match op {
                0 => {
                    now.general[usize::from(info)] = stack.word(rsp)?;
                    now.general[RSP] = rsp.wrapping_add(8);
                }
                1 => now.general[RSP] = rsp.wrapping_add(if info == 0 { short(at + 1)? * 8 } else { long()? }),
                2 => now.general[RSP] = rsp.wrapping_add(u64::from(info) * 8 + 8),
                3 => now.general[RSP] = now.general[register].wrapping_sub(scaled),
                4 => now.general[usize::from(info)] = stack.word(frame.wrapping_add(short(at + 1)? * 8))?,
                5 => now.general[usize::from(info)] = stack.word(frame.wrapping_add(long()?))?,
                10 => {
                    // The system put a whole machine frame there.
                    let frame = rsp.wrapping_add(u64::from(info & 1) * 8);
                    now.rip = stack.word(frame)?;
                    now.general[RSP] = stack.word(frame.wrapping_add(24))?;
                    return Some(now);
                }
                _ => {} // vector registers, and version 2's places of epilogues
            }
        }
        if flags & CHAINED == 0 {
            return leave(stack, now);
        }
        entry = function(image.bytes(entry.unwind + 4 + (count as u32 + 1) / 2 * 4, 12)?)?;
        whole = true;
    }
    None
}

/// How many slots of the table an unwind code takes.
fn slots(op: u8, info: u8) -> Option<usize> {
    Some(match op {
        0 | 2 | 3 | 10 => 1,
        1 if info == 0 => 2,
        1 => 3,
        4 | 6 | 8 => 2,
        5 | 7 | 9 => 3,
        _ => return None,
    })
}

fn function(entry: &[u8]) -> Option<Function> {
    let word = |i: usize| entry.get(i..i + 4).map(|w| u32::from_le_bytes(w.try_into().unwrap_or_default()));
    Some(Function { begin: word(0)?, end: word(4)?, unwind: word(8)? })
}

/// The return address is on top of the stack: pops it.
fn leave(stack: Stack, mut now: Registers) -> Option<Registers> {
    now.rip = stack.word(now.general[RSP])?;
    now.general[RSP] = now.general[RSP].wrapping_add(8);
    Some(now)
}

/// The thread stood in a function's epilogue: does what is left of it. The
/// only forms there are: `add rsp, n` or `lea rsp, [frame + n]`, then pops,
/// then a return or a jump out of the function.
fn epilogue(image: &Image, entry: Function, stack: Stack, mut now: Registers) -> Option<Registers> {
    let mut rva = (now.rip as usize - image.base) as u32;
    let next = |rva: u32| image.bytes(rva, 16);
    let c = next(rva)?;
    let small = |b: u8| i64::from(b as i8) as u64;
    let large = |b: &[u8]| i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) as u64;
    match (c[0], c[1], c[2]) {
        (0x48, 0x83, 0xC4) => {
            now.general[RSP] = now.general[RSP].wrapping_add(small(c[3]));
            rva += 4;
        }
        (0x48, 0x81, 0xC4) => {
            now.general[RSP] = now.general[RSP].wrapping_add(large(&c[3..7]));
            rva += 7;
        }
        // lea rsp, [register + n], the register being the frame's.
        (0x48 | 0x49, 0x8D, modrm) if modrm & 0x38 == 0x20 && modrm & 7 != 4 && matches!(modrm >> 6, 1 | 2) => {
            let from = usize::from(modrm & 7) + usize::from(c[0] & 1) * 8;
            let head = image.bytes(entry.unwind & !1, 4)?;
            if usize::from(head[3] & 15) != from {
                return None;
            }
            let (n, bytes) = if modrm >> 6 == 1 { (small(c[3]), 4) } else { (large(&c[3..7]), 7) };
            now.general[RSP] = now.general[from].wrapping_add(n);
            rva += bytes;
        }
        _ => {}
    }
    for _ in 0..16 {
        let c = next(rva)?;
        let (register, bytes) = match (c[0], c[1]) {
            (0x58..=0x5F, _) => (c[0] & 7, 1),
            // (With a prefix that may say nothing: `40 5B` is `pop rbx`.)
            (0x40..=0x4F, 0x58..=0x5F) => ((c[1] & 7) + (c[0] & 1) * 8, 2),
            _ => break,
        };
        now.general[usize::from(register)] = stack.word(now.general[RSP])?;
        now.general[RSP] = now.general[RSP].wrapping_add(8);
        rva += bytes;
    }
    let c = next(rva)?;
    // A function can be in several pieces: a jump to another piece of it goes
    // on in it, a jump to its start is a call of itself in its place.
    let out = |to: i64| {
        let Ok(to) = u32::try_from(to) else { return true };
        let start = image.first_piece(entry);
        to == start.begin || (to < entry.begin || to >= entry.end)
            && image.function(image.base as u64 + u64::from(to)).is_none_or(|f| image.first_piece(f) != start)
    };
    let ends = match (c[0], c[1]) {
        (0xC3 | 0xC2, _) | (0xF3, 0xC3) => true,
        (0xEB, by) => out(i64::from(rva) + 2 + i64::from(by as i8)),
        (0xE9, _) => out(i64::from(rva) + 5 + large(&c[1..5]) as i64),
        // jmp [rip + n], with or without the prefix, and any other jmp to a
        // register's or a memory's address with it (without, that is a jump
        // table's). The title's virtual tail calls are jmp [register + n].
        (0xFF, 0x25) => true,
        (0x48..=0x4F, 0xFF) => c[2] & 0x38 == 0x20,
        _ => false,
    };
    if ends { leave(stack, now) } else { None }
}

/// Walks up from `at` into `chain`: how many callers were found.
pub(super) fn walk(images: &[Image], stack: Stack, at: Registers, chain: &mut [u64]) -> usize {
    let mut now = at;
    for i in 0..chain.len() {
        let Some(next) = step(images, stack, &now, i > 0) else { return i };
        // A return address lies in an image; anything else is a wrong turn,
        // and so is a stack that does not shrink.
        if image_of(images, next.rip).is_none() || next.general[RSP] <= now.general[RSP] {
            return i;
        }
        chain[i] = next.rip;
        now = next;
    }
    chain.len()
}

/// Whether the thread stands right behind a `syscall`, by the two bytes
/// before `rip` in one of `images`.
pub(super) fn at_system_call(images: &[Image], rip: u64) -> bool {
    image_of(images, rip).is_some_and(|image| {
        let rva = (rip as usize - image.base) as u32;
        rva >= 2 && image.bytes(rva - 2, 2) == Some(&[0x0F, 0x05])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, RtlVirtualUnwind};
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryA;
    use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    #[repr(C, align(16))]
    struct Aligned(CONTEXT);

    /// To be called under [`crate::alone`]: a dump of this process that another
    /// test writes at the same time stops every thread and loads a library, and
    /// waits for ever if one was stopped while it loaded another.
    fn image(name: &std::ffi::CStr) -> Option<Image> {
        // SAFETY: loads a system library by name; it is never unloaded.
        unsafe {
            let module = LoadLibraryA(name.as_ptr().cast());
            let mut info: MODULEINFO = std::mem::zeroed();
            if module.is_null() || K32GetModuleInformation(GetCurrentProcess(), module, &mut info, size_of::<MODULEINFO>() as u32) == 0 {
                return None;
            }
            let (base, size) = (module as usize, info.SizeOfImage as usize);
            Some(Image::at(base, size, super::super::writer::holes(base, size)?))
        }
    }

    /// Every function of some large system images, stopped at its start, in
    /// and after its prologue and at places inside: the caller this finds is
    /// the one the system finds, over the same made-up stack.
    #[test]
    fn the_caller_is_the_one_the_system_finds() {
        let _alone = crate::alone();
        const WORDS: usize = 1 << 17;
        // Each word names its own place, so a wrong read shows.
        let mut words = vec![0u64; WORDS];
        let at = words.as_ptr() as u64;
        for (i, w) in words.iter_mut().enumerate() {
            *w = at + (i as u64 * 8) % (WORDS as u64 * 4);
        }
        // SAFETY: the words' own bytes.
        let bytes = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), WORDS * 8) };
        let stack = Stack { at, bytes };
        let (mut compared, mut differ, mut none) = (0u32, 0u32, 0u32);
        for name in [c"ntdll.dll", c"kernelbase.dll", c"d3d12.dll", c"D3D12Core.dll", c"ucrtbase.dll", c"dxgi.dll", c"combase.dll"] {
            let Some(image) = image(name) else { continue };
            let images = [image];
            for f in image.functions() {
                if f.unwind & 1 != 0 {
                    continue;
                }
                let head = image.bytes(f.unwind, 4).unwrap();
                // (Version 3 is of processors with more registers. A machine
                // frame's stack pointer is any word: not compared.)
                if head[0] & 7 > 2 || (0..usize::from(head[2])).any(|i| image.bytes(f.unwind + 4 + i as u32 * 2, 2).unwrap()[1] & 15 == 10) {
                    continue;
                }
                let length = f.end - f.begin;
                for offset in [0, 1, 4, u32::from(head[1]), u32::from(head[1]) + 3, length / 2, length.saturating_sub(3), length - 1] {
                    if offset >= length {
                        continue;
                    }
                    let mut at_now = Registers { rip: image.base as u64 + u64::from(f.begin + offset), general: [0; 16] };
                    for (i, r) in at_now.general.iter_mut().enumerate() {
                        *r = at + 4096 + i as u64 * 512;
                    }
                    // SAFETY: zeroed is a valid CONTEXT.
                    let mut c = Aligned(unsafe { std::mem::zeroed() });
                    set(&mut c.0, &at_now);
                    let (mut data, mut frame) = (std::ptr::null_mut(), 0);
                    // SAFETY: the image's own entry; every register points
                    // well inside the made-up stack, where all frames of
                    // these images have room.
                    unsafe {
                        RtlVirtualUnwind(0, image.base as u64, at_now.rip, std::ptr::from_ref(f).cast(), &mut c.0, &mut data, &mut frame, std::ptr::null_mut())
                    };
                    let theirs = (c.0.Rip, c.0.Rsp, c.0.Rbx, c.0.Rbp, c.0.Rsi, c.0.Rdi, c.0.R12, c.0.R15);
                    match step(&images, stack, &at_now, false) {
                        Some(ours) => {
                            let g = ours.general;
                            compared += 1;
                            if theirs != (ours.rip, g[4], g[3], g[5], g[6], g[7], g[12], g[15]) {
                                differ += 1;
                                if differ <= 10 {
                                    eprintln!("{name:?}+{:#x} offset {offset} of {length}, version {}: {ours:x?} against {theirs:x?}", f.begin, head[0] & 7);
                                }
                            }
                        }
                        None => none += 1,
                    }
                }
            }
        }
        eprintln!("{compared} places compared, {differ} differ, {none} not walked");
        assert!(compared > 50_000);
        // (Places decoded from the middle of an instruction can look like an
        // epilogue; the two read version 2's differently there.)
        assert!(differ * 1000 < compared, "{differ} of {compared}");
        assert!(none * 1000 < compared, "{none} not walked of {compared}");
    }

    fn set(c: &mut CONTEXT, r: &Registers) {
        c.Rip = r.rip;
        let to = [
            &mut c.Rax, &mut c.Rcx, &mut c.Rdx, &mut c.Rbx, &mut c.Rsp, &mut c.Rbp, &mut c.Rsi, &mut c.Rdi, &mut c.R8,
            &mut c.R9, &mut c.R10, &mut c.R11, &mut c.R12, &mut c.R13, &mut c.R14, &mut c.R15,
        ];
        for (to, from) in to.into_iter().zip(r.general) {
            *to = from;
        }
    }

    /// What lies in a stretch without access is not read, and an image with a
    /// function table there has none.
    #[test]
    fn a_hole_is_not_read() {
        let _alone = crate::alone();
        let Some(image) = image(c"ntdll.dll") else { panic!("no ntdll") };
        let at = (image.functions.addr() - image.base) as u32;
        assert!(image.bytes(at, 12).is_some());
        let with = |hole| {
            let mut holes = [(0, 0); HOLES];
            holes[1] = hole;
            // SAFETY: as in `image`, and less of it is read.
            unsafe { Image::at(image.base, image.size, holes) }
        };
        assert!(with((at + 8, at + 9)).functions().is_empty());
        let beside = with((at - 8, at));
        assert_eq!(beside.functions().len(), image.count);
        assert!(beside.bytes(at - 4, 4).is_none() && beside.bytes(at - 12, 4).is_some() && beside.bytes(at, 4).is_some());
    }

    /// A stack that ends in the middle, and one full of nonsense, end the
    /// walk and nothing else.
    #[test]
    fn a_walk_never_leaves_the_copy() {
        let _alone = crate::alone();
        let Some(image) = image(c"ntdll.dll") else { panic!("no ntdll") };
        let images = [image];
        let mut chain = [0u64; 24];
        for f in image.functions().iter().step_by(7) {
            for len in [0usize, 7, 64, 4096] {
                let bytes: Vec<u8> = (0..len).map(|i| (i * 31 + f.begin as usize) as u8).collect();
                let at = Registers { rip: image.base as u64 + u64::from(f.begin) + 9, general: [u64::MAX - 20; 16] };
                walk(&images, Stack { at: at.general[RSP], bytes: &bytes }, at, &mut chain);
                let at = Registers { rip: at.rip, general: [0x10_0000; 16] };
                walk(&images, Stack { at: 0x10_0000, bytes: &bytes }, at, &mut chain);
            }
        }
    }
}
