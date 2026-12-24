//! What is remembered from one start to the next: that NGX was ready, and
//! with which setup (`super::begin`).
//!
//! While NGX is readied beside the title, the title may be answered DLSS
//! before NGX has settled. Should NGX then fail, the title's frame reset has
//! to take the answer back, seconds after its start; in the one run that did
//! so (22 December 2026, `LARP_DLSS_INIT=thread-fail`) the title died inside
//! that reset. So the title is answered beforehand only where the same setup
//! made NGX ready at the last start that tried. Everywhere else its question
//! waits for NGX, and a failure is known before the title is told anything.
//!
//! The file is taken away before NGX is initialised and written again once
//! NGX has settled as ready. A start that fails, hangs or dies in between
//! leaves none, and the next one waits: never two bad starts in a row. A
//! failure takes it away once more: it may be there again, from another game
//! started beside this one, or still, where it could not be taken away before.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The file in the layer's cache (`<cache>/ngx`): the setup's lines, then a
/// line with their hash.
const FILE: &str = "ngx-ready-v1.txt";
const CHECK: &str = "check ";
const ADAPTER: &str = "adapter ";
/// The model every use of DLSS needs.
const MODEL: &str = "nvngx_dlss.dll";

/// The setup NGX is about to be readied with: what a changed driver, card,
/// core or model changes. Err: what of it cannot be read.
pub(super) fn setup_now(host: &crate::host::Host, core: &str, model: Option<&str>) -> Result<String, String> {
    let program = std::env::current_exe().map_err(|e| format!("the program's folder cannot be read ({e})"))?;
    let program = program.parent().ok_or("the program's folder cannot be read")?;
    // (None under Wine too, where the version read is not the driver's.)
    let driver = host.nvidia_driver_version();
    let adapter = host.windows_identity().map(|identity| identity.adapter);
    setup_of(driver, adapter, Path::new(core), program, model.map(Path::new))
}

/// [`setup_now`] of these parts: a line for each. NGX looks for its models
/// in the program's folder first, then in the model folder.
fn setup_of(
    driver: Option<u32>,
    adapter: Option<[u8; 32]>,
    core: &Path,
    program: &Path,
    model: Option<&Path>,
) -> Result<String, String> {
    let driver = driver.ok_or("the NVIDIA driver's version cannot be read")?;
    let adapter = adapter.ok_or("the graphics card cannot be identified")?;
    let mut text = String::new();
    let _ = writeln!(text, "driver {driver}");
    let _ = writeln!(text, "{ADAPTER}{}", blake3::Hash::from_bytes(adapter));
    let _ = writeln!(text, "core {}", file_line(core)?);
    let mut found = false;
    for folder in [Some(program), model].into_iter().flatten() {
        let _ = writeln!(text, "models in {folder:?}");
        let unread = |e: io::Error| format!("{} cannot be read ({e})", folder.display());
        let mut files = Vec::new();
        for entry in std::fs::read_dir(folder).map_err(unread)? {
            let path = entry.map_err(unread)?.path();
            if let Some(name) = path.file_name().and_then(OsStr::to_str).map(str::to_ascii_lowercase)
                && name.starts_with("nvngx")
                && name.ends_with(".dll")
            {
                found |= name == MODEL;
                files.push(path);
            }
        }
        files.sort_unstable();
        for path in files {
            let _ = writeln!(text, "model {}", file_line(&path)?);
        }
    }
    if found { Ok(text) } else { Err(format!("no {MODEL} in the program's folder or the model folder")) }
}

/// A file by its path, size and time.
fn file_line(path: &Path) -> Result<String, String> {
    let unread = |e: &dyn std::fmt::Display| format!("{} cannot be read ({e})", path.display());
    let about = std::fs::metadata(path).map_err(|e| unread(&e))?;
    let written = about.modified().map_err(|e| unread(&e))?.duration_since(UNIX_EPOCH).map_err(|e| unread(&e))?;
    Ok(format!("{path:?} size {} time {}", about.len(), written.as_nanos()))
}

/// One start's try at making NGX ready ([`attempt`]): what is written once
/// it worked ([`Attempt::settled`]).
#[derive(Clone)]
pub(super) struct Attempt {
    /// The file; None where there is no cache.
    path: Option<PathBuf>,
    /// None where some of the setup could not be read.
    setup: Option<String>,
}

/// NGX is about to be readied with `setup`: whether the last start that
/// tried made it ready with the same one (Err: why that is not known), and
/// the file is taken away until this one has ([`Attempt::settled`]). `dir`:
/// the folder it is kept in, None where there is no cache.
pub(super) fn attempt(dir: Option<&Path>, setup: Result<String, String>) -> (Attempt, Result<(), String>) {
    let Some(path) = dir.map(|dir| dir.join(FILE)) else {
        return (Attempt { path: None, setup: None }, Err("there is no cache folder to remember an earlier start in".to_owned()));
    };
    let same = setup.as_ref().map_err(String::clone).and_then(|setup| same_as_last(&path, setup));
    // Whatever was found: a file that stays would vouch for the next start
    // too, however this one ends, so one that cannot be taken away vouches
    // for nothing.
    let same = match take_away(&path) {
        Err(e) => Err(format!("{} cannot be taken away for this start ({e})", path.display())),
        Ok(()) => same,
    };
    (Attempt { path: Some(path), setup: setup.ok() }, same)
}

impl Attempt {
    /// NGX has settled. Ready: the next start with this setup may go by it.
    /// Failed: the next start waits, whatever is there by now.
    pub(super) fn settled(self, ready: bool) {
        let Some(path) = self.path else { return };
        if !ready {
            if let Err(e) = take_away(&path) {
                tracing::warn!(
                    "DLSS: {} cannot be taken away ({e}): the next start may answer the title before NGX has settled, \
                     though NGX failed in this one",
                    path.display()
                );
            }
            return;
        }
        let Some(setup) = self.setup else { return };
        if let Err(e) = write_whole(&path, &with_check(&setup)) {
            tracing::warn!(
                "DLSS: {} not written ({e}): the next start does not know that NGX was ready, and the title waits for it",
                path.display()
            );
        }
    }
}

fn with_check(setup: &str) -> String {
    format!("{setup}{CHECK}{}\n", blake3::hash(setup.as_bytes()))
}

/// The file at `path` is whole and has this setup; Err: why not.
fn same_as_last(path: &Path, setup: &str) -> Result<(), String> {
    let text = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).unwrap_or_default(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err("no earlier start is remembered that made NGX ready, or the last one that tried did not".into());
        }
        Err(e) => return Err(format!("{} cannot be read ({e})", path.display())),
    };
    if text == with_check(setup) {
        return Ok(());
    }
    let last = text.rfind(CHECK).map_or("", |at| &text[..at]);
    if last.is_empty() || text != with_check(last) {
        return Err(format!("{} is damaged", path.display()));
    }
    // The first line that differs says what changed.
    let (mut then, mut now) = (last.lines(), setup.lines());
    loop {
        match (then.next(), now.next()) {
            (None, None) => return Err("the setup changed since NGX was last ready".to_owned()),
            (was, is) if was == is => {}
            // (The card's hash is the same from boot to boot, so it names
            // this PC: it stays in the cache and is not for the log.)
            (_, Some(is)) if is.starts_with(ADAPTER) => {
                return Err("the setup changed since NGX was last ready: another graphics card".to_owned());
            }
            (was, is) => {
                let (was, is) = (was.unwrap_or("nothing"), is.unwrap_or("nothing"));
                return Err(format!("the setup changed since NGX was last ready: {is}, was {was}"));
            }
        }
    }
}

/// Takes the file away, emptied on the disk first: a PC that goes down in
/// NGX's init may bring a deleted file back, but then an empty one.
fn take_away(path: &Path) -> io::Result<()> {
    let file = match std::fs::File::options().write(true).open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        file => file?,
    };
    file.set_len(0)?;
    file.sync_all()?;
    drop(file);
    std::fs::remove_file(path)
}

/// Written under a temporary name beside `path` and renamed over it when
/// whole (as `pipeline::manifest` writes its file).
fn write_whole(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_file_name(format!("{FILE}.{}.tmp", std::process::id()));
    let written = std::fs::File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_data()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of the test's own, gone when it ends.
    struct Folder(PathBuf);

    impl Folder {
        fn new(tag: &str) -> Self {
            let nonce = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
            let dir = std::env::temp_dir().join(format!("larp-ngx-{tag}-{}-{nonce}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join(FILE)
        }

        /// A start with this setup: whether it is known. `ready`: how NGX
        /// then settles.
        fn start(&self, setup: &str, ready: bool) -> Result<(), String> {
            let (attempt, same) = attempt(Some(&self.0), Ok(setup.to_owned()));
            // While NGX is being readied nothing vouches for it.
            assert!(!self.file().exists());
            attempt.settled(ready);
            assert_eq!(self.file().exists(), ready);
            same
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const SETUP: &str = "driver 61664\nadapter aa\n";

    #[test]
    fn a_setup_is_known_only_after_a_start_that_made_ngx_ready() {
        let folder = Folder::new("life");
        assert!(folder.start(SETUP, true).unwrap_err().contains("no earlier start"));
        assert_eq!(folder.start(SETUP, true), Ok(()));
        assert_eq!(folder.start(SETUP, true), Ok(()));
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1, "no temporary file left");
    }

    #[test]
    fn a_start_that_failed_or_died_is_never_followed_by_another_that_counts_on_ngx() {
        let folder = Folder::new("failed");
        let _ = folder.start(SETUP, true);
        // Counted on, and failed.
        assert_eq!(folder.start(SETUP, false), Ok(()));
        assert!(folder.start(SETUP, true).is_err());
        // Counted on, and the process ended before NGX settled.
        assert_eq!(attempt(Some(&folder.0), Ok(SETUP.to_owned())).1, Ok(()));
        assert!(folder.start(SETUP, false).is_err());
        assert!(folder.start(SETUP, true).is_err());
        assert_eq!(folder.start(SETUP, true), Ok(()));
    }

    #[test]
    fn a_failure_takes_away_what_another_game_started_beside_it_wrote() {
        let folder = Folder::new("two");
        let _ = folder.start(SETUP, true);
        let (first, known) = attempt(Some(&folder.0), Ok(SETUP.to_owned()));
        assert_eq!(known, Ok(()));
        // The second finds nothing while the first is still at it.
        let (second, known) = attempt(Some(&folder.0), Ok(SETUP.to_owned()));
        assert!(known.is_err());
        first.settled(true);
        assert!(folder.file().exists());
        second.settled(false);
        assert!(folder.start(SETUP, true).is_err(), "the last one that settled failed");
    }

    #[test]
    fn a_failure_takes_away_a_file_that_was_held_when_it_began() {
        use std::os::windows::fs::OpenOptionsExt as _;
        for setup in [Ok(SETUP.to_owned()), Err("the driver cannot be read".to_owned())] {
            let folder = Folder::new("held");
            std::fs::write(folder.file(), with_check(SETUP)).unwrap();
            // As a scanner may hold it: others may read it, nothing else.
            const FILE_SHARE_READ: u32 = 1;
            let held = std::fs::File::options().read(true).share_mode(FILE_SHARE_READ).open(folder.file()).unwrap();
            let (attempt, known) = attempt(Some(&folder.0), setup);
            assert!(known.unwrap_err().contains("cannot be taken away"));
            drop(held);
            attempt.settled(false);
            assert!(folder.start(SETUP, true).is_err(), "NGX failed at the last start");
        }
    }

    #[test]
    fn a_changed_setup_is_not_known_and_the_reason_names_the_change() {
        let folder = Folder::new("stale");
        let _ = folder.start(SETUP, true);
        let newer = "driver 61700\nadapter aa\n";
        let why = folder.start(newer, true).unwrap_err();
        assert!(why.ends_with("driver 61700, was driver 61664"), "{why}");
        // A line more, and a line less.
        let why = folder.start(&format!("{newer}model x\n"), true).unwrap_err();
        assert!(why.ends_with("model x, was nothing"), "{why}");
        let why = folder.start(newer, true).unwrap_err();
        assert!(why.ends_with("nothing, was model x"), "{why}");
        // Another card is said without its hash.
        let why = folder.start("driver 61700\nadapter bb\n", true).unwrap_err();
        assert!(why.ends_with("another graphics card") && !why.contains("bb"), "{why}");
        // What could not be read is not known, and leaves nothing behind.
        let (unread, same) = attempt(Some(&folder.0), Err("the driver cannot be read".to_owned()));
        assert_eq!(same, Err("the driver cannot be read".to_owned()));
        assert!(!folder.file().exists());
        unread.settled(true);
        assert!(!folder.file().exists());
    }

    #[test]
    fn a_damaged_file_is_not_known() {
        let folder = Folder::new("damaged");
        let whole = with_check(SETUP);
        let mut flipped = whole.clone().into_bytes();
        flipped[8] ^= 1;
        let damaged: [&[u8]; 6] =
            [b"", b"\xFF\xFE\0", SETUP.as_bytes(), &whole.as_bytes()[..whole.len() - 2], &flipped, b"check \n"];
        for bytes in damaged {
            std::fs::write(folder.file(), bytes).unwrap();
            let why = folder.start(SETUP, false).unwrap_err();
            assert!(why.ends_with("is damaged"), "{bytes:?}: {why}");
        }
    }

    #[test]
    fn a_file_that_cannot_be_taken_away_and_a_missing_cache_are_not_known() {
        let folder = Folder::new("fixed");
        std::fs::write(folder.file(), with_check(SETUP)).unwrap();
        let set = |fixed: bool| {
            let mut may = std::fs::metadata(folder.file()).unwrap().permissions();
            may.set_readonly(fixed);
            std::fs::set_permissions(folder.file(), may).unwrap();
        };
        set(true);
        let (_, same) = attempt(Some(&folder.0), Ok(SETUP.to_owned()));
        set(false);
        assert!(same.unwrap_err().contains("cannot be taken away"));
        // No folder: nothing known and nothing written.
        let (nowhere, same) = attempt(None, Ok(SETUP.to_owned()));
        assert!(same.unwrap_err().contains("no cache folder"));
        nowhere.settled(true);
        // A folder that is gone: not known, and nothing that stops a start.
        let (gone, same) = attempt(Some(&folder.0.join("gone")), Ok(SETUP.to_owned()));
        assert!(same.is_err());
        gone.settled(true);
    }

    #[test]
    fn the_setup_changes_with_the_driver_the_card_and_every_dlss_file() {
        let folder = Folder::new("setup");
        let (program, model) = (folder.0.join("bin"), folder.0.join("dlss"));
        let core = folder.0.join("_nvngx.dll");
        for dir in [&program, &model] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(&core, "core").unwrap();
        let now = |driver, adapter| setup_of(driver, adapter, &core, &program, Some(&model));
        let (driver, card) = (Some(61664), Some([1; 32]));
        assert!(now(driver, card).unwrap_err().contains(MODEL));
        std::fs::write(model.join("NVNGX_dlss.dll"), "model").unwrap();
        let first = now(driver, card).unwrap();
        assert_eq!(now(driver, card).unwrap(), first);
        // Files that are not NGX's do not count.
        std::fs::write(model.join("readme.txt"), "x").unwrap();
        std::fs::write(program.join("larp.exe"), "x").unwrap();
        assert_eq!(now(driver, card).unwrap(), first);
        assert_ne!(now(Some(61700), card).unwrap(), first);
        assert_ne!(now(driver, Some([2; 32])).unwrap(), first);
        // A file more, in either folder; another size; another time.
        std::fs::write(program.join("nvngx_dlssd.dll"), "rr").unwrap();
        let more = now(driver, card).unwrap();
        assert_ne!(more, first);
        std::fs::write(model.join("NVNGX_dlss.dll"), "model 2").unwrap();
        let sized = now(driver, card).unwrap();
        assert_ne!(sized, more);
        let file = std::fs::File::options().write(true).open(model.join("NVNGX_dlss.dll")).unwrap();
        file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)).unwrap();
        drop(file);
        assert_ne!(now(driver, card).unwrap(), sized);
        // What cannot be read is said, not left out.
        assert!(now(None, card).unwrap_err().contains("driver"));
        assert!(now(driver, None).unwrap_err().contains("card"));
        assert!(setup_of(driver, card, &folder.0.join("none.dll"), &program, Some(&model)).is_err());
        assert!(setup_of(driver, card, &core, &program, Some(&folder.0.join("none"))).is_err());
    }
}
