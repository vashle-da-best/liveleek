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
    }

    static BRIDGE: OnceLock<Bridge> = OnceLock::new();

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

    /// Points `base`'s import entries for the two functions here; how many it had.
    ///
    /// # Safety
    /// `base` is a DLL the loader has mapped and bound, and `size` its mapped size.
    unsafe fn patch(base: *mut u8, size: usize, bridge: &Bridge) -> usize {
        const PE_AT: usize = 0x3C;
        const OPTIONAL: usize = 24;
        const IMPORTS: usize = OPTIONAL + 112 + 8;
        const DESCRIPTOR: usize = 20;
        // SAFETY: reads are kept inside the mapped image by `at`.
        let at = |offset: usize| (offset + 4 <= size).then(|| unsafe { (base.add(offset) as *const u32).read_unaligned() } as usize);
        let Some(pe) = at(PE_AT) else { return 0 };
        let Some(mut descriptor) = at(pe + IMPORTS).filter(|&d| d != 0) else { return 0 };
        let mut found = 0;
        while let Some(mut thunk) = at(descriptor + 16).filter(|&t| t != 0) {
            while thunk + 8 <= size {
                // SAFETY: inside the image, as checked.
                let entry = unsafe { base.add(thunk) } as *mut usize;
                // SAFETY: as above; the loader has filled it in.
                let bound = unsafe { entry.read_unaligned() };
                if bound == 0 {
                    break;
                }
                let ours = if bridge.real_w.contains(&bound) {
                    name_w as *const () as usize
                } else if bridge.real_a.contains(&bound) {
                    name_a as *const () as usize
                } else {
                    0
                };
                if ours != 0 {
                    let mut old = 0;
                    // SAFETY: one pointer of the DLL's import table, before any of its code runs.
                    unsafe {
                        if VirtualProtect(entry.cast(), 8, PAGE_READWRITE, &mut old) != 0 {
                            entry.write_unaligned(ours);
                            VirtualProtect(entry.cast(), 8, old, &mut old);
                            found += 1;
                        }
                    }
                }
                thunk += 8;
            }
            descriptor += DESCRIPTOR;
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
            if inside(std::slice::from_raw_parts(path.buffer, usize::from(path.length / 2)), &bridge.folder) {
                patch(dll.base, dll.size as usize, bridge);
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
        let find = |function: &std::ffi::CStr| -> Vec<usize> {
            ["kernel32.dll", "kernelbase.dll"]
                .iter()
                .map(|dll| handle(dll))
                .filter(|dll| !dll.is_null())
                // SAFETY: a loaded DLL and a NUL-terminated name.
                .filter_map(|dll| unsafe { GetProcAddress(dll, function.as_ptr().cast()) })
                .map(|f| f as usize)
                .collect()
        };
        let (real_w, real_a) = (find(c"GetModuleFileNameW"), find(c"GetModuleFileNameA"));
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
