//! A mod profile's own folder (`LARP_MOD_PROFILE=<absolute folder>`).
//!
//! The launcher lays out one folder for each mod profile, as a mod expects to
//! see the folder of `larp.exe`: proxy DLLs, VISE with its `plugins\` and
//! `scripts\`, ReShade with its add-ons, and `mods\`. Nothing is put beside
//! `larp.exe` itself. With a profile named:
//!
//! - its proxy DLLs ([`PROXIES`]) are loaded by full path at the start of
//!   `main`, before anything uses the DLL they stand in for ([`load_proxies`]).
//!   `larp.exe` delay-loads those DLLs (`build.rs`), so its own calls go to the
//!   proxy as they would to one beside the program;
//! - the folder joins the DLL search order, for what the mods load by name;
//! - its DLLs are told that the program is in that folder (`mod_bridge`), so
//!   what they look for beside it is found there;
//! - `mods::load_mods` loads the profile's `mods\` and none of the shared mod
//!   folders, so a file left in one of those is not in every profile;
//! - `load-report.json` in the folder says what became of each file. It is
//!   written before and after every load: a mod that ends the process while it
//!   loads is the one still marked `loading`.
//!
//! `LARP_NO_MODS=1` turns the profile off with the rest. Without a profile
//! nothing here runs.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// DLLs a profile may stand in for, in the order they load: `dxgi.dll` first,
/// so a ReShade there sees the first factory made.
const PROXIES: &[&str] = &[
    "dxgi.dll",
    "d3d12.dll",
    "d3d11.dll",
    "version.dll",
    "winmm.dll",
    "dinput8.dll",
    "dsound.dll",
    "winhttp.dll",
    "wininet.dll",
    "hid.dll",
    "xinput1_4.dll",
    "xinput1_3.dll",
    "xinput9_1_0.dll",
];

/// The report's file name in the profile's folder.
const REPORT: &str = "load-report.json";

/// `value` as a profile's folder: an absolute path to a folder that exists.
fn folder(value: Option<PathBuf>, disabled: bool) -> Result<Option<PathBuf>, String> {
    let Some(path) = value.filter(|p| !p.as_os_str().is_empty()) else { return Ok(None) };
    if disabled {
        return Ok(None);
    }
    if !path.is_absolute() {
        return Err(format!("LARP_MOD_PROFILE must be an absolute path: {} ignored", path.display()));
    }
    if !path.is_dir() {
        return Err(format!("LARP_MOD_PROFILE: no such folder: {} ignored", path.display()));
    }
    Ok(Some(path))
}

/// The profile's folder, read once.
pub fn dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        // A benchmark run's flight hook, laid out as a profile; the player's
        // own mods are off then (`LARP_NO_MODS=1`).
        if let Some(hook) = crate::benchmark::hook_folder() {
            return Some(hook.to_owned());
        }
        let disabled = std::env::var("LARP_NO_MODS").is_ok_and(|v| v.trim() == "1");
        folder(std::env::var_os("LARP_MOD_PROFILE").map(PathBuf::from), disabled).unwrap_or_else(|why| {
            tracing::warn!("{why}");
            eprintln!("mods: {why}.");
            None
        })
    })
    .as_deref()
}

/// The proxy DLLs in `dir`, in [`PROXIES`]' order.
fn proxies(dir: &Path) -> Vec<PathBuf> {
    PROXIES.iter().map(|name| dir.join(name)).filter(|p| p.is_file()).collect()
}

/// What became of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Loading,
    Loaded,
    /// The Windows error of the load.
    Failed(u32),
    /// Left to a plugin host, by its file name.
    Host(String),
}

/// The profile's load report: files in load order.
struct Report {
    dir: PathBuf,
    files: Vec<(String, State)>,
}

fn json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Report {
    fn new(dir: &Path) -> Self {
        Self { dir: dir.to_owned(), files: Vec::new() }
    }

    /// Sets the state of `path`, named as it is under the profile's folder
    /// (by its file name when it is not under it).
    fn set(&mut self, path: &Path, state: State) {
        let name = path
            .strip_prefix(&self.dir)
            .ok()
            .or_else(|| path.file_name().map(Path::new))
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        match self.files.iter_mut().find(|(n, _)| *n == name) {
            Some((_, old)) => *old = state,
            None => self.files.push((name, state)),
        }
    }

    fn text(&self, done: bool) -> String {
        let files: Vec<String> = self
            .files
            .iter()
            .map(|(name, state)| {
                let state = match state {
                    State::Loading => "\"state\":\"loading\"".to_owned(),
                    State::Loaded => "\"state\":\"loaded\"".to_owned(),
                    State::Failed(code) => format!("\"state\":\"failed\",\"error\":{code}"),
                    State::Host(host) => format!("\"state\":\"host\",\"host\":{}", json(host)),
                };
                format!("{{\"file\":{},{state}}}", json(name))
            })
            .collect();
        format!("{{\"done\":{done},\"files\":[{}]}}\n", files.join(","))
    }

    fn write(&self, done: bool) {
        if let Err(error) = std::fs::write(self.dir.join(REPORT), self.text(done)) {
            tracing::warn!(%error, "mods: the profile's load report was not written");
        }
    }
}

static NOTES: Mutex<Option<Report>> = Mutex::new(None);

/// Notes `state` for `path` in the profile's report; nothing without a profile.
pub fn note(path: &Path, state: State) {
    let Some(dir) = dir() else { return };
    let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    let report = notes.get_or_insert_with(|| Report::new(dir));
    report.set(path, state);
    report.write(false);
}

/// Every mod file has been handled: the report is complete.
pub fn finish() {
    let Some(dir) = dir() else { return };
    let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    notes.get_or_insert_with(|| Report::new(dir)).write(true);
}

/// Loads `path` for the profile: the DLLs it imports are looked for beside it,
/// beside `larp.exe`, in the profile's folder and in Windows' own; then, for one
/// that needs the plain search (`PATH`), as every other mod is loaded.
#[cfg(windows)]
pub fn load(path: &Path) -> Result<(), u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
    };
    const ERROR_MOD_NOT_FOUND: u32 = 126;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    note(path, State::Loading);
    // SAFETY: NUL-terminated UTF-16 path; the reserved handle is null.
    let module = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    };
    if !module.is_null() {
        return Ok(());
    }
    // SAFETY: no arguments.
    let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    if error == ERROR_MOD_NOT_FOUND { crate::mods::load_library(path) } else { Err(error) }
}

#[cfg(not(windows))]
pub fn load(_path: &Path) -> Result<(), u32> {
    Err(0)
}

/// Windows' own DLL of a proxy's name, if it has one.
#[cfg(windows)]
fn system_copy(name: &std::ffi::OsStr) -> Option<PathBuf> {
    let own = PathBuf::from(std::env::var_os("SystemRoot")?).join("System32").join(name);
    own.is_file().then_some(own)
}

/// Puts the profile's folder in the DLL search order and loads its proxies.
/// Called right after the main module took its `LARP_HOST_NAME`, before the
/// graphics driver is asked anything.
#[cfg(windows)]
pub fn load_proxies() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{AddDllDirectory, GetModuleHandleW, LoadLibraryW, SetDllDirectoryW};

    let Some(dir) = dir() else { return };
    let wide = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain(Some(0)).collect() };
    let folder = wide(dir.as_os_str());
    // SAFETY: NUL-terminated UTF-16 paths.
    unsafe {
        // For a name looked up with the default search, and with the search flags `load` uses.
        SetDllDirectoryW(folder.as_ptr());
        AddDllDirectory(folder.as_ptr());
    }
    tracing::info!(folder = %dir.display(), "mods: this profile's folder is used; the shared mod folders are not");
    println!("mods           profile folder {}", dir.display());
    larp_hle::mod_menu_hub::scan_profile(dir);
    let program = crate::host_name::configured().unwrap_or_else(|| "larp.exe".to_owned());
    if !crate::mod_bridge::install(dir, &program) {
        tracing::warn!("mods: the profile's mods see the program's real folder");
        eprintln!("mods: Windows gave no notice of loaded DLLs; mods that look beside the program may miss their files.");
    }
    for path in proxies(dir) {
        let name = path.file_name().unwrap_or_default().to_owned();
        let shown = name.to_string_lossy().into_owned();
        // SAFETY: NUL-terminated name.
        let early = !unsafe { GetModuleHandleW(wide(&name).as_ptr()) }.is_null();
        match load(&path) {
            Ok(()) => {
                note(&path, State::Loaded);
                tracing::info!(path = %path.display(), "mods: the profile's {shown} is loaded");
                eprintln!("Mod proxy {shown} loaded ({}).", path.display());
                if early {
                    // Calls bound by name may already go to the other copy.
                    tracing::warn!("mods: another {shown} was in the process before the profile's");
                    eprintln!("mods: another {shown} was loaded before the profile's; it may not take effect.");
                }
            }
            Err(code) => {
                note(&path, State::Failed(code));
                tracing::warn!(path = %path.display(), error = code, "mods: the profile's {shown} failed to load");
                eprintln!("Mod proxy {shown} did not load (Windows error {code}): running without it.");
                // A later call by name would find the same file first and end the game (virus
                // protection keeping VISE's xinput1_4.dll): with Windows' own copy loaded it finds that.
                if let Some(own) = system_copy(&name) {
                    // SAFETY: NUL-terminated path to a DLL of Windows'.
                    let found = !unsafe { LoadLibraryW(wide(own.as_os_str()).as_ptr()) }.is_null();
                    tracing::info!(path = %own.display(), found, "mods: Windows' own {shown} in its place");
                }
            }
        }
    }
}

#[cfg(not(windows))]
pub fn load_proxies() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("larp-mod-profile-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_an_absolute_folder_that_exists_is_a_profile() {
        let dir = temp("folder");
        assert_eq!(folder(None, false), Ok(None));
        assert_eq!(folder(Some(PathBuf::new()), false), Ok(None));
        assert_eq!(folder(Some(dir.clone()), false), Ok(Some(dir.clone())));
        // The mods switch turns it off, whatever it names.
        assert_eq!(folder(Some(dir.clone()), true), Ok(None));
        assert!(folder(Some("mods/run".into()), false).is_err());
        assert!(folder(Some(dir.join("missing")), false).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn proxies_load_in_a_fixed_order_and_other_dlls_are_not_proxies() {
        let dir = temp("proxies");
        for name in ["xinput1_4.dll", "dxgi.dll", "vise_core.dll", "winmm.dll"] {
            std::fs::write(dir.join(name), []).unwrap();
        }
        let found: Vec<String> =
            proxies(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(found, ["dxgi.dll", "winmm.dll", "xinput1_4.dll"]);
    }

    #[test]
    fn the_report_names_the_file_being_loaded_until_it_is_done() {
        let dir = Path::new(r"C:\Liveleek\mods\live\main");
        let mut report = Report::new(dir);
        report.set(&dir.join("dxgi.dll"), State::Loading);
        report.set(&dir.join("dxgi.dll"), State::Loaded);
        report.set(&dir.join(r"mods\Broken.dll"), State::Failed(126));
        report.set(&dir.join(r"mods\Menu.asi"), State::Host("ViceHook.dll".into()));
        report.set(&dir.join("mods\\Odd \"name\".dll"), State::Loading);
        assert_eq!(
            report.text(false),
            "{\"done\":false,\"files\":[{\"file\":\"dxgi.dll\",\"state\":\"loaded\"},\
             {\"file\":\"mods/Broken.dll\",\"state\":\"failed\",\"error\":126},\
             {\"file\":\"mods/Menu.asi\",\"state\":\"host\",\"host\":\"ViceHook.dll\"},\
             {\"file\":\"mods/Odd \\\"name\\\".dll\",\"state\":\"loading\"}]}\n"
        );
        assert!(report.text(true).starts_with("{\"done\":true,"));
    }
}
