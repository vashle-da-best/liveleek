//! Where a profile's mods find the program's folder.
//!
//! Many mods look for their files beside the program: `GetModuleFileNameW(NULL)`
//! and its folder's `mods\`. In a mod profile those files are in the profile's
//! own folder (`mod_profile`), so for a DLL loaded from there, and only for such
//! a DLL, that question is answered with a path in the profile's folder.
//!
//! Windows tells us of each DLL it loads (`LdrRegisterDllNotification`), after
//! its imports are bound and before its `DllMain` runs, whoever loads it: this
//! runtime, VISE or ViceHook. Its import entries for `GetModuleFileNameW` and
//! `GetModuleFileNameA` are then pointed here. `larp.exe`, Windows' DLLs and the
//! driver's keep the real functions, and nothing is touched after a DLL loads.
//!
//! In the same way VISE's menu gets its key reads, and Kerosene hands its key
//! handler to ViceHook, through `mod_menu_hub`, for the one key that opens both
//! menus, and VicePatch
//! gets no pad and no key press of its own out while the title screen shows
//! (`LARP_VICEPATCH_TITLE`). VISE's menu has its `user32` functions bound only
//! when first used (delayed imports), so that table is read by name.

/// `GetModuleFileName`'s contract: `name` and a NUL in `out`, and its length;
/// one that does not fit is cut, still ended with a NUL, and `out`'s length is
/// returned (the caller then sets `ERROR_INSUFFICIENT_BUFFER`).
fn copy_name<T: Copy + Default>(name: &[T], out: &mut [T]) -> (u32, bool) {
    if name.len() < out.len() {
        out[..name.len()].copy_from_slice(name);
        out[name.len()] = T::default();
        return (name.len() as u32, true);
    }
    if let Some(last) = out.len().checked_sub(1) {
        out[..last].copy_from_slice(&name[..last]);
        out[last] = T::default();
    }
    (out.len() as u32, false)
}

/// Whether the DLL at `path` is in `folder` (which ends with a separator), whatever the letter case.
fn inside(path: &[u16], folder: &[u16]) -> bool {
    let lower = |c: &u16| char::from_u32(u32::from(*c)).map_or(*c, |c| c.to_ascii_lowercase() as u16);
    path.len() > folder.len() && path.iter().zip(folder).all(|(a, b)| lower(a) == lower(b))
}

#[cfg(windows)]
pub use imp::install;

#[cfg(windows)]
mod imp {
    use super::{copy_name, inside};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, SetLastError};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

    type NameW = unsafe extern "system" fn(*mut c_void, *mut u16, u32) -> u32;
    type NameA = unsafe extern "system" fn(*mut c_void, *mut u8, u32) -> u32;
    type AsyncKeyFn = unsafe extern "system" fn(i32) -> i16;
    type XInputFn = unsafe extern "system" fn(u32, *mut c_void) -> u32;
    type HandleFn = unsafe extern "system" fn(*const u16) -> *mut c_void;
    type DevicesFn = unsafe extern "system" fn(*mut c_void, *mut u32, u32) -> u32;
    type SendInputFn = unsafe extern "system" fn(u32, *const RawInputItem, i32) -> u32;

    /// Matches Win32 x64 `INPUT` layout (40 bytes) for `SendInput` filtering on `VicePatch.dll`.
    #[repr(C)]
    struct RawInputItem {
        kind: u32,
        _pad: u32,
        vk: u16,
        scan: u16,
        flags: u32,
        time: u32,
        _pad2: u32,
        extra: usize,
        _tail: [u8; 8],
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ModuleRole {
        KerosenePlugin,
        ViseMenu,
        VicePatch,
    }

    struct Bridge {
        /// The profile's folder, with its last separator.
        folder: Vec<u16>,
        /// The path the program goes by for the profile's mods.
        wide: Vec<u16>,
        narrow: Vec<u8>,
        /// `larp.exe`'s own module.
        program: usize,
        /// Every address `GetModuleFileNameW` / `GetModuleFileNameA` is bound to.
        real_w: Vec<usize>,
        real_a: Vec<usize>,
        /// The input functions some mods get answered here.
        real_async_key: Vec<usize>,
        real_key_state: Vec<usize>,
        real_xinput: Vec<usize>,
        real_send_input: Vec<usize>,
        real_handle: Vec<usize>,
        real_devices: Vec<usize>,
    }

    static BRIDGE: OnceLock<Bridge> = OnceLock::new();
    fn call_key(real: &[usize], vk: i32) -> i16 {
        // SAFETY: `GetAsyncKeyState` or `GetKeyState`, plain queries of one signature.
        real.first().map_or(0, |&f| unsafe { std::mem::transmute::<usize, AsyncKeyFn>(f)(vk) })
    }

    fn resolve_xinput_addrs() -> Vec<usize> {
        let mut out = Vec::new();
        for dll in ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"] {
            let wide: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
            let h = unsafe { GetModuleHandleW(wide.as_ptr()) };
            if !h.is_null() {
                if let Some(f) = unsafe { GetProcAddress(h, c"XInputGetState".as_ptr().cast()) } {
                    let addr = f as usize;
                    if !out.contains(&addr) {
                        out.push(addr);
                    }
                }
            }
        }
        out
    }

    static REAL_XINPUT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// VicePatch 1.2 skips the title screen by itself: it presses A (added to
    /// our own pad reading), or Shift with `SendInput` when it sees no pad. The
    /// player asked for a title that stays, and VicePatch has no setting for
    /// it, so until the title is over it is shown no pad (its three ways to
    /// find one are below) and its Shift goes nowhere. It asks again later, and
    /// all of its other functions work from then on.
    fn title_kept() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| !matches!(std::env::var("LARP_VICEPATCH_TITLE").as_deref(), Ok("0" | "off"))) && larp_hle::mod_menu_hub::title_shows()
    }

    unsafe extern "system" fn send_input_vicepatch(count: u32, inputs: *const RawInputItem, cb_size: i32) -> u32 {
        const INPUT_KEYBOARD: u32 = 1;
        const SCAN_LSHIFT: u16 = 0x2A;
        if count > 0 && !inputs.is_null() && cb_size as usize == std::mem::size_of::<RawInputItem>() {
            // SAFETY: the caller's `count` inputs, at least one.
            let first = unsafe { &*inputs };
            if first.kind == INPUT_KEYBOARD && first.scan == SCAN_LSHIFT && title_kept() {
                return count;
            }
        }
        let Some(&real) = BRIDGE.get().and_then(|b| b.real_send_input.first()) else { return 0 };
        // SAFETY: the real function, with the caller's own arguments.
        unsafe { std::mem::transmute::<usize, SendInputFn>(real)(count, inputs, cb_size) }
    }

    unsafe extern "system" fn xinput_vicepatch(user: u32, state: *mut c_void) -> u32 {
        const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
        let real = REAL_XINPUT.load(std::sync::atomic::Ordering::Acquire);
        if real == 0 || title_kept() {
            return ERROR_DEVICE_NOT_CONNECTED;
        }
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, XInputFn>(real)(user, state) }
    }

    /// SDL, asked for by name, is not there yet while the title shows.
    unsafe extern "system" fn handle_vicepatch(name: *const u16) -> *mut c_void {
        let Some(&real) = BRIDGE.get().and_then(|b| b.real_handle.first()) else { return std::ptr::null_mut() };
        if !name.is_null() && title_kept() {
            let sdl = b"sdl3";
            // SAFETY: a NUL-terminated name, read no further than its first difference from "sdl3".
            let is_sdl = sdl.iter().enumerate().all(|(i, &c)| unsafe { *name.add(i) }.to_le_bytes()[0].to_ascii_lowercase() == c);
            if is_sdl {
                return std::ptr::null_mut();
            }
        }
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, HandleFn>(real)(name) }
    }

    /// No raw input devices (its look for a Sony pad) while the title shows.
    unsafe extern "system" fn devices_vicepatch(list: *mut c_void, count: *mut u32, size: u32) -> u32 {
        let Some(&real) = BRIDGE.get().and_then(|b| b.real_devices.first()) else { return 0 };
        if !count.is_null() && title_kept() {
            // SAFETY: the caller's own counter.
            unsafe { *count = 0 };
            return 0;
        }
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, DevicesFn>(real)(list, count, size) }
    }

    unsafe extern "system" fn async_key_vise(vk: i32) -> i16 {
        larp_hle::mod_menu_hub::vise_key_state(vk, |k| call_key(BRIDGE.get().map_or(&[], |b| &b.real_async_key), k))
    }
    unsafe extern "system" fn key_state_vise(vk: i32) -> i16 {
        larp_hle::mod_menu_hub::vise_key_state(vk, |k| call_key(BRIDGE.get().map_or(&[], |b| &b.real_key_state), k))
    }

    fn role_for_path(path: &[u16]) -> Option<ModuleRole> {
        let text = String::from_utf16_lossy(path);
        let file = Path::new(&text).file_name()?.to_string_lossy().to_ascii_lowercase();
        if file == "vise-menu.asi" || (file.starts_with("vise-menu") && file.ends_with(".asi")) {
            larp_hle::mod_menu_hub::note_loaded(larp_hle::mod_menu_hub::Group::Vise, Path::new(&text));
            return Some(ModuleRole::ViseMenu);
        }
        if file == "kerosene.asi"
            || file == "ezkerosene.asi"
            || ((file.starts_with("kerosene") || file.starts_with("ezkerosene")) && file.ends_with(".asi"))
        {
            larp_hle::mod_menu_hub::note_loaded(larp_hle::mod_menu_hub::Group::Kerosene, Path::new(&text));
            return Some(ModuleRole::KerosenePlugin);
        }
        if file == "vicehook.dll" {
            larp_hle::mod_menu_hub::note_vicehook_loaded();
            return None;
        }
        if file == "vicepatch.dll" {
            return Some(ModuleRole::VicePatch);
        }
        None
    }

    unsafe extern "system" fn name_w(module: *mut c_void, out: *mut u16, size: u32) -> u32 {
        let Some(bridge) = BRIDGE.get() else { return 0 };
        if out.is_null() || !(module.is_null() || module as usize == bridge.program) {
            // SAFETY: the real function, with the caller's own arguments.
            return unsafe { std::mem::transmute::<usize, NameW>(bridge.real_w[0])(module, out, size) };
        }
        // SAFETY: the caller's buffer of `size` units, as the real function takes it.
        let (length, whole) = copy_name(&bridge.wide, unsafe { std::slice::from_raw_parts_mut(out, size as usize) });
        // SAFETY: sets this thread's last error, as the real function does.
        unsafe { SetLastError(if whole { 0 } else { ERROR_INSUFFICIENT_BUFFER }) };
        length
    }

    unsafe extern "system" fn name_a(module: *mut c_void, out: *mut u8, size: u32) -> u32 {
        let Some(bridge) = BRIDGE.get() else { return 0 };
        if out.is_null() || !(module.is_null() || module as usize == bridge.program) {
            // SAFETY: as in `name_w`.
            return unsafe { std::mem::transmute::<usize, NameA>(bridge.real_a[0])(module, out, size) };
        }
        // SAFETY: as in `name_w`.
        let (length, whole) = copy_name(&bridge.narrow, unsafe { std::slice::from_raw_parts_mut(out, size as usize) });
        // SAFETY: as in `name_w`.
        unsafe { SetLastError(if whole { 0 } else { ERROR_INSUFFICIENT_BUFFER }) };
        length
    }

    /// Points `base`'s import entries for the path functions here, and for a DLL
    /// with a `role` those of its input functions; how many it had.
    ///
    /// # Safety
    /// `base` is a DLL the loader has mapped and bound, and `size` its mapped size.
    unsafe fn patch(base: *mut u8, size: usize, bridge: &Bridge, patch_paths: bool, role: Option<ModuleRole>) -> usize {
        const PE_AT: usize = 0x3C;
        const OPTIONAL: usize = 24;
        const IMPORTS: usize = OPTIONAL + 112 + 8;
        const DESCRIPTOR: usize = 20;
        let xinput_addrs = if role.is_some() { resolve_xinput_addrs() } else { Vec::new() };
        if let Some(&first) = xinput_addrs.first() {
            let _ = REAL_XINPUT.compare_exchange(0, first, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire);
        }
        // SAFETY: reads are kept inside the mapped image by `at`.
        let at = |offset: usize| (offset + 4 <= size).then(|| unsafe { (base.add(offset) as *const u32).read_unaligned() } as usize);
        let Some(pe) = at(PE_AT) else { return 0 };
        let Some(mut descriptor) = at(pe + IMPORTS).filter(|&d| d != 0) else { return 0 };
        let mut found = 0;
        while let Some(mut thunk) = at(descriptor + 16).filter(|&t| t != 0) {
            // The names stay beside the addresses, for what is known by its name alone.
            let mut names = at(descriptor).filter(|&n| n != 0);
            while thunk + 8 <= size {
                // SAFETY: inside the image, as checked.
                let entry = unsafe { base.add(thunk) } as *mut usize;
                // SAFETY: as above; the loader has filled it in.
                let bound = unsafe { entry.read_unaligned() };
                if bound == 0 {
                    break;
                }
                let ours = if patch_paths && bridge.real_w.contains(&bound) {
                    name_w as *const () as usize
                } else if patch_paths && bridge.real_a.contains(&bound) {
                    name_a as *const () as usize
                } else if role == Some(ModuleRole::KerosenePlugin) {
                    let name = names.and_then(|n| Some((at(n)?, at(n + 4)?))).filter(|&(_, high)| high >> 31 == 0).map(|(low, _)| low + 2);
                    // SAFETY: as `at`, kept inside the image.
                    let is = |n: &[u8]| name.is_some_and(|o| o + n.len() <= size && unsafe { std::slice::from_raw_parts(base.add(o), n.len()) } == n);
                    if is(b"keyboardHandlerRegister\0") {
                        larp_hle::mod_menu_hub::kerosene_registers(bound)
                    } else if is(b"keyboardHandlerUnregister\0") {
                        larp_hle::mod_menu_hub::kerosene_unregisters(bound)
                    } else {
                        0
                    }
                } else {
                    role.map_or(0, |role| ours_for(role, |real| real.contains(&bound), bridge, &xinput_addrs))
                };
                // SAFETY: one pointer of the DLL's import table, before any of its code runs.
                found += usize::from(ours != 0 && unsafe { point(entry, ours) });
                thunk += 8;
                names = names.map(|n| n + 8);
            }
            descriptor += DESCRIPTOR;
        }
        found
    }

    /// The function here that answers `role`'s import, 0 for one left alone; `is` tells whether
    /// the import is one of the addresses given.
    fn ours_for(role: ModuleRole, is: impl Fn(&[usize]) -> bool, bridge: &Bridge, xinput: &[usize]) -> usize {
        match role {
            ModuleRole::KerosenePlugin => 0,
            ModuleRole::ViseMenu if is(&bridge.real_async_key) => async_key_vise as *const () as usize,
            ModuleRole::ViseMenu if is(&bridge.real_key_state) => key_state_vise as *const () as usize,
            ModuleRole::ViseMenu => 0,
            ModuleRole::VicePatch => {
                if is(&bridge.real_send_input) {
                    send_input_vicepatch as *const () as usize
                } else if is(&bridge.real_xinput) || is(xinput) {
                    xinput_vicepatch as *const () as usize
                } else if is(&bridge.real_handle) {
                    handle_vicepatch as *const () as usize
                } else if is(&bridge.real_devices) {
                    devices_vicepatch as *const () as usize
                } else {
                    0
                }
            }
        }
    }

    /// # Safety
    /// `entry` is a pointer in the import table of a DLL none of whose code has run.
    unsafe fn point(entry: *mut usize, ours: usize) -> bool {
        let mut old = 0;
        // SAFETY: as the caller promises.
        unsafe {
            if VirtualProtect(entry.cast(), 8, PAGE_READWRITE, &mut old) == 0 {
                return false;
            }
            entry.write_unaligned(ours);
            VirtualProtect(entry.cast(), 8, old, &mut old);
        }
        true
    }

    /// The same for `base`'s delayed imports, which the DLL binds one by one when it first calls
    /// them: an entry written before that is never bound.
    ///
    /// # Safety
    /// As [`patch`].
    unsafe fn patch_delayed(base: *mut u8, size: usize, bridge: &Bridge, role: ModuleRole) -> usize {
        const PE_AT: usize = 0x3C;
        const DELAYED: usize = 24 + 112 + 8 * 13;
        const DESCRIPTOR: usize = 32;
        // SAFETY: reads are kept inside the mapped image.
        let at = |offset: usize| (offset + 4 <= size).then(|| unsafe { (base.add(offset) as *const u32).read_unaligned() } as usize);
        let is_named = |offset: usize, name: &[u8]| {
            // SAFETY: as above.
            offset + name.len() < size && name.iter().enumerate().all(|(i, c)| unsafe { *base.add(offset + i) }.eq_ignore_ascii_case(c))
        };
        let Some(mut descriptor) = at(PE_AT).and_then(|pe| at(pe + DELAYED)).filter(|&d| d != 0) else { return 0 };
        let mut found = 0;
        while let (Some(attributes), Some(dll)) = (at(descriptor), at(descriptor + 4).filter(|&n| n != 0)) {
            let (Some(mut entry), Some(mut name)) = (at(descriptor + 12), at(descriptor + 16)) else { break };
            descriptor += DESCRIPTOR;
            // Bit 0: the fields are offsets from the image, as every linker of this century writes them.
            if attributes & 1 == 0 || !is_named(dll, b"user32.dll\0") {
                continue;
            }
            while let (Some(low), Some(high)) = (at(name).filter(|&n| n != 0), at(name + 4)) {
                if high >> 31 == 0 && entry + 8 <= size {
                    let real = [(&b"GetAsyncKeyState\0"[..], &bridge.real_async_key), (&b"GetKeyState\0"[..], &bridge.real_key_state)]
                        .into_iter()
                        .find(|(function, _)| is_named(low + 2, function));
                    if let Some((_, real)) = real {
                        let ours = ours_for(role, |r| r == real.as_slice(), bridge, &[]);
                        // SAFETY: an entry of the image's own table, before any of its code runs.
                        found += usize::from(ours != 0 && unsafe { point(base.add(entry).cast(), ours) });
                    }
                }
                (entry, name) = (entry + 8, name + 8);
            }
        }
        found
    }

    #[repr(C)]
    struct Text {
        length: u16,
        room: u16,
        buffer: *const u16,
    }

    #[repr(C)]
    struct Loaded {
        flags: u32,
        path: *const Text,
        name: *const Text,
        base: *mut u8,
        size: u32,
    }

    unsafe extern "system" fn loaded(reason: u32, dll: *const Loaded, _context: *mut c_void) {
        const LOADED: u32 = 1;
        let (Some(bridge), LOADED) = (BRIDGE.get(), reason) else { return };
        // SAFETY: the loader's own record of the DLL, valid during this call.
        unsafe {
            let dll = &*dll;
            let path = &*dll.path;
            if path.buffer.is_null() {
                return;
            }
            let slice = std::slice::from_raw_parts(path.buffer, usize::from(path.length / 2));
            let in_prof = inside(slice, &bridge.folder);
            let role = role_for_path(slice);
            if in_prof || role.is_some() {
                patch(dll.base, dll.size as usize, bridge, in_prof, role);
                if let Some(role) = role {
                    patch_delayed(dll.base, dll.size as usize, bridge, role);
                }
            }
        }
    }

    /// Shows the program as `<folder>\<name>` to every DLL loaded from `folder` from now on.
    /// False when Windows does not take the notification; the mods then see the real path.
    pub fn install(folder: &Path, name: &str) -> bool {
        type Register = unsafe extern "system" fn(u32, unsafe extern "system" fn(u32, *const Loaded, *mut c_void), *mut c_void, *mut *mut c_void) -> i32;
        let handle = |name: &str| {
            let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            // SAFETY: NUL-terminated name.
            unsafe { GetModuleHandleW(name.as_ptr()) }
        };
        let find_in = |dlls: &[&str], function: &std::ffi::CStr| -> Vec<usize> {
            dlls.iter()
                .map(|dll| handle(dll))
                .filter(|dll| !dll.is_null())
                // SAFETY: a loaded DLL and a NUL-terminated name.
                .filter_map(|dll| unsafe { GetProcAddress(dll, function.as_ptr().cast()) })
                .map(|f| f as usize)
                .collect()
        };
        let find = |function: &std::ffi::CStr| find_in(&["kernel32.dll", "kernelbase.dll"], function);
        let (real_w, real_a) = (find(c"GetModuleFileNameW"), find(c"GetModuleFileNameA"));
        let real_async_key = find_in(&["user32.dll"], c"GetAsyncKeyState");
        let real_key_state = find_in(&["user32.dll"], c"GetKeyState");
        let real_xinput = find_in(&["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"], c"XInputGetState");
        let real_handle = find(c"GetModuleHandleW");
        let real_devices = find_in(&["user32.dll"], c"GetRawInputDeviceList");
        let real_send_input = find_in(&["user32.dll"], c"SendInput");
        // SAFETY: ntdll is in every process; NUL-terminated name.
        let register = unsafe { GetProcAddress(handle("ntdll.dll"), c"LdrRegisterDllNotification".as_ptr().cast()) };
        let Some(register) = register.filter(|_| !real_w.is_empty() && !real_a.is_empty()) else { return false };
        let shown = folder.join(name);
        let mut within: Vec<u16> = folder.as_os_str().encode_wide().collect();
        if within.last() != Some(&u16::from(b'\\')) {
            within.push(u16::from(b'\\'));
        }
        let bridge = Bridge {
            folder: within,
            wide: shown.as_os_str().encode_wide().collect(),
            narrow: ansi(&shown),
            program: handle_of_program(),
            real_w,
            real_a,
            real_async_key,
            real_key_state,
            real_xinput,
            real_send_input,
            real_handle,
            real_devices,
        };
        if BRIDGE.set(bridge).is_err() {
            return false;
        }
        let mut cookie = std::ptr::null_mut();
        // SAFETY: ntdll's documented signature; the callback and `BRIDGE` live for the whole process.
        unsafe { std::mem::transmute::<_, Register>(register)(0, loaded, std::ptr::null_mut(), &mut cookie) >= 0 }
    }

    fn handle_of_program() -> usize {
        // SAFETY: the program's own module.
        unsafe { GetModuleHandleW(std::ptr::null()) as usize }
    }

    /// `path` in the ANSI code page, as `GetModuleFileNameA` gives it.
    fn ansi(path: &Path) -> Vec<u8> {
        use windows_sys::Win32::Globalization::{CP_ACP, WideCharToMultiByte};
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        let mut out = vec![0u8; wide.len() * 4];
        // SAFETY: both buffers with their lengths; no default character asked for.
        let n = unsafe {
            WideCharToMultiByte(CP_ACP, 0, wide.as_ptr(), wide.len() as i32, out.as_mut_ptr(), out.len() as i32, std::ptr::null(), std::ptr::null_mut())
        };
        out.truncate(n.max(0) as usize);
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

        /// A DLL of Windows' own, loaded from the profile's folder and from elsewhere: only the
        /// first has its import entries pointed here, and gets the profile's path.
        #[test]
        fn only_the_profiles_dlls_see_the_profiles_folder() {
            let root = std::env::temp_dir().join(format!("larp-mod-bridge-{}", std::process::id()));
            let (live, other) = (root.join("Live"), root.join("other"));
            std::fs::create_dir_all(&live).unwrap();
            std::fs::create_dir_all(&other).unwrap();
            let system = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32").join("dbghelp.dll");
            std::fs::copy(&system, live.join("bridge-in.dll")).unwrap();
            std::fs::copy(&system, other.join("bridge-out.dll")).unwrap();
            assert!(install(&live, "larp.exe"));
            let entries = |path: &Path| {
                let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
                // SAFETY: NUL-terminated path to a DLL of Windows'.
                let base = unsafe { LoadLibraryW(wide.as_ptr()) } as *const u8;
                assert!(!base.is_null());
                // SAFETY: the loaded image, at least its headers and import table.
                unsafe {
                    let pe = (base.add(0x3C) as *const u32).read() as usize;
                    let size = (base.add(pe + 24 + 56) as *const u32).read() as usize;
                    let ours = [name_w as *const () as usize, name_a as *const () as usize];
                    (0..size / 8).filter(|i| ours.contains(&(base as *const usize).add(*i).read())).count()
                }
            };
            assert!(entries(&live.join("bridge-in.dll")) > 0);
            assert_eq!(entries(&other.join("bridge-out.dll")), 0);
            let mut out = [0u16; 512];
            // SAFETY: this buffer and its length.
            let n = unsafe { name_w(std::ptr::null_mut(), out.as_mut_ptr(), 512) };
            assert_eq!(String::from_utf16_lossy(&out[..n as usize]), live.join("larp.exe").to_string_lossy());
            let mut narrow = [0u8; 512];
            // SAFETY: as above.
            let n = unsafe { name_a(std::ptr::null_mut(), narrow.as_mut_ptr(), 512) };
            assert!(narrow[..n as usize].ends_with(b"\\Live\\larp.exe"));
            // Another module's path is still its own.
            // SAFETY: as above, with a loaded module.
            let n = unsafe { name_w(handle_ntdll(), out.as_mut_ptr(), 512) };
            assert!(String::from_utf16_lossy(&out[..n as usize]).to_lowercase().ends_with("ntdll.dll"));
        }

        fn handle_ntdll() -> *mut c_void {
            let name: Vec<u16> = "ntdll.dll".encode_utf16().chain(Some(0)).collect();
            // SAFETY: NUL-terminated name.
            unsafe { GetModuleHandleW(name.as_ptr()) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_copied_as_windows_does() {
        let mut out = [9u8; 6];
        assert_eq!(copy_name(b"abc", &mut out), (3, true));
        assert_eq!(&out[..4], b"abc\0");
        assert_eq!(copy_name(b"abcdef", &mut out), (6, false));
        assert_eq!(&out, b"abcde\0");
        assert_eq!(copy_name(b"abc", &mut []), (0, false));
    }

    #[test]
    fn a_folder_with_a_longer_name_is_not_the_profiles() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert!(inside(&w(r"C:\Mods\LIVE\mods\A.asi"), &w(r"C:\mods\live\")));
        assert!(!inside(&w(r"C:\mods\live2\A.asi"), &w(r"C:\mods\live\")));
        assert!(!inside(&w(r"C:\mods\live\"), &w(r"C:\mods\live\")));
    }
}
