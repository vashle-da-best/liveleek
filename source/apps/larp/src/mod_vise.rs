//! Lets VISE draw over the game while frame generation is on.
//!
//! VISE draws what its scripts ask for (`vise.ui`: the emote wheel, a mod's
//! own HUD and menus) onto the swap chain's picture at `Present`, by replacing
//! `Present` and `ExecuteCommandLists` in the tables all of the process shares.
//! Where it finds a frame generator it does not, and then draws nothing: the
//! scripts run, and what they show is not there. That is for Streamline, whose
//! frame generation turns itself off when those tables are changed (VODKA's).
//!
//! Ours is not Streamline's: the layer asks NGX itself, and shows every
//! picture, the generated ones too, with a plain `Present` of its own
//! (`larp_gpu::dlssfg`). Its hardware test
//! `dlss_generates_while_a_mod_holds_the_shared_tables` generates with both
//! replaced as VISE replaces them. So VISE is told so, by its own setting for
//! it: `frame_gen_compat = off` in `vise.ini` ("always patch them").
//!
//! - Only VISE's default (`auto`, or no such line) is changed, with a mark at
//!   the line's end. `safe` and `off` are the player's and stay.
//! - With the Streamline backend (`LARP_FG_BACKEND=streamline`, or picked for
//!   MFG Unlocker) VISE is right, and a line of ours goes back to `auto`.
//! - Only for a VISE that knows the setting: an older one takes the line for
//!   a mistake, and always draws.

use std::path::Path;

const CORE: &str = "vise_core.dll";
const INI: &str = "vise.ini";
const KEY: &str = "frame_gen_compat";
const MARK: &str = "# set by Liveleek: its frame generation works with this drawing";

/// What became of `vise.ini`.
#[derive(Debug, PartialEq, Eq)]
enum Change {
    /// The text it should have.
    Text(String),
    /// As it should be.
    None,
    /// The player's own choice (`safe` or `off`).
    Players(String),
}

/// `ini` with [`KEY`] at `off` (or, with Streamline, a line of ours at `auto`).
/// The last line of a key counts, in `[vise]` or before any section, as VISE
/// reads it; `#` and `;` start a comment.
fn change(ini: &str, streamline: bool) -> Change {
    let end = if ini.contains("\r\n") { "\r\n" } else { "\n" };
    let wanted = if streamline { "auto" } else { "off" };
    let ours = || format!("{KEY} = {wanted}  {MARK}");
    let mut lines: Vec<String> = ini.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned()).collect();
    let mut inside = true;
    let mut header = None;
    let mut found = None;
    for (i, line) in lines.iter().enumerate() {
        let read = line.trim_start_matches('\u{feff}').split(['#', ';']).next().unwrap_or("").trim();
        if let Some(name) = read.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            inside = name.trim().eq_ignore_ascii_case("vise");
            if inside && header.is_none() {
                header = Some(i);
            }
        } else if inside
            && let Some((key, value)) = read.split_once('=')
            && key.trim().eq_ignore_ascii_case(KEY)
        {
            found = Some((i, value.trim().to_ascii_lowercase(), line.contains(MARK)));
        }
    }
    match found {
        Some((_, value, true)) if value == wanted => return Change::None,
        Some((_, value, false)) if value == "safe" || value == "off" => return Change::Players(value),
        // VISE's default, and VISE is right to use it.
        Some((_, _, false)) | None if streamline => return Change::None,
        Some((i, ..)) => lines[i] = ours(),
        None => match header {
            Some(i) => lines.insert(i + 1, ours()),
            // Before any section is `[vise]` too; a section of its own at the
            // end says so whatever other sections there are.
            None => {
                if lines.last().is_some_and(|l| l.is_empty()) {
                    lines.pop();
                }
                lines.extend(["[vise]".to_owned(), ours(), String::new()]);
            }
        },
    }
    Change::Text(lines.join(end))
}

/// Sets `vise.ini` in `dir`, the folder of `larp.exe` as VISE sees it, before
/// VISE reads it. Nothing without a VISE that knows the setting there.
pub fn prepare(dir: &Path, streamline: bool) {
    let Ok(core) = std::fs::read(dir.join(CORE)) else { return };
    if !core.windows(KEY.len()).any(|w| w == KEY.as_bytes()) {
        return;
    }
    let path = dir.join(INI);
    let ini = match std::fs::read(&path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                tracing::warn!(path = %path.display(), "mods: vise.ini is not UTF-8 text; it is left as it is");
                return;
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "mods: vise.ini could not be read");
            return;
        }
    };
    match change(&ini, streamline) {
        Change::None => {}
        Change::Players(value) => {
            tracing::info!("mods: vise.ini says {KEY} = {value}: left as it is");
            if value == "safe" {
                eprintln!("mods: vise.ini says {KEY} = safe, so VISE's scripts draw nothing while frame generation is there.");
            }
        }
        Change::Text(text) => {
            // Put in its place whole: VISE never reads half of it, and a file
            // that is a link to another is replaced, not written through.
            let new = dir.join("vise.ini.new");
            let done = std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, &path));
            match done {
                Ok(()) => tracing::info!(
                    path = %path.display(),
                    streamline,
                    "mods: VISE is told whether it may draw over the game with frame generation ({KEY} in vise.ini)"
                ),
                Err(error) => {
                    let _ = std::fs::remove_file(&new);
                    tracing::warn!(path = %path.display(), %error, "mods: vise.ini was not changed; VISE's scripts draw nothing with frame generation");
                }
            }
        }
    }
}

/// [`prepare`] for the folder VISE takes for the program's: the mod
/// profile's, else that of `larp.exe`.
pub fn at_start(streamline: bool) {
    if std::env::var("LARP_NO_MODS").is_ok_and(|v| v.trim() == "1") {
        return;
    }
    if let Some(dir) = crate::mod_profile::dir() {
        prepare(dir, streamline);
    } else if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        prepare(dir, streamline);
    }
}

/// Before the profile's proxies load: VISE is one, and reads its settings then.
/// (What MFG Unlocker picks is known only later: `mods::load_all`.)
pub fn before_proxies() {
    let backend = std::env::var("LARP_FG_BACKEND").unwrap_or_default().trim().to_ascii_lowercase();
    at_start(matches!(backend.as_str(), "streamline" | "sl"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(ini: &str, streamline: bool) -> String {
        match change(ini, streamline) {
            Change::Text(text) => text,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn vises_default_becomes_off_and_the_rest_stays() {
        let ini = "[vise]\ntick_hz = 60\n# Optional\nhide_cursor = false\n";
        let set = text(ini, false);
        assert_eq!(set, format!("[vise]\nframe_gen_compat = off  {MARK}\ntick_hz = 60\n# Optional\nhide_cursor = false\n"));
        // Once is enough.
        assert_eq!(change(&set, false), Change::None);
        // An `auto` written out is the default too; line ends are kept.
        assert_eq!(
            text("[vise]\r\nFrame_Gen_Compat=Auto ; note\r\nx=1\r\n", false),
            format!("[vise]\r\nframe_gen_compat = off  {MARK}\r\nx=1\r\n")
        );
    }

    #[test]
    fn the_players_choice_stays() {
        for value in ["safe", "off"] {
            let ini = format!("[vise]\nframe_gen_compat = {value}\n");
            assert_eq!(change(&ini, false), Change::Players(value.to_owned()));
            assert_eq!(change(&ini, true), Change::Players(value.to_owned()));
        }
        // The last line counts, and one in another section or a comment does not.
        assert_eq!(change("frame_gen_compat = auto\nframe_gen_compat = safe\n", false), Change::Players("safe".into()));
        assert!(matches!(change("[vise]\n#frame_gen_compat = safe\n[luau]\nframe_gen_compat = safe\n", false), Change::Text(_)));
    }

    #[test]
    fn streamline_gets_vises_own_choice_back() {
        assert_eq!(change("[vise]\ntick_hz = 60\n", true), Change::None);
        let ours = text("[vise]\ntick_hz = 60\n", false);
        let back = text(&ours, true);
        assert_eq!(back, format!("[vise]\nframe_gen_compat = auto  {MARK}\ntick_hz = 60\n"));
        assert_eq!(change(&back, true), Change::None);
        assert_eq!(text(&back, false), ours);
    }

    #[test]
    fn an_ini_without_the_section_or_no_ini_gets_one() {
        assert_eq!(text("", false), format!("[vise]\nframe_gen_compat = off  {MARK}\n"));
        assert_eq!(
            text("[luau]\nmax_scripts = 4\n", false),
            format!("[luau]\nmax_scripts = 4\n[vise]\nframe_gen_compat = off  {MARK}\n")
        );
    }

    #[test]
    fn only_a_vise_that_knows_the_setting_is_told() {
        let dir = std::env::temp_dir().join(format!("larp-mod-vise-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        prepare(&dir, false);
        assert!(!dir.join(INI).exists());
        std::fs::write(dir.join(CORE), b"an older core").unwrap();
        std::fs::write(dir.join(INI), "[vise]\n").unwrap();
        prepare(&dir, false);
        assert_eq!(std::fs::read_to_string(dir.join(INI)).unwrap(), "[vise]\n");
        std::fs::write(dir.join(CORE), b"..frame_gen_compat..").unwrap();
        prepare(&dir, false);
        let set = std::fs::read_to_string(dir.join(INI)).unwrap();
        let left = dir.join("vise.ini.new").exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(set, format!("[vise]\nframe_gen_compat = off  {MARK}\n"));
        assert!(!left);
    }
}
