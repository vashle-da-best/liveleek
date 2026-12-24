//! Benchmark mode: `LARP_BENCHMARK=<the run's folder>`, set by the
//! launcher's Benchmark button.
//!
//! The title runs with the player's settings as they were passed. What
//! differs is in the environment the launcher makes for the run: a data
//! folder of its own (`<run>\title`), no mods, no intro. This module
//!
//! - lays out the flight hook from `assets\benchmark` in `<run>\title\hook`,
//!   checked by size and SHA-256 against `benchmark.json` ([`prepare`]), and
//!   hands that folder over as the run's mod profile ([`hook_folder`]);
//! - tells the flight plugin its route (`BENCHMARK_*`, [`flight_environment`]);
//! - presses A through the first screens and stops for good at the flight's
//!   `anchor` event; nothing else reaches the title ([`a_down`]);
//! - follows the plugin's events and the hook's log ([`Machine`]), and cuts
//!   the frames of each zone out of the recorder by the clock's ticks the
//!   events carry (`larp_gpu::benchrec`);
//! - writes `results\status.json` while it runs and `results\result.json`
//!   at its end, each whole under another name and then renamed. A
//!   provisional result (`finished: false`) is there from the start and is
//!   written anew at each part of the route ([`provisional`]), so whatever
//!   ends the process leaves the zones done so far and where it was;
//! - closes the title as its window's close does, whether it finished or
//!   failed. A close by the player ends in a result too ([`ending`]).
//!
//! Without the variable [`prepare`] returns at once and nothing here runs.
//!
//! The figures are rbench's (`docs/method.md` there): a frame's time is the
//! time since the frame before it, the first frame of a zone has none; the
//! low 1 % is the rate of the mean of the slowest 1 % of the times;
//! percentiles are nearest rank; the main figure is the mean of the zones'
//! rates, each zone the same weight. The setup is not rbench's, so no
//! comparison with its results is meant.
//!
//! The title can hold its world still while it goes on presenting pictures,
//! which no frame rate shows. The plugin says when the view did not change;
//! whether that was the world or a slow frame is told by the frames in it
//! ([`stood`]). The figures above count all of it, as before; what is left
//! without that time stands beside them ([`Camera`]).

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use larp_gpu::benchrec::{self, Second};

use crate::json_string;

const VARIABLE: &str = "LARP_BENCHMARK";
/// The formats of what is read and written here.
const ROUTE_FORMAT: &str = "liveleek-benchmark-route-1";
const RESULT_FORMAT: &str = "liveleek-benchmark-1";
/// Said with every result (the contract's credit).
const CREDIT: &str = "Based on rbench by PoolBoyVI and the rbench contributors. Flight and route by the VIrage Team. \
    Script hook by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, and its results \
    are not comparable with rbench's.";

/// The files of the hook the flight cannot do without.
const NEEDED: [&str; 3] = ["hook/xinput1_4.dll", "hook/shvi/shvi_core.dll", "hook/shvi/plugins/benchmark_flyover.asi"];
/// Prefixes of the variables the hook and the plugin read: none may come in
/// from outside.
const HOOK_VARIABLES: [&str; 6] = ["VISE_", "SHVI_", "RBENCH_", "BENCHMARK_", "VICTORY_", "KELVAROQ_"];

/// The plugin's most passes, and seconds it lets each zone settle before the
/// flight.
const MOST_PASSES: usize = 64;
const SETTLE_S: f64 = 14.0;
/// How long the character must stand still before the first zone.
const STABLE_S: u32 = 12;

/// When A is pressed: from this many seconds on, this often, this long.
const PRESS_FROM_S: f64 = 25.0;
const PRESS_EVERY_S: f64 = 5.0;
const PRESS_FOR_S: f64 = 0.4;
/// The character stood ready once and the flight still did not begin: A
/// again, but only while the character does not stand ready.
const PRESS_AGAIN_S: f64 = 60.0;

/// The hook writes its log's first line when it starts.
const HOOK_STARTS_S: f64 = 90.0;
/// From the start to the flight, shaders being made included.
const START_MOST_S: f64 = 90.0 * 60.0;
/// From the plugin's load to the world, and from the world being there to the
/// character standing ready, neither counting time in which shaders are made.
const WORLD_MOST_S: f64 = 10.0 * 60.0;
/// Beyond a zone's own length, how long nothing may be heard of the flight.
const FLIGHT_SLACK_S: f64 = 90.0;
/// What the start and the loading of the save take, for the time that is told.
const START_USUAL_S: f64 = 90.0;
/// Host pipelines in the making at once that are more than play's own few.
const MANY_MAKING: u64 = 20;

// ---------------------------------------------------------------------------
// JSON, as much as the route and the events need.

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn parse(text: &str) -> Result<Json, String> {
        let mut p = Parser { text: text.trim_start_matches('\u{FEFF}').as_bytes(), at: 0 };
        let value = p.value(0)?;
        p.space();
        if p.at < p.text.len() {
            return Err(p.wrong("more after the end"));
        }
        Ok(value)
    }

    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Json::Text(t) => Some(t),
            _ => None,
        }
    }

    fn number(&self) -> Option<f64> {
        match self {
            Json::Number(n) => Some(*n),
            _ => None,
        }
    }

    fn list(&self) -> &[Json] {
        match self {
            Json::List(l) => l,
            _ => &[],
        }
    }
}

struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    const DEEPEST: usize = 32;

    fn wrong(&self, what: &str) -> String {
        format!("{what} at byte {}", self.at)
    }

    fn space(&mut self) {
        while self.text.get(self.at).is_some_and(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }

    fn take(&mut self, word: &str) -> bool {
        let there = self.text[self.at.min(self.text.len())..].starts_with(word.as_bytes());
        if there {
            self.at += word.len();
        }
        there
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > Self::DEEPEST {
            return Err(self.wrong("too deep"));
        }
        self.space();
        match self.text.get(self.at) {
            Some(b'{') => {
                self.at += 1;
                let mut entries = Vec::new();
                self.space();
                if self.take("}") {
                    return Ok(Json::Object(entries));
                }
                loop {
                    self.space();
                    let key = self.string()?;
                    self.space();
                    if !self.take(":") {
                        return Err(self.wrong("no colon"));
                    }
                    entries.push((key, self.value(depth + 1)?));
                    self.space();
                    if self.take("}") {
                        return Ok(Json::Object(entries));
                    }
                    if !self.take(",") {
                        return Err(self.wrong("neither a comma nor the end of an object"));
                    }
                }
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.take("]") {
                    return Ok(Json::List(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.space();
                    if self.take("]") {
                        return Ok(Json::List(items));
                    }
                    if !self.take(",") {
                        return Err(self.wrong("neither a comma nor the end of a list"));
                    }
                }
            }
            Some(b'"') => self.string().map(Json::Text),
            Some(b'-' | b'0'..=b'9') => {
                let from = self.at;
                while self
                    .text
                    .get(self.at)
                    .is_some_and(|c| matches!(c, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'))
                {
                    self.at += 1;
                }
                std::str::from_utf8(&self.text[from..self.at])
                    .ok()
                    .and_then(|n| n.parse::<f64>().ok())
                    .filter(|n| n.is_finite())
                    .map(Json::Number)
                    .ok_or_else(|| self.wrong("no number"))
            }
            _ if self.take("true") => Ok(Json::Bool(true)),
            _ if self.take("false") => Ok(Json::Bool(false)),
            _ if self.take("null") => Ok(Json::Null),
            _ => Err(self.wrong("no value")),
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self.text.get(self.at..self.at + 4).filter(|d| d.iter().all(u8::is_ascii_hexdigit));
        let digits = digits.and_then(|d| std::str::from_utf8(d).ok());
        let unit = digits.and_then(|d| u32::from_str_radix(d, 16).ok()).ok_or_else(|| self.wrong("no \\u unit"))?;
        self.at += 4;
        Ok(unit)
    }

    fn string(&mut self) -> Result<String, String> {
        if !self.take("\"") {
            return Err(self.wrong("no text"));
        }
        let mut out = Vec::new();
        loop {
            let Some(&c) = self.text.get(self.at) else { return Err(self.wrong("a text without its end")) };
            self.at += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|_| self.wrong("no UTF-8")),
                b'\\' => {
                    let escape = self.text.get(self.at).copied();
                    self.at += 1;
                    let c = match escape {
                        Some(c @ (b'"' | b'\\' | b'/')) => c as char,
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => {
                            let high = self.hex4()?;
                            if (0xD800..0xDC00).contains(&high) && self.take("\\u") {
                                let low = self.hex4()?;
                                (0xDC00..0xE000)
                                    .contains(&low)
                                    .then(|| char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)))
                                    .flatten()
                                    .unwrap_or(char::REPLACEMENT_CHARACTER)
                            } else {
                                char::from_u32(high).unwrap_or(char::REPLACEMENT_CHARACTER)
                            }
                        }
                        _ => return Err(self.wrong("no such escape")),
                    };
                    out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                c if c < 0x20 => return Err(self.wrong("a control character in a text")),
                c => out.push(c),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The route: `assets\benchmark\benchmark.json`.

#[derive(Clone, Debug, PartialEq)]
struct Zone {
    /// As it is shown.
    name: String,
    /// Of the measured flight.
    seconds: f64,
    /// The plugin's settings, by their names without `BENCHMARK_P<n>_`.
    settings: Vec<(String, String)>,
    /// The flight's points, a file of the package.
    path: Option<String>,
}

/// A file of the package.
#[derive(Clone, Debug, PartialEq)]
struct Packed {
    path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Route {
    /// Every zone is flown once unmeasured, then once measured.
    warm_lap: bool,
    zones: Vec<Zone>,
    files: Vec<Packed>,
}

/// A path of the package: parts with ordinary names, `/` between them.
fn plain_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\0'])
        && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
        && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
}

impl Route {
    fn parse(text: &str) -> Result<Route, String> {
        let root = Json::parse(text)?;
        let format = root.get("format").and_then(Json::text).unwrap_or_default();
        if format != ROUTE_FORMAT {
            return Err(format!("its format is \"{format}\", not \"{ROUTE_FORMAT}\""));
        }
        let mut files = Vec::new();
        for file in root.get("files").map(Json::list).unwrap_or_default() {
            let path = file.get("path").and_then(Json::text).unwrap_or_default();
            let bytes = file.get("bytes").and_then(Json::number).filter(|b| *b > 0.0 && *b < 1e9 && b.fract() == 0.0);
            let sha256 = file.get("sha256").and_then(Json::text).unwrap_or_default().to_ascii_lowercase();
            let hash = sha256.len() == 64 && sha256.bytes().all(|c| c.is_ascii_hexdigit());
            let Some(bytes) = bytes.filter(|_| hash && plain_path(path)) else {
                return Err(format!("a bad entry for the file \"{path}\""));
            };
            files.push(Packed { path: path.to_owned(), bytes: bytes as u64, sha256 });
        }
        if let Some(missing) = NEEDED.iter().find(|n| !files.iter().any(|f| f.path == **n)) {
            return Err(format!("it does not list {missing}"));
        }
        let mut zones = Vec::new();
        for zone in root.get("zones").map(Json::list).unwrap_or_default() {
            let name = zone.get("name").and_then(Json::text).unwrap_or_default().trim().to_owned();
            let seconds = zone.get("seconds").and_then(Json::number).filter(|s| (5.0..=600.0).contains(s));
            let Some(seconds) = seconds.filter(|_| !name.is_empty()) else {
                return Err(format!("a zone without a name or with a bad length (\"{name}\")"));
            };
            let mut settings = Vec::new();
            if let Some(Json::Object(entries)) = zone.get("settings") {
                for (key, value) in entries {
                    let named = !key.is_empty() && key.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_');
                    let Some(value) = value.text().filter(|v| named && v.len() < 4096 && v.is_ascii()) else {
                        return Err(format!("a bad setting {key} of {name}"));
                    };
                    if key == "SCENARIO_SECONDS" || key == "FLIGHT_PATH" {
                        return Err(format!("{key} of {name} is not one of the settings"));
                    }
                    settings.push((key.clone(), value.to_owned()));
                }
            }
            let path = zone.get("path").and_then(Json::text).map(str::to_owned);
            if let Some(path) = path.as_ref().filter(|p| !files.iter().any(|f| f.path == **p)) {
                return Err(format!("the points of {name} ({path}) are not listed"));
            }
            zones.push(Zone { name, seconds, settings, path });
        }
        let warm_lap = matches!(root.get("warm_lap"), Some(Json::Bool(true)));
        let passes = zones.len() * if warm_lap { 2 } else { 1 };
        if passes == 0 || passes > MOST_PASSES {
            return Err(format!("it has {} zones", zones.len()));
        }
        Ok(Route { warm_lap, zones, files })
    }

    /// The flights in order: the zone, and whether it is measured.
    fn passes(&self) -> Vec<(usize, bool)> {
        let lap = |measured| (0..self.zones.len()).map(move |zone| (zone, measured));
        lap(false).filter(|_| self.warm_lap).chain(lap(true)).collect()
    }
}

/// What the flight plugin is told: a folder for its events, how long to wait
/// for the character (longer than we do: this module gives up first, with a
/// better reason), and each pass's flight.
fn flight_environment(route: &Route, events: &str, file: impl Fn(&str) -> String) -> Vec<(String, String)> {
    let passes = route.passes();
    let mut set = vec![
        ("BENCHMARK_RUN_DIR".to_owned(), events.to_owned()),
        ("BENCHMARK_SCENARIO_STARTUP_TIMEOUT".to_owned(), format!("{}", (START_MOST_S + 600.0) as u32)),
        ("BENCHMARK_STABLE_SECONDS".to_owned(), STABLE_S.to_string()),
        ("BENCHMARK_PASS_COUNT".to_owned(), passes.len().to_string()),
    ];
    for (i, (zone, _)) in passes.into_iter().enumerate() {
        let zone = &route.zones[zone];
        let mut one = |name: &str, value: String| set.push((format!("BENCHMARK_P{}_{name}", i + 1), value));
        one("SCENARIO_SECONDS", format!("{}", zone.seconds));
        zone.settings.iter().for_each(|(name, value)| one(name, value.clone()));
        if let Some(path) = &zone.path {
            one("FLIGHT_PATH", file(path));
        }
    }
    set
}

// ---------------------------------------------------------------------------
// The flight as its events and the hook's log tell it.

/// One line of the plugin's `scenario.jsonl`.
#[derive(Clone, Debug, PartialEq)]
struct Event {
    kind: String,
    name: String,
    ticks: i64,
    /// What a line of the kind `camera` tells.
    seen: Option<Seen>,
}

/// What the plugin saw of the rendered view, from and to in ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    /// The view did not change though the route went on: the world stood, or
    /// a frame was slow. The plugin sees no presents and cannot tell.
    Unchanged(i64, i64),
    /// Another view than the route's.
    Elsewhere(i64, i64),
    Summary(Summary),
}

/// The plugin's own count at a flight's end. Its `unchanged_seconds` are not
/// kept: they have the slow frames in them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Summary {
    /// Only to see whether every line of it came.
    unchanged_times: Option<f64>,
    elsewhere_times: Option<f64>,
    elsewhere_seconds: Option<f64>,
    elsewhere_longest: Option<f64>,
    late_seconds: Option<f64>,
    remade: Option<f64>,
}

impl Seen {
    fn parse(name: &str, line: &Json) -> Option<Seen> {
        let number = |key: &str| line.get(key).and_then(Json::number);
        let stretch = || {
            let (from, to) = (number("from_ticks")? as i64, number("to_ticks")? as i64);
            (from < to).then_some((from, to))
        };
        match name {
            "view_unchanged" => stretch().map(|(from, to)| Seen::Unchanged(from, to)),
            "view_elsewhere" => stretch().map(|(from, to)| Seen::Elsewhere(from, to)),
            "summary" => Some(Seen::Summary(Summary {
                unchanged_times: number("unchanged_times"),
                elsewhere_times: number("elsewhere_times"),
                elsewhere_seconds: number("elsewhere_seconds"),
                elsewhere_longest: number("elsewhere_longest"),
                late_seconds: number("late_seconds"),
                remade: number("remade"),
            })),
            _ => None,
        }
    }
}

impl Event {
    fn parse(line: &str) -> Option<Event> {
        let line = Json::parse(line).ok()?;
        let (kind, name) = (line.get("event")?.text()?.to_owned(), line.get("name")?.text()?.to_owned());
        Some(Event {
            // The clock counts from the PC's start: far below 2^53.
            ticks: line.get("qpc_ticks").and_then(Json::number).unwrap_or(0.0) as i64,
            seen: (kind == "camera").then(|| Seen::parse(&name, &line)).flatten(),
            kind,
            name,
        })
    }
}

/// A flight is over: its zone, whether it counts, and its first and last
/// moment in ticks of the clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Flown {
    zone: usize,
    measured: bool,
    start: i64,
    end: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Loading,
    Menus,
    Warmup,
    Flying,
}

impl Stage {
    fn word(self) -> &'static str {
        match self {
            Stage::Loading => "loading",
            Stage::Menus => "menus",
            Stage::Warmup => "warmup",
            Stage::Flying => "flying",
        }
    }
}

/// One `ready-check` line of the plugin's: what the character needs to stand
/// ready. Its count starts anew whenever one of them is missing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Look {
    faded_in: bool,
    camera: bool,
    playing: bool,
    character: bool,
}

impl Look {
    fn parse(line: &str) -> Look {
        let is = |name: &str| line.split_whitespace().any(|word| word.strip_prefix(name) == Some("=1"));
        Look { faded_in: is("faded_in"), camera: is("gameplay_cam"), playing: is("playing"), character: is("ped") }
    }

    fn stands(self) -> bool {
        self.faded_in && self.camera && self.playing && self.character
    }

    /// What is missing, for the player.
    fn missing(self) -> &'static str {
        if !self.playing || !self.character {
            "the character was not there"
        } else if !self.faded_in {
            "the picture stayed black"
        } else if !self.camera {
            "the camera was not behind the character"
        } else {
            "the character did not come to rest"
        }
    }
}

struct Machine {
    zones: Vec<(String, f64)>,
    passes: Vec<(usize, bool)>,
    stage: Stage,
    /// Seconds since the start at which something last moved.
    moved: f64,
    /// The hook wrote its log; it loaded the plugin; the plugin runs in the
    /// title's world (its first `ready-check`).
    hook: bool,
    plugin: bool,
    world: bool,
    /// The hook sees a running game world and lets the plugin run.
    gate: bool,
    /// The plugin's last look at the world.
    look: Look,
    /// Since when the character stood ready for the first time.
    ready: Option<f64>,
    /// The flight has begun: A is never pressed again.
    anchored: bool,
    pass: usize,
    /// The flight being flown: its first tick, and the seconds then.
    window: Option<(i64, f64)>,
    /// What the plugin saw of the view in that flight.
    seen: Vec<Seen>,
    /// How it ended, once it has.
    over: Option<Result<(), String>>,
}

impl Machine {
    fn new(route: &Route) -> Machine {
        Machine {
            zones: route.zones.iter().map(|z| (z.name.clone(), z.seconds)).collect(),
            passes: route.passes(),
            stage: Stage::Loading,
            moved: 0.0,
            hook: false,
            plugin: false,
            world: false,
            gate: false,
            look: Look::default(),
            ready: None,
            anchored: false,
            pass: 0,
            window: None,
            seen: Vec::new(),
            over: None,
        }
    }

    fn fail(&mut self, why: String) {
        self.over.get_or_insert(Err(why));
    }

    fn zone(&self) -> &(String, f64) {
        &self.zones[self.passes[self.pass].0]
    }

    /// Where the run is, to follow "The game ended ".
    fn place(&self) -> String {
        if !self.anchored {
            return "before the flight began".to_owned();
        }
        let (zone, measured) = self.passes[self.pass];
        format!("in {}{}", self.zones[zone].0, if measured { "" } else { " (the warm-up)" })
    }

    /// What a provisional result says: true whatever ended the process.
    fn cut_off(&self) -> String {
        if self.anchored {
            format!("The game ended {}, before the benchmark was finished.", self.place())
        } else {
            "The game ended before the flight began.".to_owned()
        }
    }

    /// Why the world is not there or not ready, by the hook's log.
    fn stuck(&self) -> String {
        if !self.plugin {
            "The flight plugin was not loaded in 10 minutes.".to_owned()
        } else if self.world {
            format!(
                "The game's world was not ready to fly in after 10 minutes: {}. The copied save may not have loaded.",
                self.look.missing()
            )
        } else if self.gate {
            "The game's world was there, but the flight did not start in it in 10 minutes.".to_owned()
        } else {
            "The game did not get past its first screens into the world in 10 minutes. The copied save may not have loaded.".to_owned()
        }
    }

    /// One of the plugin's events, `now` seconds after the start.
    fn event(&mut self, now: f64, e: &Event) -> Option<Flown> {
        if self.over.is_some() {
            return None;
        }
        self.moved = now;
        match (e.kind.as_str(), e.name.as_str()) {
            ("anchor", _) => self.anchored = true,
            ("pass", number) => match number.parse::<usize>() {
                Ok(n) if n >= 1 && n <= self.passes.len() => {
                    self.anchored = true;
                    self.pass = n - 1;
                    self.window = None;
                    self.stage = if self.passes[n - 1].1 { Stage::Flying } else { Stage::Warmup };
                }
                _ => self.fail(format!("The flight reported an unknown part of the route ({number}).")),
            },
            ("phase", "flight") => {
                self.window = Some((e.ticks, now));
                self.seen.clear();
            }
            ("camera", _) => self.seen.extend(e.seen),
            ("finish", "flyover") => {
                let (start, _) = self.window.take()?;
                let (zone, measured) = self.passes[self.pass];
                return Some(Flown { zone, measured, start, end: e.ticks });
            }
            ("finish", "session") => self.over = Some(Ok(())),
            ("error", name) => {
                let why = refusal(name);
                let why = if self.anchored { format!("In {}: {why}", self.zone().0) } else { why };
                self.fail(why);
            }
            _ => {}
        }
        None
    }

    /// One line of the hook's log.
    fn log_line(&mut self, now: f64, line: &str) {
        if self.over.is_some() {
            return;
        }
        self.hook = true;
        let refused = "The flight's script hook refused to start";
        if line.contains("staying inert") {
            self.fail(format!("{refused}: it does not know this copy of the game, or did not find it."));
        } else if line.contains("preflight refused") {
            self.fail(format!("{refused}: its checks before the start did not pass."));
        } else if line.contains("online guard LATCHED") {
            self.fail("The flight's script hook stopped by itself: the game looked like an online session.".to_owned());
        } else if line.contains("LoadLibrary failed") || line.contains("export, skipped") || line.contains("] no plugins in") {
            self.fail("The flight plugin could not be loaded.".to_owned());
        } else if line.contains("plugins stay off") {
            self.fail(format!("{refused}: it did not find what it needs in the game."));
        } else if line.contains("cannot open scenario.jsonl") {
            self.fail("The flight could not write into the results folder, so it did not start.".to_owned());
        } else if line.contains("crashed with SEH exception") || line.contains("] script threw") {
            let place = self.place();
            self.fail(format!("The flight plugin failed {place}."));
        } else if let Some((_, gate)) = line.split_once("game-ready gate ") {
            self.gate = gate.starts_with("open");
        } else if let Some((_, code)) = line.split_once("load returned ") {
            if code.trim() == "0" {
                self.plugin = true;
                self.moved = now;
            } else {
                self.fail(format!("The flight plugin refused to start (code {}).", code.trim()));
            }
        } else if line.contains("] ready-check t=") {
            if !std::mem::replace(&mut self.world, true) {
                self.moved = now;
            }
            self.look = Look::parse(line);
            let stood = line.split_once("best_stable=").and_then(|(_, s)| s.trim().parse::<f64>().ok());
            if stood.is_some_and(|s| s > 0.0) && self.ready.is_none() {
                self.ready = Some(now);
            }
        }
        if self.plugin && self.stage == Stage::Loading {
            self.stage = Stage::Menus;
        }
    }

    /// Time went by; `making` host pipelines are queued or being made.
    fn tick(&mut self, now: f64, making: u64) {
        if self.over.is_some() {
            return;
        }
        if self.anchored {
            // Two reports are never further apart than the zone is long.
            if now - self.moved > self.zone().1 + FLIGHT_SLACK_S {
                let zone = self.zone().0.clone();
                self.fail(format!("The flight stopped reporting in {zone}."));
            }
            return;
        }
        if making > 0 {
            self.moved = now;
        }
        if !self.hook && now > HOOK_STARTS_S {
            self.fail("The flight's script hook did not start.".to_owned());
        } else if now - self.moved > WORLD_MOST_S {
            let why = self.stuck();
            self.fail(why);
        } else if now > START_MOST_S {
            self.fail("The game did not get into its world in 90 minutes.".to_owned());
        }
    }

    /// Whether A may be pressed now: until the character stands ready, and
    /// again if the flight does not begin then; never once it has begun.
    /// The flight begins [`STABLE_S`] after the character last was not ready
    /// and the plugin says every 2 s whether it is, so no press that waits
    /// for that can still be under way when the flight begins.
    fn pressing(&self, now: f64) -> bool {
        let again = |since: f64| now - since > PRESS_AGAIN_S && !self.look.stands();
        self.over.is_none() && !self.anchored && self.ready.is_none_or(again)
    }

    /// How long flying `passes` takes, in seconds.
    fn long(&self, passes: &[(usize, bool)]) -> f64 {
        passes.iter().map(|&(z, _)| self.zones[z].1 + SETTLE_S).sum()
    }

    /// The stage, its line for the player and how much is done, 0 to 1.
    fn status(&self, now: f64, making: u64) -> (Stage, String, f64) {
        /// The start's part of the whole.
        const START: f64 = 0.08;
        let minutes = |seconds: f64| (seconds / 60.0).ceil().max(1.0);
        let all = self.long(&self.passes);
        if !self.anchored {
            let whole = minutes(all + START_USUAL_S);
            let text = match self.stage {
                _ if making > 0 => format!("Making shaders: {making} left"),
                Stage::Loading => format!("Starting the game. The benchmark takes about {whole:.0} minutes"),
                _ if self.ready.is_some() => "Waiting for the world to settle".to_owned(),
                _ if self.world => "Loading the save".to_owned(),
                _ => "Passing the first screens".to_owned(),
            };
            return (self.stage, text, START * (now / 90.0).clamp(0.0, 1.0));
        }
        let (name, seconds) = self.zone();
        let here = match self.window {
            Some((_, since)) => SETTLE_S + (now - since).clamp(0.0, *seconds),
            None => (now - self.moved).clamp(0.0, SETTLE_S),
        };
        let (zone, measured) = self.passes[self.pass];
        let of = format!("{} of {}", zone + 1, self.zones.len());
        let flown = self.long(&self.passes[..self.pass]) + here;
        let left = minutes(all - flown);
        let lap = if measured { "" } else { "Warm-up, not measured: " };
        let text = format!("{lap}{name} ({of}), about {left:.0} min left");
        let part = flown / all;
        (self.stage, text, START + (1.0 - START) * part.clamp(0.0, 1.0))
    }
}

/// The plugin's error in plain words, with its own name for whoever reports it.
fn refusal(name: &str) -> String {
    let said = match name {
        "player_or_scene_unavailable" | "player_unavailable" | "player_or_camera_unavailable_at_checkpoint" => {
            "the game's character or camera was not there"
        }
        "camera_not_on_route" | "flight_camera_initial_alignment_failed" | "camera_telemetry_unavailable" => {
            "the game's camera did not follow the route"
        }
        "flight_position_mismatch" => "the game did not begin the flight where the route does",
        "flight_clock_readback_mismatch" => "the game did not take the time of day of the route",
        "invalid_flight_route" | "invalid_flight_waypoint" | "invalid_pass_count" | "pass_setting_too_long"
        | "flight_path_unreadable" | "flight_path_invalid" | "flight_path_needs_camera" | "flight_path_start_mismatch" => {
            "the benchmark's route file is damaged"
        }
        _ => "it did not say why in a known way",
    };
    format!("The flight stopped: {said} ({name}).")
}

// ---------------------------------------------------------------------------
// The figures.

/// The figures of frame times, in frames a second and ms.
#[derive(Clone, Debug, PartialEq)]
struct Figures {
    fps: f64,
    low1: f64,
    low01: f64,
    median: f64,
    p95: f64,
    p99: f64,
    worst: f64,
    frames: usize,
    /// The part of the frames, percent, that came within a thirtieth of a
    /// second of the one before, and how many took over 50 and over 100 ms:
    /// what a steady 30 frames a second is seen by.
    within33: f64,
    over50: usize,
    over100: usize,
}

/// A thirtieth of a second, in ms.
const THIRTIETH_MS: f64 = 1000.0 / 30.0;

/// The times between `marks`, in ms.
fn between(marks: &[i64], hz: i64) -> Vec<f64> {
    marks.windows(2).map(|w| (w[1] - w[0]) as f64 * 1000.0 / hz as f64).collect()
}

fn figures(times: &[f64]) -> Option<Figures> {
    let total: f64 = times.iter().sum();
    if times.is_empty() || total <= 0.0 {
        return None;
    }
    let mut slowest = times.to_vec();
    slowest.sort_by(|a, b| b.total_cmp(a));
    let n = slowest.len();
    // The rate of the mean of the slowest 1 in `part`, at least one frame.
    let low = |part: usize| {
        let k = n.div_ceil(part);
        1000.0 * k as f64 / slowest[..k].iter().sum::<f64>()
    };
    // Nearest rank: the least time that this share of the frames are not above.
    let rank = |percent: usize| slowest[n - (n * percent).div_ceil(100).clamp(1, n)];
    Some(Figures {
        fps: 1000.0 * n as f64 / total,
        low1: low(100),
        low01: low(1000),
        median: rank(50),
        p95: rank(95),
        p99: rank(99),
        worst: slowest[0],
        frames: n,
        within33: 100.0 * times.iter().filter(|t| **t <= THIRTIETH_MS).count() as f64 / n as f64,
        over50: times.iter().filter(|t| **t > 50.0).count(),
        over100: times.iter().filter(|t| **t > 100.0).count(),
    })
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, n) = values.fold((0.0, 0), |(sum, n), v| (sum + v, n + 1));
    (n > 0).then(|| sum / f64::from(n))
}

/// The card and the draws in a zone.
#[derive(Clone, Debug, Default, PartialEq)]
struct Card {
    busy: Option<f64>,
    empty_ms: Option<f64>,
    draws: Option<f64>,
    dropped: Option<f64>,
    most_mb: Option<u64>,
    budget_mb: Option<u64>,
}

/// The frame line's seconds as one: shares by the seconds' lengths, what is
/// told a frame by their frames.
fn card(seconds: &[Second]) -> Card {
    let weighed = |value: fn(&Second) -> Option<f64>, weight: fn(&Second) -> f64| {
        let (sum, by) = seconds
            .iter()
            .filter_map(|s| Some((value(s)?, weight(s))))
            .fold((0.0, 0.0), |(sum, by), (v, w)| (sum + v * w, by + w));
        (by > 0.0).then(|| sum / by)
    };
    let most = |i: usize| seconds.iter().map(|s| s.card_mb[i]).max().filter(|mb| *mb > 0);
    Card {
        busy: weighed(|s| s.busy, |s| s.secs),
        empty_ms: weighed(|s| s.empty_ms, |s| s.frames),
        draws: weighed(|s| Some(s.draws), |s| s.frames),
        dropped: weighed(|s| Some(s.dropped), |s| s.frames),
        most_mb: most(0),
        budget_mb: most(1),
    }
}

/// Pictures shown in a zone, where some were generated.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    generator: String,
    fps: f64,
    /// Of the time between two; not known for Streamline's.
    median: Option<f64>,
    p99: Option<f64>,
}

/// `pictures` as shown, where there were more of them than frames by enough
/// that some must have been generated.
fn shown(pictures: &[i64], frames: usize, secs: f64, spaced: bool, hz: i64, generator: Option<(&str, u32)>) -> Option<Shown> {
    let (name, each) = generator?;
    if secs <= 0.0 || pictures.len() * 5 < frames * 6 {
        return None;
    }
    let times = figures(&between(pictures, hz)).filter(|_| spaced);
    Some(Shown {
        generator: format!("{name} {each}x"),
        fps: pictures.len() as f64 / secs,
        median: times.as_ref().map(|t| t.median),
        p99: times.as_ref().map(|t| t.p99),
    })
}

/// Whether the world stood still from `from` to `to`, in which the view did
/// not change: pictures went on. With fewer than three of `frames` in it, or
/// more than half of it without one, it was a slow frame, which the frame
/// rate shows by itself.
fn stood((from, to): (i64, i64), frames: &[i64]) -> bool {
    let inside = || frames.iter().copied().filter(|at| (from..=to).contains(at));
    let ends = || std::iter::once(from).chain(inside()).chain(std::iter::once(to));
    let longest = ends().zip(ends().skip(1)).map(|(a, b)| b - a).max().unwrap_or(0);
    inside().count() >= 3 && longest * 2 <= to - from
}

/// Stretches of time: how many, their seconds in all and the longest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tally {
    times: usize,
    seconds: f64,
    longest: f64,
}

impl Tally {
    fn of(stretches: &[(i64, i64)], hz: i64) -> Tally {
        stretches.iter().map(|(from, to)| (to - from) as f64 / hz as f64).fold(Tally::default(), |t, seconds| Tally {
            times: t.times + 1,
            seconds: t.seconds + seconds,
            longest: t.longest.max(seconds),
        })
    }
}

/// What the camera showed of a flight, or of several, and its frame times
/// without the time in which it did not show the route moving.
#[derive(Clone, Debug, Default, PartialEq)]
struct Camera {
    /// Every line of it came, by the plugin's own count. Otherwise the world
    /// may have stood for longer than `still` tells.
    whole: bool,
    /// The world stood still while pictures went on.
    still: Tally,
    /// The view did not change and hardly a frame came: not in `still`.
    slow: usize,
    summary: Summary,
    /// The frame times but those wholly in a stand or another view. One that
    /// only touches such a stretch is kept with all its length, so that no
    /// hitch at its ends goes with it.
    kept: Vec<f64>,
    /// Of the frame times that are not in `kept`.
    left_out_frames: usize,
    left_out_seconds: f64,
}

impl Camera {
    /// From what the plugin `seen` in a flight whose frames were handed over
    /// at `frames`; `None`: this plugin does not watch the view.
    fn of(seen: &[Seen], start: i64, end: i64, frames: &[i64], hz: i64) -> Option<Camera> {
        if seen.is_empty() {
            return None;
        }
        let in_flight = |from: i64, to: i64| Some((from.max(start), to.min(end))).filter(|(from, to)| from < to);
        let unchanged: Vec<_> = seen.iter().filter_map(|s| if let Seen::Unchanged(a, b) = *s { in_flight(a, b) } else { None }).collect();
        let elsewhere = seen.iter().filter_map(|s| if let Seen::Elsewhere(a, b) = *s { in_flight(a, b) } else { None }).collect::<Vec<_>>();
        // Without the plugin's count its lines tell of other views, so that they are not passed over.
        let counted = Tally::of(&elsewhere, hz);
        let counted = Summary {
            elsewhere_times: Some(counted.times as f64),
            elsewhere_seconds: Some(counted.seconds),
            elsewhere_longest: Some(counted.longest),
            ..Summary::default()
        };
        let summary = seen.iter().rev().find_map(|s| if let Seen::Summary(s) = s { Some(*s) } else { None });
        let lines = |kind: fn(&Seen) -> bool| Some(seen.iter().filter(|s| kind(s)).count() as f64);
        let whole = summary.is_some_and(|s| {
            s.unchanged_times == lines(|s| matches!(s, Seen::Unchanged(..))) && s.elsewhere_times == lines(|s| matches!(s, Seen::Elsewhere(..)))
        });
        let (still, slow): (Vec<_>, Vec<_>) = unchanged.into_iter().partition(|stretch| stood(*stretch, frames));
        let out: Vec<_> = still.iter().copied().chain(elsewhere).collect();
        let (left_out, kept): (Vec<_>, Vec<_>) =
            frames.windows(2).partition(|w| out.iter().any(|(from, to)| *from <= w[0] && w[1] <= *to));
        let ms = |list: &[&[i64]]| list.iter().flat_map(|w| between(w, hz)).collect::<Vec<f64>>();
        Some(Camera {
            whole,
            still: Tally::of(&still, hz),
            slow: slow.len(),
            summary: summary.unwrap_or(counted),
            kept: ms(&kept),
            left_out_frames: left_out.len(),
            left_out_seconds: ms(&left_out).iter().sum::<f64>() / 1000.0,
        })
    }

    /// Several flights as one.
    fn all<'a>(cameras: impl Iterator<Item = &'a Camera>) -> Camera {
        // What one of them does not know is not known of them all.
        let with = |a: Option<f64>, b: Option<f64>, how: fn(f64, f64) -> f64| a.zip(b).map(|(a, b)| how(a, b));
        let add = |a, b| with(a, b, |a, b| a + b);
        cameras.cloned().reduce(|mut a, b| {
            a.whole &= b.whole;
            a.still = Tally {
                times: a.still.times + b.still.times,
                seconds: a.still.seconds + b.still.seconds,
                longest: a.still.longest.max(b.still.longest),
            };
            a.slow += b.slow;
            a.summary = Summary {
                unchanged_times: add(a.summary.unchanged_times, b.summary.unchanged_times),
                elsewhere_times: add(a.summary.elsewhere_times, b.summary.elsewhere_times),
                elsewhere_seconds: add(a.summary.elsewhere_seconds, b.summary.elsewhere_seconds),
                elsewhere_longest: with(a.summary.elsewhere_longest, b.summary.elsewhere_longest, f64::max),
                late_seconds: add(a.summary.late_seconds, b.summary.late_seconds),
                remade: add(a.summary.remade, b.summary.remade),
            };
            a.kept.extend(b.kept);
            a.left_out_frames += b.left_out_frames;
            a.left_out_seconds += b.left_out_seconds;
            a
        })
        .unwrap_or_default()
    }

    /// Pictures of the route moving, a second of ALL the time: a repeated
    /// picture does not count, the time it was shown in does.
    fn new_pictures(&self) -> Option<f64> {
        let secs = self.kept.iter().sum::<f64>() / 1000.0 + self.left_out_seconds;
        (secs > 0.0).then(|| self.kept.len() as f64 / secs)
    }

    /// The part of the result. `fps` and `new_pictures` as the main figure is
    /// made: of a zone its own, of the run the mean of the zones'.
    fn json(&self, fps: Option<f64>, new_pictures: Option<f64>) -> String {
        let mut m = Members::default();
        m.raw("still_times", self.still.times)
            .count("still_seconds", Some(self.still.seconds))
            .count("still_longest", Some(self.still.longest))
            .whole("elsewhere_times", self.summary.elsewhere_times)
            .count("elsewhere_seconds", self.summary.elsewhere_seconds)
            .count("elsewhere_longest", self.summary.elsewhere_longest)
            .count("late_seconds", self.summary.late_seconds)
            .whole("remade", self.summary.remade)
            .count("left_out_seconds", Some(self.left_out_seconds))
            .raw("left_out_frames", self.left_out_frames)
            .count("fps_new_pictures", new_pictures);
        if let Some(f) = figures(&self.kept) {
            let mut without = Members::default();
            without.figure("fps", fps).times(&f);
            m.raw("without_left_out", without.end());
        }
        m.end()
    }

    /// What the player is told of it. `fps`: the main figure, and what is
    /// left of it when only new pictures count.
    fn warnings(&self, fps: Option<(f64, f64)>) -> Vec<String> {
        let times = |n: usize| if n == 1 { "1 time".to_owned() } else { format!("{n} times") };
        let seconds = |s: f64| if s < 0.05 { "under 0.1".to_owned() } else { format!("{s:.1}") };
        let mut told = Vec::new();
        if self.still.times > 0 {
            told.push(format!(
                "The game's world stood still {}, {} seconds in all (longest {}), while pictures went on. The frame rate does not show this.",
                times(self.still.times),
                seconds(self.still.seconds),
                seconds(self.still.longest)
            ));
        }
        if let Some(n) = self.summary.elsewhere_times.filter(|n| *n >= 1.0) {
            told.push(format!(
                "Another view than the route's was shown {}, {} seconds in all.",
                times(n as usize),
                seconds(self.summary.elsewhere_seconds.unwrap_or(0.0))
            ));
        }
        if let Some((fps, new)) = fps.filter(|_| self.left_out_frames > 0) {
            told.push(format!("The result counts the pictures of that time too: {fps:.1} frames a second. Over the same time without them: {new:.1}."));
        }
        if let Some(late) = self.summary.late_seconds.filter(|late| *late >= 1.0) {
            told.push(format!("The picture was behind the route for {late:.1} seconds in all."));
        }
        told
    }
}

/// What was measured in a zone.
#[derive(Clone, Debug, PartialEq)]
struct Measured {
    zone: usize,
    times: Vec<f64>,
    /// `None`: not watched.
    camera: Option<Camera>,
    card: Card,
    shown: Option<Shown>,
}

// ---------------------------------------------------------------------------
// What is written.

/// The members of a JSON object.
#[derive(Default)]
struct Members(Vec<String>);

impl Members {
    fn raw(&mut self, key: &str, value: impl std::fmt::Display) -> &mut Self {
        self.0.push(format!("{}:{value}", json_string(key)));
        self
    }
    fn text(&mut self, key: &str, value: &str) -> &mut Self {
        self.raw(key, json_string(value))
    }
    /// A figure; one that was not measured is left out, never 0.
    fn figure(&mut self, key: &str, value: Option<f64>) -> &mut Self {
        match value.filter(|v| v.is_finite() && *v > 0.0) {
            Some(v) => self.raw(key, format!("{v:.3}")),
            None => self,
        }
    }
    /// The same where 0 is a figure too.
    fn count(&mut self, key: &str, value: Option<f64>) -> &mut Self {
        match value.filter(|v| v.is_finite() && *v >= 0.0) {
            Some(v) => self.raw(key, format!("{v:.3}")),
            None => self,
        }
    }
    /// A number of things, 0 too.
    fn whole(&mut self, key: &str, value: Option<f64>) -> &mut Self {
        match value.filter(|v| v.is_finite() && *v >= 0.0) {
            Some(v) => self.raw(key, format!("{v:.0}")),
            None => self,
        }
    }
    fn end(&self) -> String {
        format!("{{{}}}", self.0.join(","))
    }
    fn times(&mut self, f: &Figures) -> &mut Self {
        self.figure("low1", Some(f.low1))
            .figure("low01", Some(f.low01))
            .figure("median_ms", Some(f.median))
            .figure("p95_ms", Some(f.p95))
            .figure("p99_ms", Some(f.p99))
            .figure("worst_ms", Some(f.worst))
            .raw("frames", f.frames)
            .count("within_33ms_percent", Some(f.within33))
            .raw("frames_over_50ms", f.over50)
            .raw("frames_over_100ms", f.over100)
    }
}

fn status_text(stage: &str, text: &str, done: f64) -> String {
    let mut m = Members::default();
    m.text("stage", stage).text("text", text).raw("done", format!("{:.3}", done.clamp(0.0, 1.0)));
    m.end() + "\n"
}

/// The settings used, as the player would name them, and the run's
/// variables that are switches (none that names a folder or a person).
#[derive(Clone, Debug, Default, PartialEq)]
struct Settings {
    output: String,
    upscaler: String,
    frame_generation: String,
    ray_tracing: String,
    /// The most frames a second the title is let make.
    cap: Option<f64>,
    switches: BTreeMap<String, String>,
}

/// The variables of a run worth keeping with its result.
fn switches(vars: impl Iterator<Item = (String, String)>) -> BTreeMap<String, String> {
    vars.filter(|(k, v)| {
        k.starts_with("LARP_") && k != "LARP_GAMERTAG" && k != VARIABLE && v.len() <= 64 && !v.contains(['\\', '/', ':'])
    })
    .collect()
}

/// The member that marks a provisional `result.json`, with its comma.
const PROVISIONAL: &str = "\"provisional\":true,";

/// `result.json` as it stands while the run goes on: not finished, `why` to
/// be read only if nothing is written after it.
fn provisional_text(route: &Route, measured: &[Measured], why: &str, settings: &Settings, warnings: &[String]) -> String {
    result_text(route, measured, Err(why), settings, warnings).replacen('{', &format!("{{{PROVISIONAL}"), 1)
}

/// `result.json`. The main figure is the mean of the zones' rates; the
/// others of `game` are of all the zones' frames together.
fn result_text(route: &Route, measured: &[Measured], outcome: Result<(), &str>, settings: &Settings, warnings: &[String]) -> String {
    let mut warnings = warnings.to_vec();
    let of = |z: usize| measured.iter().find(|m| m.zone == z);
    let each: Vec<Option<Figures>> = (0..route.zones.len()).map(|z| of(z).and_then(|m| figures(&m.times))).collect();
    let mut m = Members::default();
    m.text("format", RESULT_FORMAT)
        .raw("finished", outcome.is_ok())
        .text("reason", outcome.err().unwrap_or_default())
        .text("version", larp_gpu::build_name());

    let mut game = Members::default();
    game.figure("fps", mean(each.iter().flatten().map(|f| f.fps)));
    if let Some(all) = figures(&measured.iter().flat_map(|m| m.times.iter().copied()).collect::<Vec<_>>()) {
        game.figure("fps_all_frames", Some(all.fps)).times(&all);
    }
    m.raw("game", game.end());

    let watched: Vec<&Camera> = measured.iter().filter_map(|m| m.camera.as_ref()).collect();
    if !watched.is_empty() {
        let all = Camera::all(watched.iter().copied());
        let new = mean(watched.iter().filter_map(|c| c.new_pictures()));
        // Of the zones watched in full alone the sums would be too low for the run.
        let every = all.whole && watched.len() == measured.len();
        if every {
            m.raw("camera", all.json(mean(watched.iter().filter_map(|c| figures(&c.kept)).map(|f| f.fps)), new));
        }
        warnings.extend(all.warnings(mean(each.iter().flatten().map(|f| f.fps)).zip(new).filter(|_| every)));
        if !every {
            warnings.push("The picture was not watched in full in every zone: the game's world may have stood still for longer than this result tells.".to_owned());
        }
    }

    let generated: Vec<&Shown> = measured.iter().filter_map(|m| m.shown.as_ref()).collect();
    if let Some(first) = generated.first() {
        let mut s = Members::default();
        s.text("generator", &first.generator).figure("fps", mean(generated.iter().map(|s| s.fps)));
        m.raw("shown", s.end());
        if generated.len() < measured.len() || generated.iter().any(|s| s.generator != first.generator) {
            warnings.push("Frame generation was not the same in every zone.".to_owned());
        }
    }

    let zones: Vec<String> = route
        .zones
        .iter()
        .enumerate()
        .map(|(z, zone)| {
            let mut one = Members::default();
            one.text("name", &zone.name).raw("completed", each[z].is_some());
            if let Some(f) = &each[z] {
                one.figure("fps", Some(f.fps)).times(f);
            }
            if let Some(m) = of(z) {
                one.count("card_busy_percent", m.card.busy)
                    .count("card_empty_ms", m.card.empty_ms)
                    .count("draws", m.card.draws)
                    .count("draws_dropped", m.card.dropped)
                    .figure("card_memory_mb", m.card.most_mb.map(|v| v as f64))
                    .figure("card_memory_budget_mb", m.card.budget_mb.map(|v| v as f64));
                if let Some(c) = m.camera.as_ref().filter(|c| c.whole) {
                    one.raw("camera", c.json(figures(&c.kept).map(|f| f.fps), c.new_pictures()));
                }
                if let Some(s) = &m.shown {
                    one.figure("shown_fps", Some(s.fps)).figure("shown_median_ms", s.median).figure("shown_p99_ms", s.p99);
                }
            }
            one.end()
        })
        .collect();
    m.raw("zones", format!("[{}]", zones.join(",")));

    // Where most of a zone's frames came at the limit it held the zone back,
    // also when slower ones pull the mean below it.
    if let Some(cap) = settings.cap.filter(|cap| each.iter().flatten().any(|f| f.fps.max(1000.0 / f.median) > cap * 0.97)) {
        warnings.push(format!("The frame rate limit ({cap:.0}) was reached: this PC may be faster than the result says."));
        if (29.0..=30.0).contains(&cap) {
            warnings.push(
                "With a limit of 30, a frame that is on time can take a little more than 33.3 ms. \
                 The frames over 50 and 100 ms tell more about steadiness here."
                    .to_owned(),
            );
        }
    }
    let mut switches = Members::default();
    settings.switches.iter().for_each(|(k, v)| {
        switches.text(k, v);
    });
    let mut used = Members::default();
    used.text("output", &settings.output)
        .text("upscaler", &settings.upscaler)
        .text("frame_generation", &settings.frame_generation)
        .text("ray_tracing", &settings.ray_tracing)
        .figure("frame_rate_limit", settings.cap)
        .raw("switches", switches.end());
    m.raw("settings", used.end());
    let warnings: Vec<String> = warnings.iter().map(|w| json_string(w)).collect();
    m.raw("warnings", format!("[{}]", warnings.join(","))).raw("warm_lap", route.warm_lap).text("credit", CREDIT);
    m.end() + "\n"
}

/// The provisional `result.json` as the final one with `why` for a reason,
/// its zones kept; `None` for any other file.
fn made_final(text: &str, why: &str) -> Option<String> {
    let old = Json::parse(text).ok()?;
    if old.get("provisional") != Some(&Json::Bool(true)) {
        return None;
    }
    let reason = format!("\"reason\":{}", json_string(old.get("reason")?.text()?));
    let text = text.replacen(&reason, &format!("\"reason\":{}", json_string(why)), 1);
    Some(text.replacen(PROVISIONAL, "", 1))
}

/// Writes `text` to `path` so that a reader sees the old file or the new
/// one, never a part: under another name first, then renamed over it. The
/// launcher may hold the old one open for a moment.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    write_as(path, text, false)
}

/// [`write_whole`], on the disk itself before the old file goes: a PC that
/// goes down with its graphics driver leaves one of the two.
fn write_lasting(path: &Path, text: &str) -> std::io::Result<()> {
    write_as(path, text, true)
}

fn write_as(path: &Path, text: &str, lasting: bool) -> std::io::Result<()> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let mut file = std::fs::File::create(&part)?;
    file.write_all(text.as_bytes())?;
    if lasting {
        file.sync_all()?;
    }
    drop(file);
    let mut tries = 0;
    loop {
        match std::fs::rename(&part, path) {
            Err(_) if tries < 25 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                return Err(e);
            }
            Ok(()) => return Ok(()),
        }
    }
}

/// The new whole lines of a file that another thread appends to.
#[derive(Default)]
struct Tail {
    at: u64,
    rest: Vec<u8>,
}

impl Tail {
    fn lines(&mut self, path: &Path) -> Vec<String> {
        const MOST: u64 = 4 << 20;
        let read = std::fs::File::open(path).and_then(|mut f| {
            f.seek(SeekFrom::Start(self.at))?;
            f.take(MOST).read_to_end(&mut self.rest)
        });
        self.at += read.unwrap_or(0) as u64;
        let Some(end) = self.rest.iter().rposition(|&c| c == b'\n') else { return Vec::new() };
        let whole: Vec<u8> = self.rest.drain(..=end).collect();
        String::from_utf8_lossy(&whole).lines().filter(|l| !l.trim().is_empty()).map(str::to_owned).collect()
    }
}

// ---------------------------------------------------------------------------
// The files of the hook.

/// SHA-256 of `bytes`, in lower case hex (Windows' own: the script that
/// makes the package has no other hash in common with us).
fn sha256(bytes: &[u8]) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut hash = [0u8; 32];
    let length = u32::try_from(bytes.len()).ok()?;
    // SAFETY: no secret, a buffer to read and one of the hash's size to write.
    let status = unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, bytes.as_ptr(), length, hash.as_mut_ptr(), hash.len() as u32)
    };
    (status >= 0).then(|| hash.iter().map(|b| format!("{b:02x}")).collect())
}

/// Copies the package's files to `hook`, each only as the route lists it.
/// The hook writes beside them, so the installed ones are not used in place.
fn lay_out(assets: &Path, files: &[Packed], hook: &Path) -> Result<(), String> {
    let failed = |what: &str, e: std::io::Error| format!("The benchmark's files could not be copied ({what}: {e}).");
    for file in files {
        let bytes = std::fs::read(assets.join(&file.path))
            .map_err(|e| format!("A file of the benchmark is missing ({}: {e}). Install Liveleek again.", file.path))?;
        if bytes.len() as u64 != file.bytes || sha256(&bytes).as_deref() != Some(file.sha256.as_str()) {
            return Err(format!("A file of the benchmark is damaged ({}). Install Liveleek again.", file.path));
        }
        let to = hook.join(file.path.strip_prefix("hook/").unwrap_or(&file.path));
        std::fs::create_dir_all(to.parent().unwrap_or(hook)).map_err(|e| failed(&file.path, e))?;
        std::fs::write(&to, &bytes).map_err(|e| failed(&file.path, e))?;
    }
    // No overlay and no crash reports of the hook's.
    for off in ["overlay.off", "crash_report.off"] {
        std::fs::write(hook.join("shvi").join(off), b"").map_err(|e| failed(off, e))?;
    }
    Ok(())
}

/// `path` as the plugin can read it: it asks for its folder in the system's
/// ANSI code page and in `MAX_PATH`. Its short name where its own does not
/// fit.
fn plugin_path(path: &Path) -> Option<String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Globalization::{CP_ACP, GetACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    /// Room is left for a file's name after a folder's.
    const MOST: i32 = 230;
    const UTF8: u32 = 65001;
    let fits = |wide: &[u16]| {
        let mut replaced = 0;
        // SAFETY: a buffer with its length, none to write to, and an out flag; the flag and the
        // switch are not taken with UTF-8.
        let length = unsafe {
            let utf8 = GetACP() == UTF8;
            WideCharToMultiByte(
                CP_ACP,
                if utf8 { 0 } else { WC_NO_BEST_FIT_CHARS },
                wide.as_ptr(),
                wide.len() as i32,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                if utf8 { std::ptr::null_mut() } else { &mut replaced },
            )
        };
        length > 0 && length < MOST && replaced == 0
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if !fits(&wide) {
        wide.push(0);
        let mut short = vec![0u16; 32_768];
        // SAFETY: a terminated path and a buffer with its length.
        let length = unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) } as usize;
        wide = short.get(..length).filter(|s| fits(s))?.to_vec();
    }
    std::ffi::OsString::from_wide(&wide).into_string().ok()
}

// ---------------------------------------------------------------------------
// The run.

struct Run {
    results: PathBuf,
    /// The plugin's folder for its events, and the hook's.
    events: PathBuf,
    hook: PathBuf,
    route: Route,
    began: Instant,
    state: Mutex<State>,
}

struct State {
    machine: Machine,
    measured: Vec<Measured>,
    warnings: Vec<String>,
    generation: Option<(&'static str, u32)>,
}

static RUN: OnceLock<Run> = OnceLock::new();
/// A may be pressed ([`Machine::pressing`]).
static PRESSING: AtomicBool = AtomicBool::new(false);
/// The final `result.json` is written: once, by whoever comes first. Held
/// while a provisional one is written, so that never comes after it. Taken
/// before [`Run::state`].
static WRITTEN: Mutex<bool> = Mutex::new(false);

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The flight hook's folder in a benchmark run, laid out as a mod profile
/// (`mod_profile::dir`).
pub fn hook_folder() -> Option<&'static Path> {
    RUN.get().map(|r| r.hook.as_path())
}

/// Sets a benchmark run up before any proxy DLL or mod is loaded, if
/// `LARP_BENCHMARK` asks for one. `Ok(false)`: this process is not to go on
/// (the title of a benchmark run started itself again).
pub fn prepare() -> Result<bool> {
    let Some(run) = std::env::var_os(VARIABLE).filter(|v| !v.is_empty()).map(PathBuf::from) else {
        return Ok(true);
    };
    if !run.is_absolute() || !run.is_dir() {
        bail!("{VARIABLE} must be the full path of a folder that exists: {}", run.display());
    }
    let results = run.join("results");
    std::fs::create_dir_all(&results)?;
    if already_begun(&results, std::env::var_os("LARP_RELAUNCHED_FROM").is_some()) {
        println!("benchmark      this run was begun before; it is not flown again");
        return Ok(false);
    }
    match set_up(&run, &results) {
        Ok(started) => {
            println!("benchmark      {} zones, results in {}", started.route.zones.len(), results.display());
            tracing::info!(
                run = %run.display(), zones = started.route.zones.len(), warm_lap = started.route.warm_lap,
                "benchmark: this run flies the route and then closes"
            );
            Ok(true)
        }
        Err(why) => {
            write_failure(&results, &why);
            bail!("benchmark: {why}")
        }
    }
}

/// Whether this run's route was begun by an earlier process, or this one is
/// the title `relaunched` by itself. What that process measured stays: its
/// provisional result gets the relaunch for a reason, a final one is kept.
fn already_begun(results: &Path, relaunched: bool) -> bool {
    const AGAIN: &str = "The game started itself again during the benchmark.";
    let file = results.join("result.json");
    let there = file.exists();
    if relaunched {
        match std::fs::read_to_string(&file).ok().and_then(|text| made_final(&text, AGAIN)) {
            Some(text) => {
                let _ = write_lasting(&file, &text);
                let _ = write_whole(&results.join("status.json"), &status_text("stopped", AGAIN, 1.0));
            }
            None if !there => write_failure(results, AGAIN),
            None => {}
        }
    }
    there || relaunched
}

/// Whether the title's data folder is there without the title's own graphics
/// settings: it then runs with its defaults, not with the player's.
fn graphics_settings_missing(data: &Path) -> bool {
    let titles: Vec<PathBuf> = std::fs::read_dir(data)
        .map(|entries| entries.flatten().map(|e| e.path()).filter(|p| p.join("saves").is_dir()).collect())
        .unwrap_or_default();
    !titles.is_empty() && !titles.iter().any(|t| t.join("storage").join("settings").join("settings.xml").is_file())
}

/// Whether the title's data folder (`LARP_DATA_DIR`) is one of the run's
/// own: a flight with the player's saves could overwrite one.
fn own_data(run: &Path, data: Option<&Path>) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    data.and_then(real).zip(real(run)).is_some_and(|(data, run)| data != run && data.starts_with(run))
}

fn set_up(run: &Path, results: &Path) -> Result<&'static Run, String> {
    let data = std::env::var_os("LARP_DATA_DIR").map(PathBuf::from);
    if !own_data(run, data.as_deref()) {
        return Err("The benchmark was not given its own copy of the saves, so it was not started.".to_owned());
    }
    let exe = std::env::current_exe().map_err(|e| format!("The program's own folder is not known ({e})."))?;
    // Beside `bin\`, or beside a `larp.exe` that is not in one.
    let assets = exe
        .ancestors()
        .skip(1)
        .take(2)
        .map(|dir| dir.join("assets").join("benchmark"))
        .find(|dir| dir.join("benchmark.json").is_file())
        .ok_or("The benchmark's files are not installed (assets\\benchmark).")?;
    let text = std::fs::read_to_string(assets.join("benchmark.json"))
        .map_err(|e| format!("The benchmark's route could not be read ({e})."))?;
    let route = Route::parse(&text).map_err(|e| format!("The benchmark's route file is damaged: {e}."))?;

    // In the run's copy of the title's data, which the launcher deletes.
    let hook = run.join("title").join("hook");
    lay_out(&assets, &route.files, &hook)?;
    let events = results.join("flight");
    std::fs::create_dir_all(&events).map_err(|e| format!("The results folder could not be written ({e})."))?;
    let simple = "Liveleek's folder has a name the flight cannot use. Move Liveleek to a folder with a short, simple name.";
    let events_path = plugin_path(&events).ok_or(simple)?;
    let hook_path = plugin_path(&hook).ok_or(simple)?;

    let inherited: Vec<_> = std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| {
            let key = key.to_string_lossy().to_ascii_uppercase();
            HOOK_VARIABLES.iter().any(|prefix| key.starts_with(prefix))
        })
        .collect();
    let set = flight_environment(&route, &events_path, |file| format!("{hook_path}\\{}", file.replace('/', "\\")));
    // SAFETY: on Windows the environment may be changed with other threads running.
    unsafe {
        inherited.iter().for_each(|key| std::env::remove_var(key));
        set.iter().for_each(|(key, value)| std::env::set_var(key, value));
    }

    let mut state = State { machine: Machine::new(&route), measured: Vec::new(), warnings: Vec::new(), generation: None };
    if data.is_some_and(|data| graphics_settings_missing(&data)) {
        warn(
            &mut state,
            "The game's own graphics settings were not copied for this run, so it may have used its defaults for them.".to_owned(),
        );
    }
    let run = Run { results: results.to_owned(), events, hook, route, began: Instant::now(), state: Mutex::new(state) };
    let run = RUN.get_or_init(|| run);
    PRESSING.store(true, Ordering::Release);
    larp_hle::modules::gameinput::only_a(a_down);
    larp_hle::modules::lifecycle::on_ending(ending);
    larp_hle::modules::lifecycle::on_lost(lost);
    provisional(run);
    let (stage, text, done) = held(&run.state).machine.status(0.0, 0);
    write_status(run, stage.word(), &text, done);
    std::thread::Builder::new()
        .name("larp: benchmark".to_owned())
        .spawn(move || watch(run))
        .map_err(|e| format!("The benchmark's thread could not be started ({e})."))?;
    Ok(run)
}

/// Whether A is held `seconds` after the start, by the schedule.
fn pressed_at(seconds: f64) -> bool {
    seconds >= PRESS_FROM_S && (seconds - PRESS_FROM_S) % PRESS_EVERY_S < PRESS_FOR_S
}

/// For the input's poll thread.
fn a_down() -> bool {
    PRESSING.load(Ordering::Acquire) && RUN.get().is_some_and(|r| pressed_at(r.began.elapsed().as_secs_f64()))
}

fn write_status(run: &Run, stage: &str, text: &str, done: f64) {
    let _ = write_whole(&run.results.join("status.json"), &status_text(stage, text, done));
}

/// Follows the flight to its end, then closes the title.
fn watch(run: &'static Run) {
    const EVERY: Duration = Duration::from_millis(200);
    const SAY_EVERY: Duration = Duration::from_millis(900);
    let (events_file, log_file) = (run.events.join("scenario.jsonl"), run.hook.join("shvi").join("shvi.log"));
    let (mut events, mut log) = (Tail::default(), Tail::default());
    let mut said = Instant::now();
    let mut last = (Stage::Loading, String::new(), 0.0);
    loop {
        std::thread::sleep(EVERY);
        let now = run.began.elapsed().as_secs_f64();
        let making = benchrec::pipelines_making();
        let (log_lines, new) = (log.lines(&log_file), events.lines(&events_file));
        let mut state = held(&run.state);
        let mut keep = false;
        for line in new {
            let Some(event) = Event::parse(&line) else {
                tracing::warn!("benchmark: a line of the flight's events could not be read: {line}");
                continue;
            };
            tracing::info!("benchmark: {} {}", event.kind, event.name);
            let flown = state.machine.event(now, &event);
            if state.machine.anchored && PRESSING.swap(false, Ordering::AcqRel) {
                tracing::info!("benchmark: A is not pressed from here on");
            }
            if event.kind == "anchor" {
                benchrec::start();
            }
            if let Some(flown) = flown.filter(|f| f.measured) {
                take(run, &mut state, flown);
                keep = true;
            }
            keep |= event.kind == "pass";
        }
        // After the events: the flight's end counts before what its plugin says on the way out.
        log_lines.iter().for_each(|line| state.machine.log_line(now, line));
        state.machine.tick(now, making);
        PRESSING.store(state.machine.pressing(now), Ordering::Release);
        if making >= MANY_MAKING && state.machine.stage == Stage::Flying && state.machine.window.is_some() {
            let zone = state.machine.zone().0.clone();
            warn(&mut state, format!("Shaders were still being made in {zone}. Run the benchmark again for a steady result."));
        }
        let over = state.machine.over.clone();
        let status = state.machine.status(now, making);
        drop(state);
        if let Some(outcome) = over {
            finish(run, outcome.as_ref().map(|()| ()).map_err(String::as_str));
            larp_hle::modules::lifecycle::end_run("the benchmark is over");
            return;
        }
        if keep {
            // Between two flights: nothing is measured while this is written.
            provisional(run);
        }
        if status != last && said.elapsed() >= SAY_EVERY {
            write_status(run, status.0.word(), &status.1, status.2);
            (last, said) = (status, Instant::now());
        }
    }
}

fn warn(state: &mut State, what: String) {
    if !state.warnings.contains(&what) {
        state.warnings.push(what);
    }
}

/// Takes a flown zone's frames out of the recorder.
fn take(run: &Run, state: &mut State, flown: Flown) {
    let hz = benchrec::ticks_a_second();
    let secs = (flown.end - flown.start) as f64 / hz as f64;
    let name = &run.route.zones[flown.zone].name;
    let frames = benchrec::frames_between(flown.start, flown.end);
    let pictures = benchrec::pictures_between(flown.start, flown.end);
    if !frames.whole || !pictures.whole {
        warn(state, format!("More frames were made in {name} than could be kept: its first part is left out."));
    }
    let generator = benchrec::generator();
    state.generation = generator.or(state.generation);
    let camera = Camera::of(&std::mem::take(&mut state.machine.seen), flown.start, flown.end, &frames.at, hz);
    let measured = Measured {
        zone: flown.zone,
        times: between(&frames.at, hz),
        camera,
        card: card(&benchrec::seconds_between(flown.start, flown.end)),
        shown: shown(&pictures.at, frames.at.len(), secs, benchrec::pictures_spaced(), hz, generator),
    };
    match figures(&measured.times) {
        Some(f) => tracing::info!(
            "benchmark: {name}: {:.1} fps, 1 % low {:.1}, median {:.2} ms, 99 % {:.2} ms, worst {:.1} ms, {} frames in {secs:.1} s, \
             {:.1} % within 33.3 ms, {} over 50 ms, {} over 100 ms",
            f.fps,
            f.low1,
            f.median,
            f.p99,
            f.worst,
            f.frames,
            f.within33,
            f.over50,
            f.over100
        ),
        None => warn(state, format!("No frames were recorded in {name}.")),
    }
    if let Some(c) = &measured.camera {
        if !c.whole {
            tracing::warn!("benchmark: {name}: not every line of what the camera showed was read: its part is left out of the result");
        }
        tracing::info!(
            "benchmark: {name}: the world stood still {} times, {:.2} s in all, longest {:.2} s, while frames went on; the view did not \
             change {} times more for slow frames; {} frames of {:.2} s left out of the second figures",
            c.still.times,
            c.still.seconds,
            c.still.longest,
            c.slow,
            c.left_out_frames,
            c.left_out_seconds
        );
    }
    state.measured.retain(|m| m.zone != flown.zone);
    state.measured.push(measured);
}

/// The settings the run used.
fn settings(generation: Option<(&'static str, u32)>) -> Settings {
    let output = larp_hle::settings::requested_resolution().or_else(|| larp_core::NATIVE_OUTPUT.get().copied());
    let (upscaler, scale) = benchrec::upscaler();
    Settings {
        output: output.map(|(w, h)| format!("{w}x{h}")).unwrap_or_default(),
        upscaler: if upscaler.starts_with("the title") {
            "the game's own".to_owned()
        } else {
            format!("{upscaler}, {:.0}% of the output", scale * 100.0)
        },
        frame_generation: generation.map_or_else(|| "off".to_owned(), |(name, each)| format!("{name} {each}x")),
        ray_tracing: if larp_core::switch::on("LARP_NO_RT") { "off" } else { "on" }.to_owned(),
        cap: limit(larp_hle::settings::running_frame_rate()),
        switches: own_switches(),
    }
}

/// The title's cap as a limit: 0 and 1000 and up are its "no limit".
fn limit(cap: Option<f64>) -> Option<f64> {
    cap.filter(|cap| *cap > 0.0 && *cap < 1000.0)
}

fn own_switches() -> BTreeMap<String, String> {
    switches(std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))))
}

/// Writes the result as it stands, unless the final one is there. Should the
/// process end now without another word, this is what the launcher reads.
fn provisional(run: &Run) {
    let written = held(&WRITTEN);
    if *written {
        return;
    }
    let state = held(&run.state);
    // Before the flight the title has not said yet what it runs with.
    let used = if state.machine.anchored {
        settings(state.generation)
    } else {
        Settings { switches: own_switches(), ..Settings::default() }
    };
    let why = state.machine.cut_off();
    let text = provisional_text(&run.route, &state.measured, &why, &used, &state.warnings);
    drop(state);
    if let Err(e) = write_lasting(&run.results.join("result.json"), &text) {
        tracing::warn!(%e, "benchmark: the result so far could not be written");
    }
    keep_log(run);
}

/// The hook's log is in the folder that the launcher deletes.
fn keep_log(run: &Run) {
    let _ = std::fs::copy(run.hook.join("shvi").join("shvi.log"), run.events.join("shvi.log"));
}

/// Writes the result and the last status, unless that is done.
fn finish(run: &Run, outcome: Result<(), &str>) {
    let mut written = held(&WRITTEN);
    if std::mem::replace(&mut *written, true) {
        return;
    }
    PRESSING.store(false, Ordering::Release);
    let state = held(&run.state);
    // Finished means every zone was measured, whatever the flight says.
    let whole = state.measured.iter().filter(|m| figures(&m.times).is_some()).count() == run.route.zones.len();
    let outcome = if outcome.is_ok() && !whole { Err("Not every part of the route was measured.") } else { outcome };
    let text = result_text(&run.route, &state.measured, outcome, &settings(state.generation), &state.warnings);
    drop(state);
    if let Err(e) = write_lasting(&run.results.join("result.json"), &text) {
        tracing::error!(%e, "benchmark: the result could not be written");
    }
    match outcome {
        Ok(()) => {
            write_status(run, "finished", "The benchmark is finished", 1.0);
            tracing::info!("benchmark: finished");
        }
        Err(why) => {
            write_status(run, "stopped", why, 1.0);
            tracing::warn!("benchmark: not finished: {why}");
        }
    }
    keep_log(run);
}

/// A failure before there is a run: the result and the status alone.
fn write_failure(results: &Path, why: &str) {
    let none = Route { warm_lap: false, zones: Vec::new(), files: Vec::new() };
    let _ = write_whole(&results.join("result.json"), &result_text(&none, &[], Err(why), &Settings::default(), &[]));
    let _ = write_whole(&results.join("status.json"), &status_text("stopped", why, 1.0));
}

/// The title is being closed (`lifecycle::on_ending`): by us, with the
/// result written, or by the player.
fn ending() {
    if let Some(run) = RUN.get() {
        finish(run, Err("The game was closed before the benchmark was finished."));
    }
}

/// The process is about to end without the title being closed
/// (`lifecycle::on_lost`), for the reason `why`.
fn lost(why: &str) {
    if let Some(run) = RUN.get() {
        let place = held(&run.state).machine.place();
        finish(run, Err(&format!("{why} {place}.")));
    }
}

/// The run returned: the title could not be started, or ended by itself.
pub fn run_over(ran: &Result<()>) {
    let Some(run) = RUN.get() else { return };
    match ran {
        Ok(()) => finish(run, Err("The game ended by itself before the benchmark was finished.")),
        Err(e) => finish(run, Err(&format!("The game could not be run: {e:#}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn route_text(warm_lap: bool) -> String {
        let files: Vec<String> = NEEDED
            .iter()
            .chain(&["paths/house.csv"])
            .map(|p| format!("{{\"path\":\"{p}\",\"bytes\":3,\"sha256\":\"{HASH}\"}}"))
            .collect();
        format!(
            "{{\"format\":\"{ROUTE_FORMAT}\",\"warm_lap\":{warm_lap},\"files\":[{}],\"zones\":[\
             {{\"name\":\"Island road\",\"seconds\":60,\"settings\":{{\"FLIGHT_START\":\"-6322.322 -6898.066 17.42\"}}}},\
             {{\"name\":\"House\",\"seconds\":46,\"settings\":{{\"FLIGHT_STEP_MS\":\"500\"}},\"path\":\"paths/house.csv\"}}]}}",
            files.join(",")
        )
    }

    fn route(warm_lap: bool) -> Route {
        Route::parse(&route_text(warm_lap)).unwrap()
    }

    fn event(kind: &str, name: &str, ticks: i64) -> Event {
        Event { kind: kind.to_owned(), name: name.to_owned(), ticks, seen: None }
    }

    /// A folder of the test's own, taken away at its end.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Folder {
            let dir = std::env::temp_dir().join(format!("larp-benchmark-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn json_is_read_and_bad_json_is_refused() {
        let v = Json::parse("\u{FEFF} {\"a\":[1,-2.5e1,true,null],\"b\\n\":\"\\u00e9 \\ud83d\\ude00 \\\"x\\\"\", \"c\":{}} ").unwrap();
        assert_eq!(v.get("a").unwrap().list(), [Json::Number(1.0), Json::Number(-25.0), Json::Bool(true), Json::Null]);
        assert_eq!(v.get("b\n").and_then(Json::text), Some("\u{e9} \u{1F600} \"x\""));
        assert_eq!(v.get("c"), Some(&Json::Object(Vec::new())));
        for bad in ["", "{", "[1,]", "{\"a\" 1}", "{\"a\":1} 2", "\"a", "\"\\", "\"\\u12", "\"\\q\"", "nul", "1e999", "--1", "\"\u{1}\""] {
            assert!(Json::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Json::parse(&"[".repeat(100_000)).is_err());
    }

    #[test]
    fn the_route_is_read_and_a_damaged_one_is_refused() {
        let r = route(true);
        assert_eq!(r.zones[0].name, "Island road");
        assert_eq!(r.passes(), [(0, false), (1, false), (0, true), (1, true)]);
        assert_eq!(route(false).passes(), [(0, true), (1, true)]);
        let good = route_text(true);
        for (from, to) in [
            (ROUTE_FORMAT, "another"),
            ("hook/xinput1_4.dll", "hook/../../larp.exe"),
            ("hook/xinput1_4.dll", "C:/Windows/x.dll"),
            ("hook/xinput1_4.dll", "hook/other.dll"),
            ("\"seconds\":60", "\"seconds\":0"),
            ("\"seconds\":60", "\"seconds\":\"60\""),
            ("\"path\":\"paths/house.csv\"}]", "\"path\":\"paths/none.csv\"}]"),
            ("FLIGHT_START", "FLIGHT_PATH"),
            ("FLIGHT_START", "A=B"),
            (HASH, "00"),
            ("\"bytes\":3", "\"bytes\":-3"),
        ] {
            assert!(good.contains(from), "{from}");
            assert!(Route::parse(&good.replace(from, to)).is_err(), "{from} -> {to}");
        }
        assert!(Route::parse(&format!("{{\"format\":\"{ROUTE_FORMAT}\"}}")).is_err());
    }

    #[test]
    fn the_plugin_is_told_each_pass() {
        let set = flight_environment(&route(true), "C:\\run\\results\\flight", |f| format!("C:\\hook\\{}", f.replace('/', "\\")));
        let get = |key: &str| set.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        assert_eq!(get("BENCHMARK_RUN_DIR"), Some("C:\\run\\results\\flight"));
        assert_eq!(get("BENCHMARK_PASS_COUNT"), Some("4"));
        assert_eq!(get("BENCHMARK_SCENARIO_STARTUP_TIMEOUT"), Some("6000"));
        assert_eq!(get("BENCHMARK_P1_SCENARIO_SECONDS"), Some("60"));
        assert_eq!(get("BENCHMARK_P3_FLIGHT_START"), Some("-6322.322 -6898.066 17.42"));
        assert_eq!(get("BENCHMARK_P1_FLIGHT_PATH"), None);
        assert_eq!(get("BENCHMARK_P2_FLIGHT_PATH"), Some("C:\\hook\\paths\\house.csv"));
        assert_eq!(get("BENCHMARK_P4_SCENARIO_SECONDS"), Some("46"));
        assert!(get("BENCHMARK_P5_SCENARIO_SECONDS").is_none());
    }

    #[test]
    fn the_plugins_lines_are_read() {
        // As the plugin wrote them on 22 December 2026.
        let line = r#"{"event":"phase","name":"flight","qpc_ticks":11928018014876,"qpc_hz":10000000,"position":[-6322.3218,-6898.0659,18.4470],"yaw_deg":0.000,"hour":12,"population":{"pedestrians":13,"vehicles":2,"radius_m":40},"weather_hash":1475689573}"#;
        assert_eq!(Event::parse(line), Some(event("phase", "flight", 11_928_018_014_876)));
        assert_eq!(Event::parse(&line[..60]), None);
        assert_eq!(Event::parse("{\"event\":\"x\"}"), None);
    }

    const LOG: [&str; 6] = [
        "[17:24:50.748] ScriptHook VI core, ABI 1.10. Runner C:\\run\\larp.exe; looking for the title on its command line",
        "[17:24:54.009] plugin benchmark_flyover.asi: load returned 0",
        "[17:24:54.009] ready: 1 plugin(s); scripts start after 30 offline ticks",
        "[17:25:21.195] online guard: mode unknown -> offline",
        "[17:25:25.514] [plugin] ready-check t=0 faded_in=0 gameplay_cam=1 playing=1 ped=1 pos=-473.2,1236.6,7.7 best_stable=0.00",
        "[17:25:43.936] [plugin] ready-check t=18 faded_in=1 gameplay_cam=1 playing=1 ped=1 pos=-474.4,1235.9,8.1 best_stable=0.20",
    ];

    #[test]
    fn a_run_goes_from_the_start_to_its_end() {
        let mut m = Machine::new(&route(true));
        assert_eq!(m.status(1.0, 0).0, Stage::Loading);
        assert_eq!(m.status(1.0, 7).1, "Making shaders: 7 left");
        LOG[..5].iter().for_each(|l| m.log_line(35.0, l));
        assert_eq!((m.stage, m.over.clone()), (Stage::Menus, None));
        assert!(m.pressing(35.0));
        // The character stands ready: A is let go, and tried again only if nothing begins.
        m.log_line(53.0, LOG[5]);
        assert!(!m.pressing(54.0) && !m.pressing(65.0));
        // While it stands ready the flight may begin at any moment, however long ago the first time was.
        assert!(!m.pressing(114.0));
        // It lost that again: the flight is 12 s of standing away at least.
        m.log_line(112.0, &LOG[5].replace("faded_in=1", "faded_in=0").replace("0.20", "11.90"));
        assert!(m.pressing(114.0));
        m.log_line(116.0, &LOG[5].replace("0.20", "11.90"));
        assert!(!m.pressing(116.0));
        assert_eq!(m.event(65.0, &event("anchor", "player", 1)), None);
        assert!(!m.pressing(65.0) && !m.pressing(1e6));

        let mut now = 65.0;
        let mut flown = Vec::new();
        let mut done = m.status(now, 0).2;
        for (pass, seconds) in [(1, 60.0), (2, 46.0), (3, 60.0), (4, 46.0)] {
            m.event(now, &event("pass", &pass.to_string(), 0));
            m.event(now, &event("phase", "warmup", 0));
            assert_eq!(m.status(now, 0).0, if pass < 3 { Stage::Warmup } else { Stage::Flying });
            now += 14.0;
            m.event(now, &event("phase", "flight", pass * 1000));
            now += seconds;
            m.tick(now, 0);
            let (_, text, part) = m.status(now, 0);
            assert!(part > done && part <= 1.0, "{part} after {done}");
            assert_eq!(text.starts_with("Warm-up, not measured: "), pass < 3);
            done = part;
            flown.extend(m.event(now, &event("finish", "flyover", pass * 1000 + 500)));
            assert_eq!(m.over, None);
        }
        assert_eq!(flown.len(), 4);
        assert_eq!(flown[0], Flown { zone: 0, measured: false, start: 1000, end: 1500 });
        assert_eq!(flown[3], Flown { zone: 1, measured: true, start: 4000, end: 4500 });
        m.event(now, &event("finish", "session", 0));
        assert_eq!(m.over, Some(Ok(())));
        // What comes after the end changes nothing.
        m.event(now, &event("error", "late", 0));
        m.tick(now + 1e6, 0);
        assert_eq!(m.over, Some(Ok(())));
    }

    #[test]
    fn whatever_stops_a_run_is_said() {
        let failed = |m: &Machine| m.over.clone().and_then(Result::err).unwrap_or_default();
        for (line, said) in [
            ("[1] required signatures missing for x build 1; staying inert", "refused to start"),
            ("[1] preflight refused: x", "refused to start"),
            // As the hook's source has it.
            ("[1] online guard LATCHED: x. All scripts stopped until the game restarts.", "online session"),
            ("[1] gta6: game-ready signal: player ped global NOT FOUND (plugins stay off)", "did not find what it needs"),
            ("[1] [plugin] benchmark: cannot open scenario.jsonl", "could not write into the results folder"),
            ("[1] script 0 crashed with SEH exception 0xC0000005; it will not be resumed", "failed before the flight began"),
            ("[1] script threw: x", "failed before the flight began"),
            ("[1] plugin benchmark_flyover.asi: LoadLibrary failed (126)", "could not be loaded"),
            ("[1] plugin benchmark_flyover.asi: load returned -3", "code -3"),
        ] {
            let mut m = Machine::new(&route(false));
            m.log_line(5.0, line);
            assert!(failed(&m).contains(said), "{line}: {}", failed(&m));
            assert!(!m.pressing(30.0));
        }

        let mut m = Machine::new(&route(false));
        m.tick(HOOK_STARTS_S - 1.0, 0);
        assert_eq!(m.over, None);
        m.tick(HOOK_STARTS_S + 1.0, 0);
        assert!(failed(&m).contains("did not start"));

        // The world is there and the character is not; time for shaders does not count.
        let mut m = Machine::new(&route(false));
        LOG[..5].iter().for_each(|l| m.log_line(35.0, l));
        m.tick(1000.0, 5);
        m.tick(1500.0, 0);
        assert_eq!(m.over, None);
        m.tick(1601.0, 0);
        assert!(failed(&m).contains("10 minutes: the picture stayed black"), "{}", failed(&m));

        // The world never comes: ten minutes from the plugin's load, shader making not counted, and
        // the reason is what the hook's log had and had not.
        for (lines, said) in [(1, "plugin was not loaded"), (3, "first screens"), (4, "first screens")] {
            let mut m = Machine::new(&route(false));
            LOG[..lines].iter().for_each(|l| m.log_line(5.0, l));
            m.tick(500.0, 3);
            m.tick(1100.0, 0);
            assert_eq!(m.over, None);
            m.tick(1101.0, 0);
            assert!(failed(&m).contains(said) && failed(&m).contains("10 minutes"), "{lines}: {}", failed(&m));
        }
        let mut m = Machine::new(&route(false));
        LOG[..4].iter().for_each(|l| m.log_line(35.0, l));
        m.log_line(36.0, "[17:25:25.512] game-ready gate open: plugins run");
        m.tick(634.0, 0);
        assert_eq!(m.over, None);
        m.tick(636.0, 0);
        assert!(failed(&m).contains("world was there"), "{}", failed(&m));

        // A plugin that fails in flight is heard at once, with the place.
        let mut m = Machine::new(&route(true));
        m.event(65.0, &event("anchor", "player", 0));
        m.event(65.0, &event("pass", "2", 0));
        m.log_line(70.0, "[1] script 0 crashed with SEH exception 0xC0000005; it will not be resumed");
        assert_eq!(failed(&m), "The flight plugin failed in House (the warm-up).");

        let mut m = Machine::new(&route(false));
        m.log_line(1.0, LOG[0]);
        m.tick(START_MOST_S + 1.0, 5);
        assert!(failed(&m).contains("90 minutes"));

        let mut m = Machine::new(&route(false));
        m.event(65.0, &event("error", "player_or_scene_unavailable", 0));
        assert!(failed(&m).contains("character"));

        let mut m = Machine::new(&route(false));
        m.event(65.0, &event("anchor", "player", 0));
        m.event(65.0, &event("pass", "2", 0));
        m.event(80.0, &event("phase", "flight", 0));
        m.tick(80.0 + 46.0 + FLIGHT_SLACK_S - 1.0, 0);
        assert_eq!(m.over, None);
        m.tick(80.0 + 46.0 + FLIGHT_SLACK_S + 1.0, 0);
        assert_eq!(failed(&m), "The flight stopped reporting in House.");

        for bad in ["0", "3", "x"] {
            let mut m = Machine::new(&route(false));
            m.event(65.0, &event("pass", bad, 0));
            assert!(failed(&m).contains("unknown part"));
        }
    }

    #[test]
    fn a_is_pressed_by_the_schedule() {
        assert!(!pressed_at(0.0) && !pressed_at(24.9));
        assert!(pressed_at(25.0) && pressed_at(25.3) && !pressed_at(25.5) && !pressed_at(29.9));
        assert!(pressed_at(30.1) && pressed_at(3600.2));
    }

    #[test]
    fn the_figures_are_rbenchs() {
        assert_eq!(figures(&[]), None);
        assert_eq!(figures(&between(&[5], 1)), None);
        assert_eq!(between(&[0, 100_000, 300_000], 10_000_000), [10.0, 20.0]);
        // 100 times: 98 of 10 ms, one of 20, one of 50.
        let mut times = vec![10.0; 98];
        times.extend([50.0, 20.0]);
        let f = figures(&times).unwrap();
        assert!((f.fps - 100_000.0 / 1050.0).abs() < 1e-9);
        assert_eq!((f.low1, f.low01, f.worst, f.frames), (20.0, 20.0, 50.0, 100));
        assert_eq!((f.median, f.p95, f.p99), (10.0, 10.0, 20.0));
        // 200: the slowest two are the 1 %, their mean's rate and not the mean of their rates.
        times.extend(vec![10.0; 100]);
        assert!((figures(&times).unwrap().low1 - 2000.0 / 70.0).abs() < 1e-9);
        let one = figures(&[4.0]).unwrap();
        assert_eq!((one.fps, one.low1, one.median, one.p99), (250.0, 250.0, 4.0, 4.0));
        // Steadiness: a thirtieth is within; 50 and 100 ms themselves are not over.
        let f = figures(&[THIRTIETH_MS, 33.4, 50.0, 50.1, 100.0, 100.1, 10.0, 20.0]).unwrap();
        assert_eq!((f.within33, f.over50, f.over100), (37.5, 3, 1));
        // The same from ticks: 333,333 of 10 MHz is within.
        assert_eq!(figures(&between(&[0, 333_333, 666_667], 10_000_000)).unwrap().within33, 50.0);
        assert_eq!(figures(&[1.0, 2.0, 3.0]).unwrap().median, 2.0);
    }

    fn second(frames: f64, busy: Option<f64>, draws: f64, mb: u64) -> Second {
        Second { at: 0, secs: 1.0, frames, busy, empty_ms: busy.map(|b| b / 100.0), draws, dropped: 0.0, card_mb: [mb, 9000] }
    }

    #[test]
    fn the_cards_seconds_are_weighed() {
        let c = card(&[second(30.0, Some(90.0), 1000.0, 7000), second(90.0, None, 2000.0, 8000), second(60.0, Some(100.0), 1000.0, 0)]);
        assert_eq!((c.busy, c.draws, c.dropped), (Some(95.0), Some(1500.0), Some(0.0)));
        assert_eq!((c.most_mb, c.budget_mb), (Some(8000), Some(9000)));
        assert_eq!(card(&[]), Card::default());
    }

    #[test]
    fn generated_pictures_are_told_from_frames() {
        let pictures: Vec<i64> = (0..401).map(|n| n * 25).collect();
        let s = shown(&pictures, 101, 10.0, true, 1000, Some(("DLSS", 4))).unwrap();
        assert_eq!((s.generator.as_str(), s.fps, s.median), ("DLSS 4x", 40.1, Some(25.0)));
        assert_eq!(shown(&pictures, 101, 10.0, false, 1000, Some(("DLSS", 4))).unwrap().median, None);
        assert_eq!(shown(&pictures, 101, 10.0, true, 1000, None), None);
        // The generator is on and generated nothing here.
        assert_eq!(shown(&pictures, 401, 10.0, true, 1000, Some(("DLSS", 4))), None);
    }

    fn measured(zone: usize, ms: f64) -> Measured {
        let generated = Shown { generator: "DLSS 4x".to_owned(), fps: 4000.0 / ms, median: Some(ms / 4.0), p99: None };
        Measured { zone, times: vec![ms; 100], camera: None, card: card(&[second(50.0, Some(97.0), 1500.0, 7000)]), shown: Some(generated) }
    }

    #[test]
    fn the_result_is_what_the_launcher_reads() {
        let used = Settings {
            output: "3440x1440".to_owned(),
            upscaler: "DLSS, 58% of the output".to_owned(),
            frame_generation: "DLSS 4x".to_owned(),
            ray_tracing: "on".to_owned(),
            cap: Some(60.0),
            switches: BTreeMap::from([("LARP_UPSCALER".to_owned(), "dlss".to_owned())]),
        };
        let text = result_text(&route(true), &[measured(0, 20.0), measured(1, 40.0)], Ok(()), &used, &["a \"b\"".to_owned()]);
        let r = Json::parse(&text).unwrap();
        let at = |path: &[&str]| path.iter().try_fold(&r, |v, k| v.get(k)).cloned();
        assert_eq!(at(&["format"]), Some(Json::Text("liveleek-benchmark-1".to_owned())));
        assert_eq!(at(&["finished"]), Some(Json::Bool(true)));
        assert_eq!(at(&["reason"]), Some(Json::Text(String::new())));
        // The mean of 50 and 25, not the rate of all frames together.
        assert_eq!(at(&["game", "fps"]), Some(Json::Number(37.5)));
        assert_eq!(at(&["game", "fps_all_frames"]), Some(Json::Number(33.333)));
        assert_eq!(at(&["game", "low1"]), Some(Json::Number(25.0)));
        assert_eq!(at(&["game", "median_ms"]), Some(Json::Number(20.0)));
        assert_eq!(at(&["game", "p99_ms"]), Some(Json::Number(40.0)));
        assert_eq!(at(&["game", "frames"]), Some(Json::Number(200.0)));
        // The zone of 20 ms and the one of 40, 100 frames each.
        assert_eq!(at(&["game", "within_33ms_percent"]), Some(Json::Number(50.0)));
        assert_eq!(at(&["game", "frames_over_50ms"]), Some(Json::Number(0.0)));
        assert_eq!(at(&["game", "frames_over_100ms"]), Some(Json::Number(0.0)));
        assert_eq!(at(&["provisional"]), None);
        assert_eq!(at(&["shown", "generator"]), Some(Json::Text("DLSS 4x".to_owned())));
        assert_eq!(at(&["shown", "fps"]), Some(Json::Number(150.0)));
        let zones = at(&["zones"]).unwrap();
        assert_eq!(zones.list().len(), 2);
        assert_eq!(zones.list()[1].get("name").and_then(Json::text), Some("House"));
        assert_eq!(zones.list()[1].get("low1").and_then(Json::number), Some(25.0));
        assert_eq!(zones.list()[0].get("within_33ms_percent").and_then(Json::number), Some(100.0));
        assert_eq!(zones.list()[1].get("within_33ms_percent").and_then(Json::number), Some(0.0));
        assert_eq!(zones.list()[1].get("frames_over_50ms").and_then(Json::number), Some(0.0));
        assert_eq!(zones.list()[1].get("card_busy_percent").and_then(Json::number), Some(97.0));
        assert_eq!(zones.list()[1].get("draws_dropped").and_then(Json::number), Some(0.0));
        assert_eq!(at(&["settings", "output"]), Some(Json::Text("3440x1440".to_owned())));
        assert_eq!(at(&["settings", "switches", "LARP_UPSCALER"]), Some(Json::Text("dlss".to_owned())));
        assert_eq!(at(&["warnings"]).unwrap().list(), [Json::Text("a \"b\"".to_owned())]);
        assert!(at(&["credit"]).unwrap().text().unwrap().contains("not an official rbench version"));
    }

    #[test]
    fn what_was_not_measured_is_left_out() {
        let r = Json::parse(&result_text(&route(true), &[], Err("closed"), &Settings::default(), &[])).unwrap();
        assert_eq!(r.get("finished"), Some(&Json::Bool(false)));
        assert_eq!(r.get("reason").and_then(Json::text), Some("closed"));
        assert_eq!(r.get("game"), Some(&Json::Object(Vec::new())));
        assert_eq!(r.get("shown"), None);
        let zone = &r.get("zones").unwrap().list()[0];
        assert_eq!((zone.get("fps"), zone.get("completed")), (None, Some(&Json::Bool(false))));

        // At the limit: a faster PC would show the same.
        let used = Settings { cap: Some(60.0), ..Settings::default() };
        let r = Json::parse(&result_text(&route(true), &[measured(0, 16.7)], Err("x"), &used, &[])).unwrap();
        assert!(r.get("warnings").unwrap().list()[0].text().unwrap().contains("limit (60)"));
    }

    #[test]
    fn a_limit_is_told_whoever_set_it() {
        assert_eq!([limit(None), limit(Some(0.0)), limit(Some(1000.0)), limit(Some(30.0))], [None, None, None, Some(30.0)]);
        let told = |cap: f64, times: Vec<f64>| {
            let one = Measured { zone: 0, times, camera: None, card: Card::default(), shown: None };
            let used = Settings { cap: Some(cap), ..Settings::default() };
            let r = Json::parse(&result_text(&route(true), &[one], Ok(()), &used, &[])).unwrap();
            r.get("warnings").unwrap().list().iter().map(|w| w.text().unwrap().to_owned()).collect::<Vec<_>>()
        };
        // The title's own 30: also what the share within 33.3 ms is worth then.
        let at30 = told(30.0, vec![33.4; 50]);
        assert!(at30.len() == 2 && at30[0].contains("limit (30)") && at30[1].contains("33.3 ms"), "{at30:?}");
        // Most frames at the limit and some very slow ones: it held the rest back.
        let mut times = vec![16.7; 90];
        times.extend([60.0; 10]);
        assert_eq!(told(60.0, times).len(), 1);
        assert!(told(60.0, vec![25.0; 50]).is_empty());
    }

    /// The lines a flight with 8 cores wrote on 24 December 2026.
    const VIEW: [&str; 3] = [
        r#"{"event":"camera","name":"view_unchanged","qpc_ticks":13241293895202,"qpc_hz":10000000,"position":[-1300.4452,-1260.7322,21.5289],"yaw_deg":0.000,"hour":-1,"from_ticks":13241289048721,"to_ticks":13241293894901,"seconds":0.48,"game_seconds":0.06}"#,
        r#"{"event":"camera","name":"view_unchanged","qpc_ticks":13241669991529,"qpc_hz":10000000,"position":[-937.5860,536.8799,14.1243],"yaw_deg":0.000,"hour":-1,"from_ticks":13241660943207,"to_ticks":13241669991287,"seconds":0.90,"game_seconds":0.14}"#,
        r#"{"event":"camera","name":"summary","qpc_ticks":13242052750535,"qpc_hz":10000000,"position":[-396.1490,2315.7141,32.0240],"yaw_deg":0.000,"hour":-1,"unchanged_times":2,"unchanged_seconds":1.39,"unchanged_longest":0.90,"elsewhere_times":0,"elsewhere_seconds":0.00,"elsewhere_longest":0.00,"late_seconds":0.00,"remade":0,"remade_unchanged":0}"#,
    ];

    #[test]
    fn a_stand_is_told_from_slow_frames() {
        // Ten frames a second and more is a stand of 0.3 s.
        assert!(stood((0, 300), &[50, 150, 250]));
        // Two frames only, or half the time and more without one, at either end or between.
        assert!(!stood((0, 300), &[100, 200]));
        assert!(!stood((0, 1000), &[501, 600, 700, 800, 900]));
        assert!(!stood((0, 1000), &[100, 200, 300, 400, 499]));
        assert!(!stood((0, 1000), &[100, 200, 701, 800, 900]));
        assert!(stood((0, 1000), &[100, 200, 700, 800, 900]));
        // Frames outside say nothing of it, and one long frame is none.
        assert!(!stood((1000, 2200), &[0, 500, 990, 2210, 2300]));
        assert!(!stood((0, 300), &[]));
    }

    #[test]
    fn the_time_of_a_stand_is_left_out_beside_the_figures() {
        let seen: Vec<Seen> = VIEW.iter().map(|l| Event::parse(l).unwrap().seen.unwrap()).collect();
        assert_eq!(seen[1], Seen::Unchanged(13_241_660_943_207, 13_241_669_991_287));
        const HZ: i64 = 10_000_000;
        let (start, end) = (13_241_280_000_000, 13_241_680_000_000);
        // 40 ms a frame, and one of 2 s that ends within the first stand; 20 ms in the second.
        let (one, two) = (13_241_289_048_721, 13_241_660_943_207);
        let mut frames = vec![one - 19_500_000];
        while *frames.last().unwrap() < end - 400_000 {
            let last = *frames.last().unwrap();
            frames.push(last + if last < one { 20_000_000 } else if (two..two + 9_048_080).contains(&last) { 200_000 } else { 400_000 });
        }
        let c = Camera::of(&seen, start, end, &frames, HZ).unwrap();
        assert_eq!((c.still.times, c.slow), (2, 0));
        assert!((c.still.seconds - 1.389).abs() < 0.001 && (c.still.longest - 0.905).abs() < 0.001, "{c:?}");
        // The slow frame at the stand's edge stays with all its length.
        let whole = figures(&between(&frames, HZ)).unwrap();
        let kept = figures(&c.kept).unwrap();
        assert_eq!((whole.worst, kept.worst), (2000.0, 2000.0));
        assert_eq!(c.kept.len() + c.left_out_frames, whole.frames);
        assert!(c.left_out_frames >= 50 && c.left_out_seconds < c.still.seconds);
        // The quick repeated pictures lifted the rate; without them it is lower, and lower yet when their time counts.
        assert!(whole.fps > kept.fps && kept.fps > c.new_pictures().unwrap(), "{} {} {:?}", whole.fps, kept.fps, c.new_pictures());

        // The same lines over one slow frame each: nothing stood, nothing is left out.
        let slow: Vec<i64> = (0..40).map(|n| start + n * 10_000_000).collect();
        let c = Camera::of(&seen, start, end, &slow, HZ).unwrap();
        assert_eq!((c.still, c.slow, c.left_out_frames, c.kept.len()), (Tally::default(), 2, 0, 39));
        assert!(c.warnings(Some((1.0, 1.0))).is_empty());
        // Another view is left out by its own time, whatever the frames.
        let c = Camera::of(&[Seen::Elsewhere(start + 5_000_000, start + 25_000_000)], start, end, &slow, HZ).unwrap();
        assert_eq!((c.left_out_frames, c.left_out_seconds), (1, 1.0));
        assert_eq!(Camera::of(&[], start, end, &slow, HZ), None);
    }

    #[test]
    fn only_the_flights_own_view_counts() {
        let line = |n: usize| Event::parse(VIEW[n]).unwrap();
        let mut m = Machine::new(&route(true));
        m.event(1.0, &event("pass", "1", 0));
        m.event(1.0, &event("phase", "flight", 1));
        m.event(1.0, &line(0));
        m.event(1.0, &event("finish", "flyover", 2));
        m.event(1.0, &event("pass", "3", 0));
        m.event(1.0, &event("phase", "flight", 3));
        m.event(1.0, &line(1));
        m.event(1.0, &line(2));
        // One with no ticks, one the wrong way round and a name from later: passed over.
        for odd in [
            r#"{"event":"camera","name":"view_unchanged","seconds":1}"#,
            r#"{"event":"camera","name":"view_unchanged","from_ticks":9,"to_ticks":3}"#,
            r#"{"event":"camera","name":"player_view_not_back"}"#,
        ] {
            m.event(1.0, &Event::parse(odd).unwrap());
        }
        assert_eq!(m.over, None);
        assert_eq!(m.seen, [line(1).seen.unwrap(), line(2).seen.unwrap()]);
    }

    #[test]
    fn the_camera_stands_in_the_result_and_the_old_figures_stay() {
        let used = Settings::default();
        let plain = [measured(0, 20.0), measured(1, 40.0)];
        let old = Json::parse(&result_text(&route(true), &plain, Ok(()), &used, &[])).unwrap();
        assert_eq!(old.get("camera"), None);
        let mut zones = plain.clone();
        let summary = |elsewhere, late| Summary {
            unchanged_times: Some(0.0),
            elsewhere_times: Some(elsewhere),
            elsewhere_seconds: Some(elsewhere * 0.2),
            elsewhere_longest: Some(0.2),
            late_seconds: Some(late),
            remade: Some(elsewhere),
        };
        zones[0].camera = Some(Camera {
            whole: true,
            still: Tally { times: 1, seconds: 1.0, longest: 1.0 },
            summary: summary(2.0, 12.0),
            kept: vec![20.0; 50],
            left_out_frames: 50,
            left_out_seconds: 1.0,
            ..Camera::default()
        });
        zones[1].camera = Some(Camera { whole: true, summary: summary(0.0, 0.0), kept: vec![40.0; 100], ..Camera::default() });
        let new = Json::parse(&result_text(&route(true), &zones, Ok(()), &used, &[])).unwrap();
        for same in ["game", "shown", "settings", "finished", "reason", "format"] {
            assert_eq!(new.get(same), old.get(same), "{same}");
        }
        let number = |v: &Json, path: &[&str]| path.iter().try_fold(v, |v, k| v.get(k)).and_then(Json::number);
        assert_eq!(number(&new, &["camera", "still_times"]), Some(1.0));
        assert_eq!(number(&new, &["camera", "elsewhere_seconds"]), Some(0.4));
        assert_eq!(number(&new, &["camera", "left_out_frames"]), Some(50.0));
        // The means of 50 and 25, and of 25 (50 new pictures in 2 s) and 25.
        assert_eq!(number(&new, &["camera", "without_left_out", "fps"]), Some(37.5));
        assert_eq!(number(&new, &["camera", "fps_new_pictures"]), Some(25.0));
        let zone = &new.get("zones").unwrap().list()[1];
        assert_eq!(number(zone, &["camera", "still_times"]), Some(0.0));
        assert_eq!(number(zone, &["camera", "without_left_out", "fps"]), number(zone, &["fps"]));
        let told: Vec<&str> = new.get("warnings").unwrap().list().iter().filter_map(Json::text).collect();
        assert_eq!(
            told,
            [
                "The game's world stood still 1 time, 1.0 seconds in all (longest 1.0), while pictures went on. The frame rate does not show this.",
                "Another view than the route's was shown 2 times, 0.4 seconds in all.",
                "The result counts the pictures of that time too: 37.5 frames a second. Over the same time without them: 25.0.",
                "The picture was behind the route for 12.0 seconds in all.",
            ]
        );
        // One zone not watched: no sums for the run, and what was seen is still told.
        zones[1].camera = None;
        let part = Json::parse(&result_text(&route(true), &zones, Ok(()), &used, &[])).unwrap();
        assert_eq!(part.get("camera"), None);
        assert!(part.get("warnings").unwrap().list()[0].text().unwrap().contains("stood still 1 time"));
        assert!(part.get("warnings").unwrap().list().iter().any(|w| w.text().unwrap().contains("not watched in full")));
    }

    #[test]
    fn a_lost_line_is_no_clean_result() {
        const S: i64 = 1000;
        let frames: Vec<i64> = (0..=400).map(|n| n * 25).collect();
        let count = |unchanged, elsewhere| {
            Seen::Summary(Summary {
                unchanged_times: Some(unchanged),
                elsewhere_times: Some(elsewhere),
                late_seconds: Some(0.0),
                ..Summary::default()
            })
        };
        let (still, other) = (Seen::Unchanged(2000, 3000), Seen::Elsewhere(5000, 5500));
        let of = |seen: &[Seen]| Camera::of(seen, 0, 10_000, &frames, S).unwrap();
        assert!(of(&[still, other, count(1.0, 1.0)]).whole);
        assert!(of(&[count(0.0, 0.0)]).whole);
        // A line that could not be read, of either kind, or the count itself.
        for torn in [&[other, count(1.0, 1.0)][..], &[still, count(1.0, 1.0)], &[count(1.0, 0.0)], &[still, other]] {
            let camera = of(torn);
            assert!(!camera.whole, "{torn:?}");
            let zones = [
                Measured { camera: Some(of(&[still, count(1.0, 0.0)])), ..measured(0, 20.0) },
                Measured { camera: Some(camera), ..measured(1, 40.0) },
            ];
            let r = Json::parse(&result_text(&route(true), &zones, Ok(()), &Settings::default(), &[])).unwrap();
            let parts: Vec<bool> = r.get("zones").unwrap().list().iter().map(|z| z.get("camera").is_some()).collect();
            assert_eq!((r.get("camera"), &parts[..2]), (None, &[true, false][..]));
            let told: Vec<&str> = r.get("warnings").unwrap().list().iter().filter_map(Json::text).collect();
            assert!(told.iter().any(|w| w.contains("stood still")) && told.iter().any(|w| w.contains("not watched in full")), "{told:?}");
        }
        // Without the count the lines still tell of another view.
        assert_eq!(of(&[still, other]).summary.elsewhere_seconds, Some(0.5));
        assert!(of(&[still, other]).warnings(None).iter().any(|w| w.contains("shown 1 time, 0.5 seconds")));
    }

    /// A stand over a flight's start or end counts in each flight with its own part only.
    #[test]
    fn a_stand_over_a_zones_edge_is_cut() {
        let frames: Vec<i64> = (0..=800).map(|n| n * 25).collect();
        let cut = |start: i64, end: i64| {
            let own: Vec<i64> = frames.iter().copied().filter(|at| (start..=end).contains(at)).collect();
            Camera::of(&[Seen::Unchanged(9_000, 12_000)], start, end, &own, 1000).unwrap()
        };
        let (one, two, off) = (cut(0, 10_000), cut(10_000, 20_000), cut(13_000, 20_000));
        assert_eq!((one.still.seconds, one.left_out_frames, one.left_out_seconds), (1.0, 40, 1.0));
        assert_eq!((two.still.seconds, two.left_out_frames, two.left_out_seconds), (2.0, 80, 2.0));
        assert_eq!((off.still.times, off.slow, off.left_out_frames), (0, 0, 0));
        // Another view within a stand is not left out twice.
        let both = Camera::of(&[Seen::Unchanged(1_000, 3_000), Seen::Elsewhere(2_000, 4_000)], 0, 20_000, &frames, 1000).unwrap();
        assert_eq!((both.left_out_frames, both.left_out_seconds), (120, 3.0));
    }

    /// Flights read again: `LARP_TEST_BENCHMARK_REPLAY=<folder>` with
    /// `<flight>\scenario.jsonl` and `<flight>\frames.txt` (a tick a line). Their results are
    /// written to `<flight>\results`, for the launcher's own reader.
    #[test]
    fn flown_flights_are_judged_again() {
        let Some(from) = std::env::var_os("LARP_TEST_BENCHMARK_REPLAY").map(PathBuf::from) else { return };
        const HZ: i64 = 10_000_000;
        let mut flights: Vec<PathBuf> = std::fs::read_dir(&from).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        flights.sort();
        assert!(!flights.is_empty());
        for flight in flights {
            let label = flight.file_name().unwrap().to_string_lossy().into_owned();
            let events: Vec<Event> =
                Tail::default().lines(&flight.join("scenario.jsonl")).iter().map(|l| Event::parse(l).unwrap()).collect();
            let frames: Vec<i64> =
                std::fs::read_to_string(flight.join("frames.txt")).unwrap().lines().map(|l| l.parse().unwrap()).collect();
            let mut route = route(events.iter().filter(|e| e.kind == "pass").count() == 2);
            route.zones.truncate(1);
            let (mut m, mut measured) = (Machine::new(&route), Vec::new());
            for e in &events {
                let Some(f) = m.event(50.0, e).filter(|f| f.measured) else { continue };
                let at: Vec<i64> = frames.iter().copied().filter(|t| (f.start..=f.end).contains(t)).collect();
                let lines = m.seen.iter().filter(|s| matches!(s, Seen::Unchanged(..))).count();
                let camera = Camera::of(&std::mem::take(&mut m.seen), f.start, f.end, &at, HZ);
                let whole = figures(&between(&at, HZ)).unwrap();
                if let Some(c) = &camera {
                    let kept = figures(&c.kept).unwrap();
                    println!(
                        "{label}: {lines} lines, stood {} times {:.2} s longest {:.2}, slow {}; fps {:.2} low1 {:.2}; without {:.2} low1 {:.2}; new pictures {:.2}; left out {} of {} frames, {:.2} s",
                        c.still.times, c.still.seconds, c.still.longest, c.slow, whole.fps, whole.low1, kept.fps, kept.low1,
                        c.new_pictures().unwrap(), c.left_out_frames, whole.frames, c.left_out_seconds
                    );
                    assert_eq!(c.still.times + c.slow, lines, "{label}");
                    assert!(c.whole, "{label}");
                    assert_eq!(c.kept.len() + c.left_out_frames, whole.frames);
                    assert!(c.new_pictures().unwrap() <= whole.fps + 1e-9);
                }
                assert_eq!(camera.is_some(), label.starts_with("m-"), "{label}");
                measured.push(Measured { zone: f.zone, times: between(&at, HZ), camera, card: Card::default(), shown: None });
            }
            let over = m.over.clone().unwrap();
            println!("{label}: {over:?}");
            assert_eq!(over.is_ok(), !measured.is_empty(), "{label}");
            let text = result_text(&route, &measured, over.as_ref().map(|()| ()).map_err(String::as_str), &Settings::default(), &[]);
            std::fs::create_dir_all(flight.join("results")).unwrap();
            write_lasting(&flight.join("results").join("result.json"), &text).unwrap();
        }
    }

    /// The process may end at any moment: what is on the disk then.
    #[test]
    fn a_crash_leaves_the_zones_done_and_where_it_was() {
        let mut m = Machine::new(&route(true));
        assert_eq!(m.place(), "before the flight began");
        assert_eq!(m.cut_off(), "The game ended before the flight began.");
        m.event(65.0, &event("anchor", "player", 0));
        m.event(65.0, &event("pass", "1", 0));
        assert_eq!(m.place(), "in Island road (the warm-up)");
        m.event(200.0, &event("pass", "4", 0));
        assert_eq!(m.place(), "in House");

        let dir = Folder::new("crash");
        let run = Run {
            results: dir.0.clone(),
            events: dir.0.join("flight"),
            hook: dir.0.join("hook"),
            route: route(true),
            began: Instant::now(),
            state: Mutex::new(State {
                machine: m,
                measured: vec![measured(0, 20.0)],
                warnings: vec!["w".to_owned()],
                generation: None,
            }),
        };
        std::fs::create_dir_all(&run.events).unwrap();
        std::fs::create_dir_all(run.hook.join("shvi")).unwrap();
        std::fs::write(run.hook.join("shvi").join("shvi.log"), "x").unwrap();
        provisional(&run);
        assert!(run.events.join("shvi.log").is_file(), "the hook's log goes with title\\");
        let file = dir.0.join("result.json");
        let read = || Json::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let kept = read();
        assert_eq!(kept.get("provisional"), Some(&Json::Bool(true)));
        assert_eq!(kept.get("format").and_then(Json::text), Some(RESULT_FORMAT));
        assert_eq!(kept.get("finished"), Some(&Json::Bool(false)));
        assert_eq!(kept.get("reason").and_then(Json::text), Some("The game ended in House, before the benchmark was finished."));
        assert_eq!(kept.get("zones").unwrap().list()[0].get("fps").and_then(Json::number), Some(50.0));

        // The title started itself again: the zone stays, the reason is that, and nothing is flown.
        assert!(already_begun(&dir.0, true));
        let again = read();
        assert_eq!(again.get("provisional"), None);
        assert!(again.get("reason").and_then(Json::text).unwrap().contains("started itself again"));
        assert_eq!(again.get("zones"), kept.get("zones"));
        // A final result is never touched by a later process.
        let last = std::fs::read(&file).unwrap();
        assert!(already_begun(&dir.0, true) && already_begun(&dir.0, false));
        assert_eq!(std::fs::read(&file).unwrap(), last);

        // The end writes over the provisional one, and nothing provisional comes after it.
        finish(&run, Err("The graphics card stopped answering in House."));
        let end = read();
        assert_eq!((end.get("provisional"), end.get("zones")), (None, kept.get("zones")));
        assert_eq!(end.get("reason").and_then(Json::text), Some("The graphics card stopped answering in House."));
        provisional(&run);
        finish(&run, Err("later"));
        assert_eq!(read(), end);

        let fresh = Folder::new("fresh");
        assert!(!already_begun(&fresh.0, false));
        assert!(already_begun(&fresh.0, true));
        assert!(std::fs::read_to_string(fresh.0.join("result.json")).unwrap().contains("started itself again"));
    }

    /// Writes results as a run does into the folder `LARP_TEST_BENCHMARK_WRITE`,
    /// for a check with the launcher's own reader.
    #[test]
    fn results_for_the_launchers_reader() {
        let Some(to) = std::env::var_os("LARP_TEST_BENCHMARK_WRITE").map(PathBuf::from) else { return };
        let used = Settings { output: "3440x1440".to_owned(), cap: Some(30.0), ..Settings::default() };
        let zones = [measured(0, 20.0), measured(1, 40.0)];
        for (name, text) in [
            ("provisional", provisional_text(&route(true), &zones[..1], "The game ended in House, before the benchmark was finished.", &used, &[])),
            ("finished", result_text(&route(true), &zones, Ok(()), &used, &[])),
        ] {
            let results = to.join(name).join("results");
            std::fs::create_dir_all(&results).unwrap();
            write_lasting(&results.join("result.json"), &text).unwrap();
        }
    }

    #[test]
    fn the_player_is_told_how_long_it_takes() {
        let mut m = Machine::new(&route(true));
        // Two laps of 60 and 46 s with 14 s before each, and the start: 268 + 90 s.
        assert_eq!(m.status(1.0, 0).1, "Starting the game. The benchmark takes about 6 minutes");
        m.event(65.0, &event("anchor", "player", 0));
        m.event(65.0, &event("pass", "1", 0));
        assert_eq!(m.status(65.0, 0).1, "Warm-up, not measured: Island road (1 of 2), about 5 min left");
        m.event(300.0, &event("pass", "4", 0));
        m.event(314.0, &event("phase", "flight", 0));
        assert_eq!(m.status(359.0, 0).1, "House (2 of 2), about 1 min left");
        assert_eq!(m.status(900.0, 0).1, "House (2 of 2), about 1 min left");
    }

    #[test]
    fn missing_graphics_settings_are_noticed() {
        let dir = Folder::new("graphics");
        assert!(!graphics_settings_missing(&dir.0), "no title's folder at all is another fault");
        let title = dir.0.join("7952987A");
        std::fs::create_dir_all(title.join("saves")).unwrap();
        assert!(graphics_settings_missing(&dir.0));
        std::fs::create_dir_all(title.join("storage").join("settings")).unwrap();
        std::fs::write(title.join("storage").join("settings").join("settings.xml"), "x").unwrap();
        assert!(!graphics_settings_missing(&dir.0));
    }

    #[test]
    fn no_folder_or_name_gets_into_the_result() {
        let vars = [
            ("LARP_UPSCALER", "dlss"),
            ("LARP_GAMERTAG", "someone"),
            ("LARP_DATA_DIR", "C:\\Users\\someone\\x"),
            ("LARP_GAME_DIR", "games/x"),
            ("PATH", "x"),
            ("LARP_BENCHMARK", "x"),
        ];
        let kept = switches(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        assert_eq!(kept.into_keys().collect::<Vec<_>>(), ["LARP_UPSCALER"]);
    }

    #[test]
    fn a_reader_sees_whole_files_only() {
        let dir = Folder::new("atomic");
        let path = dir.0.join("status.json");
        write_whole(&path, &status_text("loading", "a", 0.0)).unwrap();
        let reading = {
            let path = path.clone();
            std::thread::spawn(move || {
                (0..2000).filter(|_| std::fs::read_to_string(&path).is_ok_and(|t| Json::parse(&t).is_err())).count()
            })
        };
        for n in 0..200 {
            write_whole(&path, &status_text("flying", &"x".repeat(n * 40), n as f64 / 200.0)).unwrap();
        }
        assert_eq!(reading.join().unwrap(), 0, "a part of a file was read");
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1, "the other name is gone");
        let last = Json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(last.get("stage").and_then(Json::text), Some("flying"));
        assert_eq!(last.get("done").and_then(Json::number), Some(0.995));
        assert!(write_whole(&dir.0.join("none").join("x.json"), "x").is_err());
    }

    #[test]
    fn a_file_is_followed_by_whole_lines() {
        use std::io::Write;
        let dir = Folder::new("tail");
        let path = dir.0.join("scenario.jsonl");
        let mut tail = Tail::default();
        assert!(tail.lines(&path).is_empty());
        let mut file = std::fs::File::create(&path).unwrap();
        write!(file, "one\r\n\ntw").unwrap();
        assert_eq!(tail.lines(&path), ["one"]);
        assert!(tail.lines(&path).is_empty());
        write!(file, "o\nthree\n").unwrap();
        assert_eq!(tail.lines(&path), ["two", "three"]);
    }

    #[test]
    fn only_the_packages_own_files_are_laid_out() {
        assert_eq!(sha256(b"abc").as_deref(), Some(HASH));
        let dir = Folder::new("files");
        let (assets, hook) = (dir.0.join("assets"), dir.0.join("title").join("hook"));
        for path in NEEDED.iter().chain(&["paths/house.csv"]) {
            let to = assets.join(path);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, "abc").unwrap();
        }
        let files = route(true).files;
        lay_out(&assets, &files, &hook).unwrap();
        for there in ["xinput1_4.dll", "shvi/shvi_core.dll", "shvi/plugins/benchmark_flyover.asi", "shvi/overlay.off", "paths/house.csv"] {
            assert!(hook.join(there).is_file(), "{there}");
        }
        std::fs::write(assets.join("hook/shvi/shvi_core.dll"), "abd").unwrap();
        let why = lay_out(&assets, &files, &hook).unwrap_err();
        assert!(why.contains("damaged (hook/shvi/shvi_core.dll)"), "{why}");
        std::fs::remove_file(assets.join("paths/house.csv")).unwrap();
        std::fs::write(assets.join("hook/shvi/shvi_core.dll"), "abc").unwrap();
        assert!(lay_out(&assets, &files, &hook).unwrap_err().contains("missing (paths/house.csv"));
    }

    #[test]
    fn a_plain_path_reaches_the_plugin_as_it_is() {
        let dir = Folder::new("path");
        assert_eq!(plugin_path(&dir.0).map(PathBuf::from), Some(dir.0.clone()));
        // Far too long, and nothing with a short name.
        assert_eq!(plugin_path(&dir.0.join("x".repeat(300))), None);
    }

    #[test]
    fn a_run_never_uses_the_players_own_data() {
        let dir = Folder::new("data");
        let (run, title, real) = (dir.0.join("run-1"), dir.0.join("run-1").join("title"), dir.0.join("data"));
        std::fs::create_dir_all(&title).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        assert!(own_data(&run, Some(&title)));
        for other in [None, Some(real.clone()), Some(run.clone()), Some(title.join("..").join("..").join("data")), Some(run.join("none"))] {
            assert!(!own_data(&run, other.as_deref()), "{other:?}");
        }
    }

    #[test]
    fn a_failure_before_the_start_leaves_a_result() {
        let dir = Folder::new("failure");
        write_failure(&dir.0, "No files.");
        let read = |name: &str| Json::parse(&std::fs::read_to_string(dir.0.join(name)).unwrap()).unwrap();
        assert_eq!(read("result.json").get("reason").and_then(Json::text), Some("No files."));
        assert_eq!(read("status.json").get("stage").and_then(Json::text), Some("stopped"));
    }

    /// The package's own route file, where it was made (`tools/benchmark-assets.py`):
    /// `LARP_TEST_BENCHMARK_ASSETS=<its folder>`.
    #[test]
    fn the_packages_route_is_good() {
        let Some(assets) = std::env::var_os("LARP_TEST_BENCHMARK_ASSETS").map(PathBuf::from) else { return };
        let route = Route::parse(&std::fs::read_to_string(assets.join("benchmark.json")).unwrap()).unwrap();
        let dir = Folder::new("package");
        lay_out(&assets, &route.files, &dir.0.join("hook")).unwrap();
        assert_eq!(route.zones.len(), 6);
    }

    /// A flight's own files, read again: `LARP_TEST_BENCHMARK_FLIGHT=<scenario.jsonl>;<shvi.log>`.
    #[test]
    fn a_flown_flight_is_followed_to_its_end() {
        let Ok(files) = std::env::var("LARP_TEST_BENCHMARK_FLIGHT") else { return };
        let (events, log) = files.split_once(';').unwrap();
        let mut m = Machine::new(&route(false));
        Tail::default().lines(Path::new(log)).iter().for_each(|l| m.log_line(40.0, l));
        assert!(m.plugin && m.world && m.ready.is_some(), "{:?}", m.over);
        let events = Tail::default().lines(Path::new(events));
        let flown: Vec<Flown> = events.iter().filter_map(|l| m.event(50.0, &Event::parse(l).unwrap())).collect();
        assert!(!flown.is_empty() && flown.iter().all(|f| f.end - f.start > 40 * 10_000_000), "{flown:?}");
        assert_eq!(m.over, Some(Ok(())));
    }
}
