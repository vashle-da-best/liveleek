//! Keys that a mod wants held and Liveleek's keyboard layout gives a button too.
//!
//! VI Emotes opens its wheel while a key is held (`B` unless its settings say
//! otherwise) and resets everything when the pad's X is pressed with the wheel
//! open. Our default layout has X on the same `B`, and the mod reads the pad the
//! title gets: the wheel closed the moment it opened. So while that mod is in
//! the profile, its key still presses its button at once, but only for
//! [`TAP_MS`], which ends before the wheel opens (after 180 ms).
//!
//! `LARP_MOD_HOLD_KEYS=off` leaves the keys as they are.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

/// How long such a key counts as pressed for the title.
const TAP_MS: u128 = 120;
/// How often the mod's settings are looked at for another key.
const LOOK_EVERY_MS: u128 = 2000;

struct Hold {
    /// The mod's settings file.
    settings: PathBuf,
    changed: Option<SystemTime>,
    looked: Option<Instant>,
    /// The key it holds the wheel open with.
    key: Option<u8>,
    since: Option<Instant>,
}

static HOLD: Mutex<Option<Hold>> = Mutex::new(None);

/// The profile's folder, before its mods load.
pub(crate) fn scan_profile(dir: &Path) {
    let off = std::env::var("LARP_MOD_HOLD_KEYS").is_ok_and(|v| matches!(v.trim(), "0" | "off"));
    if off || !dir.join("scripts/vi_emotes.luau").is_file() {
        return;
    }
    let settings = dir.join("scripts/.data/vi_emotes.json");
    *HOLD.lock().unwrap_or_else(|e| e.into_inner()) = Some(Hold { settings, changed: None, looked: None, key: Some(b'B'), since: None });
}

/// The `wheel_key` of the mod's settings: `B` when they do not say, none for a name not known here.
fn wheel_key(settings: &str) -> Option<u8> {
    let Some((_, rest)) = settings.split_once("\"wheel_key\"") else { return Some(b'B') };
    crate::modules::gameinput::key_code(rest.split('"').nth(1)?)
}

impl Hold {
    fn look(&mut self, now: Instant) {
        if self.looked.is_some_and(|at| now.duration_since(at).as_millis() < LOOK_EVERY_MS) {
            return;
        }
        self.looked = Some(now);
        let changed = std::fs::metadata(&self.settings).and_then(|m| m.modified()).ok();
        if changed.is_some() && changed != self.changed {
            self.changed = changed;
            if let Ok(text) = std::fs::read_to_string(&self.settings) {
                self.key = wheel_key(&text);
            }
        }
    }

    /// Whether `held` keys lose the mod's key now.
    fn takes(&mut self, held: impl Fn(u8) -> bool, now: Instant) -> Option<u8> {
        let key = self.key?;
        if !held(key) {
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert(now);
        (now.duration_since(since).as_millis() >= TAP_MS).then_some(key)
    }
}

/// The key the title is not to see as held any longer, of those `held` now.
pub(crate) fn taken(held: impl Fn(u8) -> bool) -> Option<u8> {
    let mut hold = HOLD.lock().unwrap_or_else(|e| e.into_inner());
    let hold = hold.as_mut()?;
    let now = Instant::now();
    hold.look(now);
    hold.takes(held, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_key_is_the_mods_own() {
        assert_eq!(wheel_key("{\"settings\":{\"music\":true}}"), Some(b'B'));
        assert_eq!(wheel_key("{\"settings\":{\"sync_key\":\"Y\",\"wheel_key\":\"G\",\"wheel_key_mod\":\"\"}}"), Some(b'G'));
        assert_eq!(wheel_key("{\"wheel_key\":\"NO SUCH KEY\"}"), None);
    }

    #[test]
    fn a_held_wheel_key_is_a_tap_for_the_title() {
        let mut h = Hold { settings: PathBuf::new(), changed: None, looked: None, key: Some(b'B'), since: None };
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let b = |k| k == b'B';
        assert_eq!(h.takes(b, ms(0)), None);
        assert_eq!(h.takes(b, ms(100)), None);
        assert_eq!(h.takes(b, ms(130)), Some(b'B'), "let go before the wheel opens at 180 ms");
        assert_eq!(h.takes(b, ms(5000)), Some(b'B'));
        assert_eq!(h.takes(|_| false, ms(5010)), None);
        assert_eq!(h.takes(b, ms(5020)), None, "the next press is a tap again");
        // Other keys are never touched.
        assert_eq!(h.takes(|k| k == b'C', ms(9000)), None);
    }
}
