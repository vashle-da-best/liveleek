//! The decoded-result store: the bytes a BCPack request with a file source
//! decoded to, kept across runs so that the same request again is a read
//! of the store and a copy, with no inflate and no BCPack decode.
//!
//! An entry is keyed by what decides its bytes: the file as the title
//! opened it (its path, size and modification time), the source offset and
//! size, the size between the zlib and BCPack stages (with zlib), the
//! options' decoding bits and the destination size. A request from a
//! memory source is never served, and a decode that failed is never
//! stored.
//!
//! Two files in `dstorage` of the cache: `data.bin`, records appended one
//! after another (magic, path length, key, path, decoded bytes), and
//! `index.bin`, one fixed record per entry (key, where its data record
//! starts, its lengths, the decoded bytes' CRC-32, the record's own CRC-32),
//! written after the data record. Both start with the store's identity: a
//! magic and the BLAKE3 of the store's format, the BCPack decoder's source
//! and tables, and this module's sources; another identity empties both.
//! At the start the index is read whole: a record whose CRC fails or that
//! points past the data is ignored, a torn record at the end and data no
//! record names (a run killed while writing) are cut off. A hit reads the
//! record and checks its magic, key, path and CRC before it is served; one
//! that fails is dropped from the index and decoded again.
//!
//! Entries are written by one thread from a queue of at most 256 MiB of
//! decoded bytes; a result that does not fit is not stored (counted). The
//! data ends at `LARP_DSTORAGE_CACHE_GB` (256 by default), or sooner where
//! more would leave its drive with less than [`KEEP_FREE`] free ([`Room`]).
//!
//! At that end the store turns over (1.3.58; [`turn`]): the writer goes back
//! to the start of the data and writes over the oldest records, which are
//! let go as it reaches them, so the store follows where the title is played
//! instead of holding only what it saw first. Before, it stopped storing
//! there, and every texture not yet in it was decoded each time it streamed
//! in. The two files' layout does not change for it. An index record whose
//! data a later record lies over is ignored when the index is read (records
//! are read in the order they were written), and an index with more such
//! records than live ones is written anew ([`rewrite_index`]). A hit is
//! checked as before, so a record written over while it is read is a miss.
//! `LARP_DSTORAGE_TURNOVER=0`: nothing more is stored at the end, as before.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::OpenOptions;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};

use super::{BCPACK, MEMORY_SOURCE, Request, ZLIB};

/// `LARP_DSTORAGE_CACHE_CHECK=1`, diagnostics builds: a hit is decoded
/// as well and the two compared.
pub(crate) fn check() -> bool {
    static CHECK: OnceLock<bool> = OnceLock::new();
    cfg!(feature = "diagnostics")
        && *CHECK.get_or_init(|| std::env::var_os("LARP_DSTORAGE_CACHE_CHECK").is_some_and(|v| v == "1"))
}

const MAGIC: &[u8; 16] = b"larp dstorage\0\0\0";
/// The layout of the two files.
const FORMAT: u32 = 1;
/// Magic and identity.
const HEADER: u64 = 48;
const KEY: usize = 48;
/// Key, data offset, path length, decoded length, decoded CRC, own CRC.
const INDEX_RECORD: usize = KEY + 8 + 4 + 4 + 4 + 4;
const RECORD_MAGIC: u32 = u32::from_le_bytes(*b"LDSR");
/// Magic, path length, key.
const RECORD_HEAD: usize = 4 + 4 + KEY;
/// Decoded bytes waiting for the writer.
const QUEUE_BYTES: u64 = 256 << 20;
const DEFAULT_CAP_GB: u64 = 256;
/// What the store leaves free on its drive: the rest of the cache, the
/// logs and a page file on the same drive need room too, and a full drive
/// fails far from the store (#5223).
const KEEP_FREE: u64 = 10 << 30;
/// Bytes stored between two looks at the drive's free space.
const LOOK_EVERY: u64 = 256 << 20;
/// Largest thread-local read/write scratch buffer retained between requests.
const SCRATCH_RETAIN_CAP: usize = 8 << 20;
/// Payloads up to this size are merged with their record header into one write.
const WRITE_MERGE_MAX: usize = 16 << 10;
/// Records read per chunk when loading `index.bin` at startup (~64 KiB).
const INDEX_CHUNK_RECORDS: usize = 910;

const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;

/// Not opened yet, being read, serving, or failed to open (nothing served
/// or stored).
const OFF: u8 = 0;
const LOADING: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;
static STATE: AtomicU8 = AtomicU8::new(OFF);
/// Cleared when a write fails or the cap is reached: nothing more is stored.
static WRITING: AtomicBool = AtomicBool::new(true);
static FULL: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicU64 = AtomicU64::new(0);

// Counts since the last report (the last two are the store's size).
static HITS: AtomicU64 = AtomicU64::new(0);
static HIT_BYTES: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static BAD: AtomicU64 = AtomicU64::new(0);
static MEMORY: AtomicU64 = AtomicU64::new(0);
static UNREADY: AtomicU64 = AtomicU64::new(0);
static UNKNOWN_FILE: AtomicU64 = AtomicU64::new(0);
static STORED: AtomicU64 = AtomicU64::new(0);
static STORED_BYTES: AtomicU64 = AtomicU64::new(0);
static DUPLICATES: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static OVER_CAP: AtomicU64 = AtomicU64::new(0);
/// Records let go to make room for newer ones ([`turn`]).
static TURNED: AtomicU64 = AtomicU64::new(0);
/// The store has turned over in this run (said once).
static TURNING: AtomicBool = AtomicBool::new(false);
/// An index is written anew at the start when it holds this many records
/// of data since written over, and more of them than live ones.
const INDEX_SLACK: usize = 1024;
static CHECKED: AtomicU64 = AtomicU64::new(0);
static DIFFERENT: AtomicU64 = AtomicU64::new(0);
static ENTRIES: AtomicU64 = AtomicU64::new(0);
static DATA_END: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut h = self.0;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        h
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

type IndexMap = HashMap<Key, Loc, BuildHasherDefault<KeyHasher>>;

struct Store {
    data: PathBuf,
    cap: u64,
    /// At the data's end the oldest records make room (`LARP_DSTORAGE_TURNOVER`).
    turnover: bool,
    /// By the exact 48-byte request key: where the entry's data record is.
    index: RwLock<IndexMap>,
    queue: Mutex<VecDeque<Entry>>,
    wake: Condvar,
}

impl Store {
    fn new(dir: &Path, cap: u64) -> Self {
        Self {
            data: dir.join("data.bin"),
            cap,
            turnover: true,
            index: RwLock::new(IndexMap::default()),
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Loc {
    offset: u64,
    path_len: u32,
    len: u32,
    crc: u32,
}

impl Loc {
    fn record_len(&self) -> u64 {
        (RECORD_HEAD + self.path_len as usize + self.len as usize) as u64
    }
}

struct Entry {
    key: Key,
    path: Box<str>,
    bytes: Kept,
}

static STORE: OnceLock<Store> = OnceLock::new();

/// Whether a value of `LARP_DSTORAGE_TURNOVER` leaves the turning over on:
/// all but `0`, `off` and `false`.
fn turnover_for(raw: Option<&str>) -> bool {
    !raw.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"))
}

fn parse_cap_bytes(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_CAP_GB)
        .saturating_mul(1 << 30)
}

/// Disables further writes and drops any queued entries under `store.queue`'s
/// lock so no racing producer can push an entry after the queue is cleared.
fn stop_writing_with(store: &Store, writing: &AtomicBool) {
    let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
    writing.store(false, Release);
    queue.clear();
}

/// Marks store startup as failed, disables writes, and drains any entries
/// queued while `STATE == LOADING` so their decoded buffers are not leaked
/// for the rest of the process lifetime.
fn fail_open_with(store: &Store, state: &AtomicU8, writing: &AtomicBool) {
    state.store(FAILED, Release);
    stop_writing_with(store, writing);
}

/// Enqueues `entry` if writing is still enabled under `store.queue`'s lock.
/// Returns `false` (dropping `entry` immediately) once `stop_writing_with`
/// has disabled writes.
fn enqueue_entry(store: &Store, writing: &AtomicBool, entry: Entry) -> bool {
    let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
    if !writing.load(Acquire) {
        return false;
    }
    queue.push_back(entry);
    drop(queue);
    store.wake.notify_one();
    true
}

/// Keeps decoded results in `dir` (a folder of the cache) across runs. The
/// store is read on a thread of its own; until it is, nothing is served.
pub(crate) fn open(dir: PathBuf) {
    let cap = parse_cap_bytes(std::env::var("LARP_DSTORAGE_CACHE_GB").ok().as_deref());
    let mut store = Store::new(&dir, cap);
    store.turnover = turnover_for(std::env::var("LARP_DSTORAGE_TURNOVER").ok().as_deref());
    if STORE.set(store).is_err() {
        return;
    }
    STATE.store(LOADING, Release);
    let started = std::thread::Builder::new()
        .name("dstorage store".into())
        .spawn(move || {
            crate::modules::placement::background_thread();
            let Some(store) = STORE.get() else { return };
            match load(store, &dir) {
                Ok(files) => {
                    STATE.store(READY, Release);
                    write(store, files);
                }
                Err(error) => {
                    fail_open_with(store, &STATE, &WRITING);
                    tracing::warn!(dir = %dir.display(), %error, "dstorage store: cannot be opened; nothing is stored or served");
                }
            }
        });
    if started.is_err() {
        if let Some(store) = STORE.get() {
            fail_open_with(store, &STATE, &WRITING);
        } else {
            STATE.store(FAILED, Release);
            WRITING.store(false, Release);
        }
    }
}

/// The store's identity: its format and the decoder (its source and
/// tables), which fix an entry's bytes. A change to what a key means or
/// to the stages before the decoder (`super::unpacked_source`) raises
/// [`FORMAT`].
fn identity() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&FORMAT.to_le_bytes());
    for part in larp_formats::bcpack::IDENTITY {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    // the A/B switch changes what the decoder writes for BC7
    hash.update(&[u8::from(larp_formats::bcpack::old_bc7_reading())]);
    *hash.finalize().as_bytes()
}

/// A data record in the file: where it starts, its length, its key.
#[derive(Clone, Copy)]
struct Placed {
    offset: u64,
    len: u64,
    key: Key,
}

/// The live records by where they start: their length and key.
type Lying = BTreeMap<u64, (u64, Key)>;

/// Lets go of the record of `lying` that starts at `at`, and of its key in
/// `map` if the key still names that record.
fn forget(lying: &mut Lying, map: &mut IndexMap, at: u64) {
    if let Some((_, key)) = lying.remove(&at)
        && map.get(&key).is_some_and(|loc| loc.offset == at)
    {
        map.remove(&key);
    }
}

/// Lets go of the records of `lying` that lie in `from..to`, where a later
/// record was written; how many.
fn lie_over(lying: &mut Lying, map: &mut IndexMap, from: u64, to: u64) -> u64 {
    // At most one record starts before `from` and reaches into it.
    let before = lying.range(..from).next_back().filter(|&(&at, &(len, _))| at + len > from).map(|(&at, _)| at);
    let gone: Vec<u64> = before.into_iter().chain(lying.range(from..to).map(|(&at, _)| at)).collect();
    for &at in &gone {
        forget(lying, map, at);
    }
    gone.len() as u64
}

/// The open data and index files, where the writer is in each, and what the
/// data holds.
struct Files {
    data: std::fs::File,
    index: std::fs::File,
    /// Where the next data record goes: the end of the newest one.
    data_end: u64,
    index_end: u64,
    /// Where the data ends: the data file's length. `data_end` until the
    /// store has turned over.
    high: u64,
    /// The live records in the order the writer reaches them: those from
    /// `data_end` on (the oldest, of the turn before), then those before it.
    order: VecDeque<Placed>,
    /// The drive's room, looked at when the data grows; `None`: not asked
    /// (the writer sets it; tests leave it).
    room: Option<Room>,
}

impl Files {
    /// Lets go of the records that start in `from..to`, which are at the
    /// front of `order`: the next record is written there.
    fn let_go(&mut self, store: &Store, from: u64, to: u64) {
        let mut gone = Vec::new();
        while let Some(placed) = self.order.front().copied()
            && placed.offset >= from
            && placed.offset < to
        {
            gone.push(placed);
            self.order.pop_front();
        }
        if gone.is_empty() {
            return;
        }
        let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
        for placed in &gone {
            if index.get(&placed.key).is_some_and(|loc| loc.offset == placed.offset) {
                index.remove(&placed.key);
            }
        }
        ENTRIES.store(index.len() as u64, Relaxed);
        TURNED.fetch_add(gone.len() as u64, Relaxed);
    }

    /// Back to the start of the data ([`Turn::Wrap`]): the records from the
    /// writer's place to the data's end are the oldest and are let go, and
    /// the file is cut where they began.
    fn wrap(&mut self, store: &Store) -> std::io::Result<()> {
        let head = self.data_end;
        self.let_go(store, head, u64::MAX);
        if self.high > head {
            self.data.set_len(head)?;
            self.high = head;
        }
        self.data_end = HEADER;
        if !TURNING.swap(true, Relaxed) {
            tracing::info!(
                cap_gb = store.cap >> 30,
                gb = format_args!("{:.2}", self.high as f64 / (1u64 << 30) as f64),
                "dstorage store: at its end; it turns over from here, the oldest entries making room for new ones (LARP_DSTORAGE_TURNOVER=0: nothing more is stored instead)"
            );
        }
        Ok(())
    }
}

/// What the writer does with a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// Written where the writer is.
    Append,
    /// Written at the start of the data, over the oldest records.
    Wrap,
    /// Not stored; `cap`: for the cap, else for the drive's room.
    Refuse { cap: bool },
}

/// Where a record of `len` bytes goes, with the writer at `head` and the
/// data ending at `high`: where it is if the record ends under `cap` there,
/// else (with `turnover`) at the start of the data. `room(end, more)`: whether the drive
/// takes `more` bytes after `end`, asked only where the data would grow.
fn turn(head: u64, high: u64, len: u64, cap: u64, turnover: bool, room: &mut dyn FnMut(u64, u64) -> bool) -> Turn {
    let mut fits = |at: u64| {
        let end = at.saturating_add(len);
        end <= cap && (end <= high || room(high, end - high))
    };
    if fits(head) {
        Turn::Append
    } else if turnover && head > HEADER && fits(HEADER) {
        Turn::Wrap
    } else {
        Turn::Refuse { cap: head.saturating_add(len) > cap }
    }
}

/// How far the data may grow and still leave [`KEEP_FREE`] on the drive,
/// as of the last look at its free space; looked at again once
/// [`LOOK_EVERY`] more is stored. A drive whose free space cannot be
/// asked takes nothing more.
struct Room {
    /// Where the data may end.
    limit: u64,
    /// Where the data ends when the free space is looked at again.
    look_at: u64,
}

impl Room {
    /// Nothing looked at yet: the first entry looks.
    fn new() -> Self {
        Self { limit: 0, look_at: 0 }
    }

    /// Whether `len` more bytes after `end` leave the drive [`KEEP_FREE`],
    /// with `free` asked when it is time to look.
    fn allows(&mut self, end: u64, len: u64, free: impl FnOnce() -> Option<u64>) -> bool {
        let after = end.saturating_add(len);
        if after > self.look_at {
            self.limit = free().map_or(end, |free| end.saturating_add(free.saturating_sub(KEEP_FREE)));
            self.look_at = end.saturating_add(LOOK_EVERY);
        }
        after <= self.limit
    }
}

fn read_all_at(file: &std::fs::File, mut out: &mut [u8], mut at: u64) -> std::io::Result<()> {
    while !out.is_empty() {
        match file.seek_read(out, at)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => {
                out = &mut out[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

fn write_all_at(file: &std::fs::File, mut bytes: &[u8], mut at: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        match file.seek_write(bytes, at)? {
            0 => return Err(std::io::ErrorKind::WriteZero.into()),
            n => {
                bytes = &bytes[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

/// Opens the two files (emptied if another identity made them) and reads
/// the index.
fn load(store: &Store, dir: &Path) -> std::io::Result<Files> {
    let open = |name: &str| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            // A second process does not write the same store.
            .share_mode(FILE_SHARE_READ)
            .open(dir.join(name))
    };
    let (data, index) = (open("data.bin")?, open("index.bin")?);
    let mut header = [0u8; HEADER as usize];
    header[..16].copy_from_slice(MAGIC);
    header[16..].copy_from_slice(&identity());
    let ours = |file: &std::fs::File| {
        let mut found = [0u8; HEADER as usize];
        read_all_at(file, &mut found, 0).is_ok() && found == header
    };
    if !(ours(&data) && ours(&index)) {
        let had = data.metadata()?.len();
        data.set_len(0)?;
        index.set_len(0)?;
        write_all_at(&data, &header, 0)?;
        write_all_at(&index, &header, 0)?;
        tracing::info!(
            dir = %dir.display(),
            emptied_mb = had >> 20,
            "dstorage store: new (another decoder, format or none before)"
        );
        return Ok(Files {
            data,
            index,
            data_end: HEADER,
            index_end: HEADER,
            high: HEADER,
            order: VecDeque::new(),
            room: None,
        });
    }
    let data_len = data.metadata()?.len();
    let index_len = index.metadata()?.len();
    let whole = (index_len - HEADER) as usize / INDEX_RECORD;
    let mut map = IndexMap::with_capacity_and_hasher(whole, Default::default());
    // The live records by where they lie: what a later record was written
    // over (a store that has turned over) is found there and let go.
    let mut lying = Lying::new();
    let (mut head, mut bad, mut over) = (HEADER, 0u64, 0u64);
    let mut chunk = vec![0u8; INDEX_CHUNK_RECORDS.min(whole.max(1)) * INDEX_RECORD];
    let mut remaining = whole;
    let mut at = HEADER;
    while remaining > 0 {
        let take = remaining.min(INDEX_CHUNK_RECORDS);
        let bytes = take * INDEX_RECORD;
        read_all_at(&index, &mut chunk[..bytes], at)?;
        for record in chunk[..bytes].chunks_exact(INDEX_RECORD) {
            let word = |off: usize| u32::from_le_bytes(record[off..off + 4].try_into().unwrap_or_default());
            let own = word(INDEX_RECORD - 4);
            let loc = Loc {
                offset: u64::from_le_bytes(record[KEY..KEY + 8].try_into().unwrap_or_default()),
                path_len: word(KEY + 8),
                len: word(KEY + 12),
                crc: word(KEY + 16),
            };
            if zlib_rs::crc32::crc32(0, &record[..INDEX_RECORD - 4]) != own
                || loc.offset < HEADER
                || loc.offset.saturating_add(loc.record_len()) > data_len
            {
                bad += 1;
                continue;
            }
            let key = Key(record[..KEY].try_into().unwrap_or([0; KEY]));
            let end = loc.offset + loc.record_len();
            over += lie_over(&mut lying, &mut map, loc.offset, end);
            // A later record of a key (one stored again after a bad read) wins.
            if let Some(was) = map.insert(key, loc)
                && was.offset != loc.offset
            {
                lying.remove(&was.offset);
            }
            lying.insert(loc.offset, (loc.record_len(), key));
            // Records are read in the order they were written: the last is
            // the newest, and the writer goes on after it.
            head = end;
        }
        remaining -= take;
        at += bytes as u64;
    }
    let index_end = HEADER + (whole * INDEX_RECORD) as u64;
    if index_len > index_end {
        index.set_len(index_end)?;
    }
    // A cap set lower than the data: what lies past it is let go.
    let past: Vec<u64> = lying.iter().filter(|&(&at, &(len, _))| at + len > store.cap).map(|(&at, _)| at).collect();
    for &at in &past {
        forget(&mut lying, &mut map, at);
    }
    let high = lying.last_key_value().map_or(HEADER, |(&at, &(len, _))| at + len);
    let head = head.min(high);
    if data_len > high {
        data.set_len(high)?;
    }
    let order: VecDeque<Placed> =
        lying.range(head..).chain(lying.range(..head)).map(|(&offset, &(len, key))| Placed { offset, len, key }).collect();
    let dead = whole - order.len();
    let (index, index_end, rewritten) = if dead > order.len().max(INDEX_SLACK) {
        rewrite_index(dir, index, index_end, &header, &order, &map, &open)?
    } else {
        (index, index_end, false)
    };
    ENTRIES.store(map.len() as u64, Relaxed);
    DATA_END.store(high, Relaxed);
    tracing::info!(
        dir = %dir.display(),
        entries = map.len(),
        mb = high >> 20,
        cap_gb = store.cap >> 30,
        turnover = store.turnover,
        writer_at_mb = head >> 20,
        bad_records = bad,
        written_over = over,
        past_the_cap = past.len(),
        index_written_anew = rewritten,
        torn_index_bytes = index_len - (HEADER + (whole * INDEX_RECORD) as u64),
        unindexed_data_bytes = data_len.saturating_sub(high),
        "dstorage store: read"
    );
    *store.index.write().unwrap_or_else(|e| e.into_inner()) = map;
    Ok(Files {
        data,
        index,
        data_end: head,
        index_end,
        high,
        order,
        room: None,
    })
}

/// An entry's record of the index.
fn index_record(key: &Key, loc: Loc) -> [u8; INDEX_RECORD] {
    let mut record = [0u8; INDEX_RECORD];
    record[..KEY].copy_from_slice(&key.0);
    record[KEY..KEY + 8].copy_from_slice(&loc.offset.to_le_bytes());
    record[KEY + 8..KEY + 12].copy_from_slice(&loc.path_len.to_le_bytes());
    record[KEY + 12..KEY + 16].copy_from_slice(&loc.len.to_le_bytes());
    record[KEY + 16..KEY + 20].copy_from_slice(&loc.crc.to_le_bytes());
    let own = zlib_rs::crc32::crc32(0, &record[..INDEX_RECORD - 4]);
    record[INDEX_RECORD - 4..].copy_from_slice(&own.to_le_bytes());
    record
}

/// Writes the index anew with the live records only, oldest first, so that
/// it does not grow by every record the store has turned over: beside the
/// old one (`index.new`), then in its place by one rename. On a failure
/// before the rename the old index stays as it was. The file, its end, and
/// whether it is the new one.
fn rewrite_index(
    dir: &Path,
    index: std::fs::File,
    index_end: u64,
    header: &[u8],
    order: &VecDeque<Placed>,
    map: &IndexMap,
    open: &dyn Fn(&str) -> std::io::Result<std::fs::File>,
) -> std::io::Result<(std::fs::File, u64, bool)> {
    let mut bytes = Vec::with_capacity(header.len() + order.len() * INDEX_RECORD);
    bytes.extend_from_slice(header);
    for placed in order {
        if let Some(loc) = map.get(&placed.key).filter(|loc| loc.offset == placed.offset) {
            bytes.extend_from_slice(&index_record(&placed.key, *loc));
        }
    }
    let new = dir.join("index.new");
    let written = std::fs::File::create(&new).and_then(|file| {
        write_all_at(&file, &bytes, 0)?;
        file.sync_all()
    });
    if let Err(error) = written {
        let _ = std::fs::remove_file(&new);
        tracing::debug!(%error, "dstorage store: the index was not written anew");
        return Ok((index, index_end, false));
    }
    // Windows renames over a file only when no one holds it open.
    drop(index);
    let renamed = std::fs::rename(&new, dir.join("index.bin"));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    let index = open("index.bin")?;
    Ok(match renamed {
        Ok(()) => (index, bytes.len() as u64, true),
        Err(_) => (index, index_end, false),
    })
}

enum WriteOutcome {
    Stored,
    Duplicate,
    OverCap,
    /// The drive has no room for it ([`Room`]).
    DriveFull,
    Oversized,
}

/// Writes one entry where [`turn`] puts it and publishes it into
/// `store.index`, reusing `write_buf` across calls to avoid per-entry heap
/// allocations and extra `seek_write` syscalls. The records lying where it
/// goes are let go first.
fn append_entry(
    store: &Store,
    files: &mut Files,
    entry: &Entry,
    write_buf: &mut Vec<u8>,
) -> std::io::Result<WriteOutcome> {
    if store.index.read().unwrap_or_else(|e| e.into_inner()).contains_key(&entry.key) {
        return Ok(WriteOutcome::Duplicate);
    }
    let bytes = &entry.bytes.0;
    let (Ok(path_len), Ok(len)) = (u32::try_from(entry.path.len()), u32::try_from(bytes.len())) else {
        return Ok(WriteOutcome::Oversized);
    };
    let mut loc = Loc {
        offset: files.data_end,
        path_len,
        len,
        crc: zlib_rs::crc32::crc32(0, bytes),
    };
    let record_len = loc.record_len();
    let turn = {
        let dir = store.data.parent().unwrap_or(Path::new(""));
        let room = &mut files.room;
        turn(files.data_end, files.high, record_len, store.cap, store.turnover, &mut |end, more| {
            room.as_mut().is_none_or(|room| room.allows(end, more, || crate::modules::storage::disk_free(dir)))
        })
    };
    match turn {
        Turn::Append => {}
        Turn::Wrap => {
            files.wrap(store)?;
            loc.offset = HEADER;
        }
        Turn::Refuse { cap: true } => return Ok(WriteOutcome::OverCap),
        Turn::Refuse { cap: false } => return Ok(WriteOutcome::DriveFull),
    }
    files.let_go(store, loc.offset, loc.offset + record_len);
    let head_len = RECORD_HEAD + entry.path.len();
    let merge = bytes.len() <= WRITE_MERGE_MAX;
    write_buf.clear();
    write_buf.reserve(if merge { head_len + bytes.len() } else { head_len });
    write_buf.extend_from_slice(&RECORD_MAGIC.to_le_bytes());
    write_buf.extend_from_slice(&loc.path_len.to_le_bytes());
    write_buf.extend_from_slice(&entry.key.0);
    write_buf.extend_from_slice(entry.path.as_bytes());
    if merge {
        write_buf.extend_from_slice(bytes);
    }
    let record = index_record(&entry.key, loc);

    if merge {
        write_all_at(&files.data, write_buf, loc.offset)?;
    } else {
        write_all_at(&files.data, write_buf, loc.offset)?;
        write_all_at(&files.data, bytes, loc.offset + head_len as u64)?;
    }
    write_all_at(&files.index, &record, files.index_end)?;
    if write_buf.capacity() > SCRATCH_RETAIN_CAP {
        *write_buf = Vec::new();
    }
    files.data_end = loc.offset + record_len;
    files.high = files.high.max(files.data_end);
    files.index_end += INDEX_RECORD as u64;
    files.order.push_back(Placed {
        offset: loc.offset,
        len: record_len,
        key: entry.key,
    });
    let entries = {
        let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
        index.insert(entry.key, loc);
        index.len()
    };
    STORED.fetch_add(1, Relaxed);
    STORED_BYTES.fetch_add(u64::from(loc.len), Relaxed);
    ENTRIES.store(entries as u64, Relaxed);
    DATA_END.store(files.high, Relaxed);
    Ok(WriteOutcome::Stored)
}

/// How often the writer says what the store did ([`minute_line`]).
const SAY_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// What the store did since the last such line, about once a minute while
/// it did anything. Release builds only: a diagnostics build has
/// [`report`], which takes the same counts.
fn minute_line() {
    if cfg!(feature = "diagnostics") {
        return;
    }
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    let (served, served_bytes, not_found) = (take(&HITS), take(&HIT_BYTES), take(&MISSES));
    let (stored, stored_bytes, let_go) = (take(&STORED), take(&STORED_BYTES), take(&TURNED));
    let (bad, queue_full, not_stored) = (take(&BAD), take(&DROPPED), take(&OVER_CAP));
    if served + not_found + stored + let_go + bad + queue_full + not_stored == 0 {
        return;
    }
    tracing::info!(
        served,
        served_mb = served_bytes >> 20,
        not_found,
        stored,
        stored_mb = stored_bytes >> 20,
        let_go,
        bad,
        queue_full,
        not_stored,
        entries = ENTRIES.load(Relaxed),
        gb = format_args!("{:.2}", DATA_END.load(Relaxed) as f64 / (1u64 << 30) as f64),
        "dstorage store: since the last line (served: read from the store instead of decoded; let_go: oldest entries written over)"
    );
}

/// The writer: stores each queued entry not already stored, data record
/// first, then its index record, then makes it visible. Stops cleanly after
/// any write error so late-enqueued entries do not overwrite or spam logs.
fn write(store: &Store, mut files: Files) {
    let mut write_buf = Vec::new();
    files.room = Some(Room::new());
    let dir = store.data.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut said = std::time::Instant::now();
    loop {
        let entry = {
            let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if !WRITING.load(Acquire) {
                    queue.clear();
                    return;
                }
                if let Some(entry) = queue.pop_front() {
                    break Some(entry);
                }
                if said.elapsed() >= SAY_EVERY {
                    break None;
                }
                queue = store.wake.wait_timeout(queue, SAY_EVERY).unwrap_or_else(|e| e.into_inner()).0;
            }
        };
        if said.elapsed() >= SAY_EVERY {
            said = std::time::Instant::now();
            minute_line();
        }
        let Some(entry) = entry else { continue };
        match append_entry(store, &mut files, &entry, &mut write_buf) {
            Ok(WriteOutcome::Stored) => {}
            Ok(WriteOutcome::Duplicate) => {
                DUPLICATES.fetch_add(1, Relaxed);
            }
            Ok(WriteOutcome::OverCap) => {
                // With the turning over on, only a record larger than the
                // whole store comes here.
                if !store.turnover && !FULL.swap(true, Relaxed) {
                    tracing::info!(
                        cap_gb = store.cap >> 30,
                        entries = ENTRIES.load(Relaxed),
                        "dstorage store: full (LARP_DSTORAGE_CACHE_GB); nothing more is stored, and a texture not in it is decoded each time it is read (LARP_DSTORAGE_TURNOVER=0 asked for this)"
                    );
                }
                OVER_CAP.fetch_add(1, Relaxed);
            }
            Ok(WriteOutcome::DriveFull) => {
                // A store with data in it goes on turning over within it.
                if (!store.turnover || files.high <= HEADER) && !FULL.swap(true, Relaxed) {
                    tracing::warn!(
                        dir = %dir.display(),
                        gb = files.high >> 30,
                        keep_free_gb = KEEP_FREE >> 30,
                        "dstorage store: its drive is nearly full; nothing more is stored"
                    );
                }
                OVER_CAP.fetch_add(1, Relaxed);
            }
            Ok(WriteOutcome::Oversized) => {
                DROPPED.fetch_add(1, Relaxed);
            }
            Err(error) => {
                tracing::warn!(%error, "dstorage store: a write failed; nothing more is stored in this run");
                stop_writing_with(store, &WRITING);
                return;
            }
        }
    }
}

/// A file the title opened, as the store tells it apart: its path as the
/// title gave it (lower case), its size and its modification time.
pub(crate) struct FileId {
    path: Box<str>,
    path_hash: u64,
    size: u64,
    time: u64,
}

impl FileId {
    pub(crate) fn of(path: &str, file: &std::fs::File) -> Option<FileId> {
        let meta = file.metadata().ok()?;
        let path: Box<str> = path.to_lowercase().into();
        Some(FileId {
            path_hash: fnv(path.as_bytes()),
            path,
            size: meta.file_size(),
            time: meta.last_write_time(),
        })
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// What decides a request's decoded bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key([u8; KEY]);

impl Hash for Key {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        for chunk in self.0.chunks_exact(8) {
            state.write_u64(u64::from_le_bytes(chunk.try_into().unwrap_or_default()));
        }
    }
}

impl Key {
    pub(super) fn of(file: &FileId, request: &Request) -> Key {
        let mut key = [0u8; KEY];
        let decoding = request.options & (ZLIB | BCPACK);
        let intermediate = if decoding & ZLIB != 0 { request.intermediate_size } else { 0 };
        let words = [file.path_hash, file.size, file.time, request.offset];
        for (i, w) in words.iter().enumerate() {
            key[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        let small = [request.source_size, intermediate, request.destination_size, decoding as u32];
        for (i, w) in small.iter().enumerate() {
            key[32 + i * 4..36 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        Key(key)
    }
}

/// A request the store could serve or keep.
pub(crate) struct Wanted<'a> {
    key: Key,
    file: &'a FileId,
}

/// The store's interest in a request: a BCPack request (with or without
/// zlib) from a file the store can tell apart, while the store is open.
/// zlib alone is not stored: its inflate is a small part of the requests'
/// time, and a hit would read more bytes than the source it saves.
pub(crate) fn wanted<'a>(request: &Request, file: Option<&'a FileId>) -> Option<Wanted<'a>> {
    if request.options & BCPACK == 0 {
        return None;
    }
    match STATE.load(Acquire) {
        LOADING | READY => {}
        _ => return None,
    }
    if request.options & MEMORY_SOURCE != 0 {
        MEMORY.fetch_add(1, Relaxed);
        return None;
    }
    let Some(file) = file else {
        UNKNOWN_FILE.fetch_add(1, Relaxed);
        return None;
    };
    Some(Wanted {
        key: Key::of(file, request),
        file,
    })
}

/// Whether the store holds the result of `request` (counted nowhere): it need not read its file.
pub(crate) fn holds(request: &Request, file: &FileId) -> bool {
    request.options & BCPACK != 0
        && STATE.load(Acquire) == READY
        && STORE
            .get()
            .is_some_and(|s| s.index.read().unwrap_or_else(|e| e.into_inner()).contains_key(&Key::of(file, request)))
}

/// Per-thread reader handle and reusable scratch buffer for cache hits.
struct Reader {
    open: Option<(PathBuf, std::fs::File)>,
    scratch: Vec<u8>,
}

impl Reader {
    const fn new() -> Self {
        Self {
            open: None,
            scratch: Vec::new(),
        }
    }

    fn file_for(&mut self, path: &Path) -> Option<&std::fs::File> {
        let matches = self.open.as_ref().is_some_and(|(p, _)| p == path);
        if !matches {
            self.open = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(path)
                .ok()
                .map(|file| (path.to_path_buf(), file));
        }
        self.open.as_ref().map(|(_, file)| file)
    }

    fn return_scratch(&mut self, buf: Vec<u8>) {
        if buf.capacity() <= SCRATCH_RETAIN_CAP && buf.capacity() > self.scratch.capacity() {
            self.scratch = buf;
        }
    }
}

thread_local! {
    static READER: RefCell<Reader> = const { RefCell::new(Reader::new()) };
}

/// A stored result read back: the thread-local scratch buffer returned on
/// drop, and the slice of decoded bytes inside it.
pub(crate) struct Stored {
    record: Vec<u8>,
    start: usize,
    end: usize,
}

impl Stored {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.record[self.start..self.end]
    }
}

impl Drop for Stored {
    fn drop(&mut self) {
        let buf = std::mem::take(&mut self.record);
        if buf.capacity() <= SCRATCH_RETAIN_CAP && !buf.is_empty() {
            let _ = READER.try_with(|cell| {
                if let Ok(mut reader) = cell.try_borrow_mut() {
                    reader.return_scratch(buf);
                }
            });
        }
    }
}

/// Why a stored result was not served: this thread has no handle on the
/// data file, or the record did not check (dropped from the index).
enum Unread {
    NoReader,
    Bad,
}

/// Decoded bytes held for the writer; their room in its queue is given
/// back when they are dropped.
pub(crate) struct Kept(Vec<u8>);

impl Drop for Kept {
    fn drop(&mut self) {
        PENDING.fetch_sub(self.0.len() as u64, Relaxed);
    }
}

impl Wanted<'_> {
    /// The stored result, checked, if there is one.
    pub(crate) fn get(&self) -> Option<Stored> {
        if STATE.load(Acquire) != READY {
            UNREADY.fetch_add(1, Relaxed);
            return None;
        }
        let store = STORE.get()?;
        self.get_from(store)
    }

    fn get_from(&self, store: &Store) -> Option<Stored> {
        let Some(loc) = store.index.read().unwrap_or_else(|e| e.into_inner()).get(&self.key).copied() else {
            MISSES.fetch_add(1, Relaxed);
            return None;
        };
        match self.read(store, loc) {
            Ok(stored) => {
                HITS.fetch_add(1, Relaxed);
                HIT_BYTES.fetch_add(u64::from(loc.len), Relaxed);
                Some(stored)
            }
            Err(Unread::NoReader) => {
                UNREADY.fetch_add(1, Relaxed);
                None
            }
            Err(Unread::Bad) => {
                let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
                if index.get(&self.key) == Some(&loc) {
                    BAD.fetch_add(1, Relaxed);
                    index.remove(&self.key);
                } else {
                    // The writer let it go while it was read ([`turn`]).
                    MISSES.fetch_add(1, Relaxed);
                }
                None
            }
        }
    }

    /// Reads and checks the record at `loc`, through this thread's own
    /// handle on the data file and reusable scratch buffer.
    fn read(&self, store: &Store, loc: Loc) -> Result<Stored, Unread> {
        let need = loc.record_len() as usize;
        let (mut record, read) = READER.with(|cell| {
            let mut reader = cell.borrow_mut();
            let mut record = std::mem::take(&mut reader.scratch);
            let Some(file) = reader.file_for(&store.data) else {
                reader.return_scratch(record);
                return (Vec::new(), None);
            };
            if record.len() < need {
                record.resize(need, 0);
            }
            let ok = read_all_at(file, &mut record[..need], loc.offset).is_ok();
            (record, Some(ok))
        });
        let Some(read) = read else {
            return Err(Unread::NoReader);
        };
        let start = RECORD_HEAD + loc.path_len as usize;
        let slice = &record[..need];
        let ok = read
            && slice[..4] == RECORD_MAGIC.to_le_bytes()
            && slice[4..8] == loc.path_len.to_le_bytes()
            && slice[8..RECORD_HEAD] == self.key.0
            && slice[RECORD_HEAD..start] == *self.file.path.as_bytes()
            && zlib_rs::crc32::crc32(0, &slice[start..]) == loc.crc;
        if ok {
            Ok(Stored { record, start, end: need })
        } else {
            READER.with(|cell| cell.borrow_mut().return_scratch(std::mem::take(&mut record)));
            Err(Unread::Bad)
        }
    }

    /// A copy of `bytes` for the writer, if its queue has room for them.
    pub(crate) fn keep(&self, bytes: &[u8]) -> Option<Kept> {
        if !WRITING.load(Acquire) || STATE.load(Acquire) == FAILED {
            return None;
        }
        if FULL.load(Relaxed) {
            OVER_CAP.fetch_add(1, Relaxed);
            return None;
        }
        let n = bytes.len() as u64;
        if PENDING.fetch_add(n, Relaxed) + n > QUEUE_BYTES {
            PENDING.fetch_sub(n, Relaxed);
            DROPPED.fetch_add(1, Relaxed);
            return None;
        }
        Some(Kept(bytes.to_vec()))
    }

    /// Hands a request's decoded bytes (its decode and destination done) to
    /// the writer.
    pub(crate) fn put(self, bytes: Kept) {
        let Some(store) = STORE.get() else { return };
        let entry = Entry {
            key: self.key,
            path: self.file.path.clone(),
            bytes,
        };
        let _ = enqueue_entry(store, &WRITING, entry);
    }

    /// The check's result: the stored bytes against a decode of the same
    /// request (`None`: the decode failed). The first mismatches are said.
    pub(crate) fn checked(&self, request: &Request, stored: &[u8], decoded: Option<&[u8]>) {
        CHECKED.fetch_add(1, Relaxed);
        if decoded == Some(stored) {
            return;
        }
        let n = DIFFERENT.fetch_add(1, Relaxed) + 1;
        if n <= 8 || n.is_power_of_two() {
            let first = decoded.map(|d| d.iter().zip(stored).position(|(a, b)| a != b));
            tracing::warn!(
                mismatches = n,
                path = &*self.file.path,
                offset = request.offset,
                source_size = request.source_size,
                destination_size = request.destination_size,
                options = format_args!("{:#x}", request.options),
                stored = stored.len(),
                decoded = ?decoded.map(<[u8]>::len),
                first_difference = ?first,
                "dstorage store: a stored result differs from its decode"
            );
        }
    }
}

/// The store's line of the diagnostics report.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    let state = match STATE.load(Acquire) {
        OFF => "off",
        LOADING => "being read",
        READY if FULL.load(Relaxed) => "full",
        READY if !WRITING.load(Acquire) => "on, not writing",
        READY => "on",
        _ => "failed",
    };
    let mb = |b: u64| b as f64 / 1e6;
    tracing::debug!(
        "dstorage store ({state}): BCPack requests served {} ({:.1} MB), not found {}, bad entries {}, \
         not looked up: memory source {}, store not read yet {}, file not known {}; stored {} ({:.1} MB), \
         already stored {}, not stored: writer's queue full {}, over the cap {}, let go to make room {}; in the store {} entries, \
         {:.2} GB; checked {}, different {}",
        take(&HITS),
        mb(take(&HIT_BYTES)),
        take(&MISSES),
        take(&BAD),
        take(&MEMORY),
        take(&UNREADY),
        take(&UNKNOWN_FILE),
        take(&STORED),
        mb(take(&STORED_BYTES)),
        take(&DUPLICATES),
        take(&DROPPED),
        take(&OVER_CAP),
        take(&TURNED),
        ENTRIES.load(Relaxed),
        DATA_END.load(Relaxed) as f64 / 1e9,
        take(&CHECKED),
        take(&DIFFERENT),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    #[test]
    fn the_store_leaves_its_drive_keep_free() {
        // 12 GB free with 3 GB stored: 2 GB more may go, the rest stays free.
        let mut room = Room::new();
        assert!(room.allows(3 * GB, GB, || Some(12 * GB)));
        assert!(room.allows(3 * GB + (64 << 20), 128 << 20, || unreachable!("looked again too soon")));
        let mut room = Room::new();
        assert!(!room.allows(3 * GB, 2 * GB + 1, || Some(12 * GB)));
        // Already short of KEEP_FREE: nothing more.
        let mut room = Room::new();
        assert!(!room.allows(0, 1, || Some(KEEP_FREE - 1)));
    }

    #[test]
    fn free_space_is_looked_at_again_after_look_every() {
        let mut room = Room::new();
        let mut looks = 0;
        let mut free = |gb: u64| {
            looks += 1;
            Some(gb * GB)
        };
        assert!(room.allows(0, 1 << 20, || free(100)));
        // Within LOOK_EVERY of the last look: the limit then still holds.
        assert!(room.allows(LOOK_EVERY - (1 << 20), 1 << 20, || free(0)));
        // Past it: the drive has filled up from elsewhere since.
        assert!(!room.allows(LOOK_EVERY, 1 << 20, || free(KEEP_FREE / GB)));
        assert_eq!(looks, 2);
    }

    #[test]
    fn a_drive_whose_free_space_is_unknown_takes_nothing_more() {
        let mut room = Room::new();
        assert!(!room.allows(5 * GB, 1, || None));
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let n = NEXT.fetch_add(1, Relaxed);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!(
                "larp-dstorage-store-{label}-{}-{stamp}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = READER.try_with(|cell| {
                if let Ok(mut reader) = cell.try_borrow_mut()
                    && reader.open.as_ref().is_some_and(|(p, _)| p.starts_with(&self.0))
                {
                    reader.open = None;
                }
            });
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fake_file(path: &str) -> FileId {
        let lower: Box<str> = path.to_lowercase().into();
        FileId {
            path_hash: fnv(lower.as_bytes()),
            path: lower,
            size: 123_456,
            time: 789_012,
        }
    }

    fn fake_key(file: &FileId, offset: u64, len: u32) -> Key {
        let req = Request {
            options: BCPACK,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: len,
            source: std::ptr::null(),
            offset,
            source_size: len / 2,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        Key::of(file, &req)
    }

    fn make_entry(file: &FileId, offset: u64, payload: Vec<u8>) -> Entry {
        let key = fake_key(file, offset, payload.len() as u32);
        PENDING.fetch_add(payload.len() as u64, Relaxed);
        Entry {
            key,
            path: file.path.clone(),
            bytes: Kept(payload),
        }
    }

    #[test]
    fn cap_parsing_saturates_without_overflow() {
        assert_eq!(parse_cap_bytes(None), DEFAULT_CAP_GB << 30);
        assert_eq!(parse_cap_bytes(Some("0")), 0);
        assert_eq!(parse_cap_bytes(Some(" 64 ")), 64 << 30);
        assert_eq!(parse_cap_bytes(Some("not-a-number")), DEFAULT_CAP_GB << 30);
        assert_eq!(parse_cap_bytes(Some("18446744073709551615")), u64::MAX);
    }

    #[test]
    fn roundtrip_write_reload_and_read_small_and_large_entries() {
        let dir = TempDir::new("roundtrip");
        let store = Store::new(&dir.0, 64 << 20);
        let mut files = load(&store, &dir.0).expect("load new store");
        let file = fake_file("G:\\data\\textures.rpf");

        let small: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(31) & 0xff) as u8).collect();
        let large: Vec<u8> = (0..(WRITE_MERGE_MAX + 8192))
            .map(|i| ((i * 17 + 3) & 0xff) as u8)
            .collect();

        let e_small = make_entry(&file, 0x1000, small.clone());
        let e_large = make_entry(&file, 0x2000, large.clone());
        let mut write_buf = Vec::new();
        assert!(matches!(
            append_entry(&store, &mut files, &e_small, &mut write_buf).expect("write small"),
            WriteOutcome::Stored
        ));
        assert!(matches!(
            append_entry(&store, &mut files, &e_small, &mut write_buf).expect("dup small"),
            WriteOutcome::Duplicate
        ));
        assert!(matches!(
            append_entry(&store, &mut files, &e_large, &mut write_buf).expect("write large"),
            WriteOutcome::Stored
        ));

        let w_small = Wanted { key: e_small.key, file: &file };
        let w_large = Wanted { key: e_large.key, file: &file };
        assert_eq!(w_small.get_from(&store).expect("hit small").bytes(), small.as_slice());
        assert_eq!(w_large.get_from(&store).expect("hit large").bytes(), large.as_slice());

        // Append torn trailing bytes to both files and verify reload truncates cleanly.
        write_all_at(&files.index, &[0xAB; 13], files.index_end).expect("torn index");
        write_all_at(&files.data, &[0xCD; 77], files.data_end).expect("unindexed data");
        let expected_index_end = files.index_end;
        let expected_data_end = files.data_end;
        drop(files);
        READER.with(|c| c.borrow_mut().open = None);

        let reloaded = Store::new(&dir.0, 64 << 20);
        let reloaded_files = load(&reloaded, &dir.0).expect("reload store");
        assert_eq!(reloaded_files.index_end, expected_index_end);
        assert_eq!(reloaded_files.data_end, expected_data_end);
        assert_eq!(w_small.get_from(&reloaded).expect("reloaded small").bytes(), small.as_slice());
        assert_eq!(w_large.get_from(&reloaded).expect("reloaded large").bytes(), large.as_slice());
    }

    #[test]
    fn reader_scratch_buffer_reused_and_outlier_not_retained() {
        let dir = TempDir::new("scratch");
        let store = Store::new(&dir.0, 64 << 20);
        let mut files = load(&store, &dir.0).expect("load store");
        let file = fake_file("G:\\data\\mips.rpf");

        let normal = vec![0x5Au8; 256 << 10];
        let outlier = vec![0xA5u8; SCRATCH_RETAIN_CAP + 4096];
        let e_normal = make_entry(&file, 0x100, normal.clone());
        let e_outlier = make_entry(&file, 0x200, outlier.clone());
        let mut write_buf = Vec::new();
        append_entry(&store, &mut files, &e_normal, &mut write_buf).expect("write normal");
        append_entry(&store, &mut files, &e_outlier, &mut write_buf).expect("write outlier");

        READER.with(|c| c.borrow_mut().scratch.clear());
        READER.with(|c| c.borrow_mut().scratch.shrink_to_fit());

        let w_normal = Wanted { key: e_normal.key, file: &file };
        let first_ptr = {
            let s = w_normal.get_from(&store).expect("first read");
            assert_eq!(s.bytes(), normal.as_slice());
            s.record.as_ptr() as usize
        };
        let second_ptr = {
            let s = w_normal.get_from(&store).expect("second read");
            assert_eq!(s.bytes(), normal.as_slice());
            s.record.as_ptr() as usize
        };
        assert_eq!(first_ptr, second_ptr, "steady-state cache hits must reuse the scratch buffer");

        let w_outlier = Wanted { key: e_outlier.key, file: &file };
        {
            let s = w_outlier.get_from(&store).expect("outlier read");
            assert_eq!(s.bytes(), outlier.as_slice());
            assert!(s.record.capacity() > SCRATCH_RETAIN_CAP);
        }
        let retained_cap = READER.with(|c| c.borrow().scratch.capacity());
        assert!(
            retained_cap <= SCRATCH_RETAIN_CAP,
            "oversized buffer ({retained_cap}) must not be retained in TLS"
        );
    }

    #[test]
    fn reader_recovers_after_transient_open_failure() {
        let dir = TempDir::new("recover");
        let store = Store::new(&dir.0, 16 << 20);
        let file = fake_file("G:\\data\\transient.rpf");
        let payload = vec![0x33u8; 4096];
        let entry = make_entry(&file, 0x400, payload.clone());
        let wanted = Wanted { key: entry.key, file: &file };

        // Before `data.bin` exists, `read` returns `NoReader` without permanently
        // poisoning the thread-local reader handle.
        let dummy_loc = Loc {
            offset: HEADER,
            path_len: file.path.len() as u32,
            len: payload.len() as u32,
            crc: zlib_rs::crc32::crc32(0, &payload),
        };
        assert!(matches!(wanted.read(&store, dummy_loc), Err(Unread::NoReader)));

        // Once the store is created, the same thread immediately succeeds.
        let mut files = load(&store, &dir.0).expect("load store");
        let mut write_buf = Vec::new();
        append_entry(&store, &mut files, &entry, &mut write_buf).expect("write entry");
        let stored = wanted.get_from(&store).expect("reader must recover and hit");
        assert_eq!(stored.bytes(), payload.as_slice());
    }

    #[test]
    fn corrupt_record_evicted_without_affecting_other_keys() {
        let dir = TempDir::new("corrupt");
        let store = Store::new(&dir.0, 16 << 20);
        let mut files = load(&store, &dir.0).expect("load store");
        let file = fake_file("G:\\data\\crc.rpf");

        let a = vec![0x11u8; 1024];
        let b = vec![0x22u8; 1024];
        let e_a = make_entry(&file, 0x10, a);
        let e_b = make_entry(&file, 0x20, b.clone());
        let mut write_buf = Vec::new();
        append_entry(&store, &mut files, &e_a, &mut write_buf).expect("write a");
        append_entry(&store, &mut files, &e_b, &mut write_buf).expect("write b");

        // Flip one byte inside `a`'s payload.
        let loc_a = store.index.read().unwrap()[&e_a.key];
        let payload_at = loc_a.offset + (RECORD_HEAD + loc_a.path_len as usize) as u64;
        write_all_at(&files.data, &[0xFF], payload_at).expect("corrupt a");

        let w_a = Wanted { key: e_a.key, file: &file };
        let w_b = Wanted { key: e_b.key, file: &file };
        assert!(w_a.get_from(&store).is_none());
        assert!(!store.index.read().unwrap().contains_key(&e_a.key));
        assert_eq!(w_b.get_from(&store).expect("b intact").bytes(), b.as_slice());
    }

    #[test]
    fn streaming_index_load_spans_multiple_chunks() {
        let dir = TempDir::new("chunks");
        let count = INDEX_CHUNK_RECORDS + 37;
        let store = Store::new(&dir.0, 64 << 20);
        let mut files = load(&store, &dir.0).expect("load store");
        let file = fake_file("G:\\data\\many.rpf");
        let mut write_buf = Vec::new();
        let mut keys = Vec::with_capacity(count);
        for i in 0..count {
            let payload = vec![(i & 0xff) as u8; 64];
            let entry = make_entry(&file, (i as u64) * 64, payload);
            keys.push(entry.key);
            append_entry(&store, &mut files, &entry, &mut write_buf).expect("write");
        }
        drop(files);
        READER.with(|c| c.borrow_mut().open = None);

        let reloaded = Store::new(&dir.0, 64 << 20);
        let _files = load(&reloaded, &dir.0).expect("reload store");
        assert_eq!(reloaded.index.read().unwrap().len(), count);
        for &idx in &[0, INDEX_CHUNK_RECORDS - 1, INDEX_CHUNK_RECORDS, count - 1] {
            let w = Wanted { key: keys[idx], file: &file };
            let got = w.get_from(&reloaded).expect("entry present");
            assert_eq!(got.bytes(), vec![(idx & 0xff) as u8; 64].as_slice());
        }
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_read_and_write_throughput() {
        use std::time::Instant;

        let dir = TempDir::new("bench");
        let store = Store::new(&dir.0, 256 << 20);
        let mut files = load(&store, &dir.0).expect("load store");
        let file = fake_file("G:\\data\\bench.rpf");

        // 1. Read benchmark: 512 KiB entry, 1,000 hits (512 MiB total).
        let payload_len = 512 << 10;
        let payload: Vec<u8> = (0..payload_len).map(|i| ((i * 73 + 11) & 0xff) as u8).collect();
        let entry = make_entry(&file, 0x1000, payload);
        let mut write_buf = Vec::new();
        append_entry(&store, &mut files, &entry, &mut write_buf).expect("seed");
        let loc = store.index.read().unwrap()[&entry.key];
        let wanted = Wanted { key: entry.key, file: &file };
        let iters = 1000usize;

        // Baseline read (old implementation: fresh `vec![0u8; need]` every hit).
        let reader_file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&store.data)
            .expect("open data");
        let start = RECORD_HEAD + loc.path_len as usize;
        let need = loc.record_len() as usize;
        let t0 = Instant::now();
        let mut sink = 0u64;
        for _ in 0..iters {
            let mut record = vec![0u8; need];
            read_all_at(&reader_file, &mut record, loc.offset).unwrap();
            assert_eq!(zlib_rs::crc32::crc32(0, &record[start..]), loc.crc);
            sink = sink.wrapping_add(u64::from(record[start]));
        }
        let old_read = t0.elapsed();

        // Optimized read (reused thread-local scratch buffer).
        let _ = wanted.get_from(&store).expect("warmup");
        let t1 = Instant::now();
        for _ in 0..iters {
            let s = wanted.get_from(&store).expect("hit");
            sink = sink.wrapping_add(u64::from(s.bytes()[0]));
        }
        let new_read = t1.elapsed();

        // 1b. Concurrent read benchmark: 8 worker threads x 250 hits x 512 KiB (1000 MiB total).
        let threads = 8usize;
        let per_thread = 250usize;
        let t_mt_old = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    let f = OpenOptions::new()
                        .read(true)
                        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                        .open(&store.data)
                        .expect("open data");
                    let mut local = 0u64;
                    for _ in 0..per_thread {
                        let mut record = vec![0u8; need];
                        read_all_at(&f, &mut record, loc.offset).unwrap();
                        assert_eq!(zlib_rs::crc32::crc32(0, &record[start..]), loc.crc);
                        local = local.wrapping_add(u64::from(record[start]));
                    }
                    std::hint::black_box(local);
                });
            }
        });
        let old_mt_read = t_mt_old.elapsed();

        let t_mt_new = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    let w = Wanted { key: entry.key, file: &file };
                    let mut local = 0u64;
                    for _ in 0..per_thread {
                        let st = w.get_from(&store).expect("hit");
                        local = local.wrapping_add(u64::from(st.bytes()[0]));
                    }
                    std::hint::black_box(local);
                });
            }
        });
        let new_mt_read = t_mt_new.elapsed();

        // 2. Fair write benchmark (including index insert in both): 500 x 64 KiB + 1000 x 4 KiB.
        let run_write_bench = |label: &str, count: usize, bytes_len: usize| {
            let chunk = vec![0x42u8; bytes_len];
            let dir_old = TempDir::new(&format!("bench-old-{label}"));
            let store_old = Store::new(&dir_old.0, 256 << 20);
            let mut files_old = load(&store_old, &dir_old.0).expect("load old");
            let mut old_index: HashMap<u64, Loc> = HashMap::new();
            let t2 = Instant::now();
            for i in 0..count {
                let key = fake_key(&file, (i as u64 + 1) * 0x10000, chunk.len() as u32);
                let h = fnv(&key.0);
                let loc = Loc {
                    offset: files_old.data_end,
                    path_len: file.path.len() as u32,
                    len: chunk.len() as u32,
                    crc: zlib_rs::crc32::crc32(0, &chunk),
                };
                let mut head = Vec::with_capacity(RECORD_HEAD + file.path.len());
                head.extend_from_slice(&RECORD_MAGIC.to_le_bytes());
                head.extend_from_slice(&loc.path_len.to_le_bytes());
                head.extend_from_slice(&key.0);
                head.extend_from_slice(file.path.as_bytes());
                let mut rec = Vec::with_capacity(INDEX_RECORD);
                rec.extend_from_slice(&key.0);
                rec.extend_from_slice(&loc.offset.to_le_bytes());
                for w in [loc.path_len, loc.len, loc.crc] {
                    rec.extend_from_slice(&w.to_le_bytes());
                }
                rec.extend_from_slice(&zlib_rs::crc32::crc32(0, &rec).to_le_bytes());
                write_all_at(&files_old.data, &head, loc.offset).unwrap();
                write_all_at(&files_old.data, &chunk, loc.offset + head.len() as u64).unwrap();
                write_all_at(&files_old.index, &rec, files_old.index_end).unwrap();
                files_old.data_end += loc.record_len();
                files_old.index_end += INDEX_RECORD as u64;
                old_index.insert(h, loc);
            }
            let old_write = t2.elapsed();

            let dir_new = TempDir::new(&format!("bench-new-{label}"));
            let store_new = Store::new(&dir_new.0, 256 << 20);
            let mut files_new = load(&store_new, &dir_new.0).expect("load new");
            let entries_new: Vec<Entry> = (0..count)
                .map(|i| make_entry(&file, (i as u64 + 1) * 0x10000, chunk.clone()))
                .collect();
            let mut wbuf = Vec::new();
            let t3 = Instant::now();
            for e in &entries_new {
                append_entry(&store_new, &mut files_new, e, &mut wbuf).unwrap();
            }
            let new_write = t3.elapsed();
            let mb = (count * bytes_len) as f64 / (1024.0 * 1024.0);
            eprintln!(
                "write {label} ({mb:.1} MiB): old={:.2} ms ({:.0} MiB/s) -> new={:.2} ms ({:.0} MiB/s), speedup={:.2}x",
                old_write.as_secs_f64() * 1e3,
                mb / old_write.as_secs_f64(),
                new_write.as_secs_f64() * 1e3,
                mb / new_write.as_secs_f64(),
                old_write.as_secs_f64() / new_write.as_secs_f64(),
            );
        };

        let read_mb = (iters * payload_len) as f64 / (1024.0 * 1024.0);
        let mt_read_mb = (threads * per_thread * payload_len) as f64 / (1024.0 * 1024.0);
        eprintln!(
            "sink={sink}\n\
             read 1T ({read_mb:.0} MiB): old={:.2} ms ({:.0} MiB/s) -> new={:.2} ms ({:.0} MiB/s), speedup={:.2}x\n\
             read 8T ({mt_read_mb:.0} MiB): old={:.2} ms ({:.0} MiB/s) -> new={:.2} ms ({:.0} MiB/s), speedup={:.2}x",
            old_read.as_secs_f64() * 1e3,
            read_mb / old_read.as_secs_f64(),
            new_read.as_secs_f64() * 1e3,
            read_mb / new_read.as_secs_f64(),
            old_read.as_secs_f64() / new_read.as_secs_f64(),
            old_mt_read.as_secs_f64() * 1e3,
            mt_read_mb / old_mt_read.as_secs_f64(),
            new_mt_read.as_secs_f64() * 1e3,
            mt_read_mb / new_mt_read.as_secs_f64(),
            old_mt_read.as_secs_f64() / new_mt_read.as_secs_f64(),
        );
        run_write_bench("4K", 1000, 4 << 10);
        run_write_bench("64K", 500, 64 << 10);
    }

    #[test]
    fn failed_open_drains_queued_entries_and_rejects_late_puts() {
        let dir = TempDir::new("failed-open");
        let store = Store::new(&dir.0, 64 << 20);
        let state = AtomicU8::new(LOADING);
        let writing = AtomicBool::new(true);
        let file = fake_file("G:\\data\\stream.rpf");

        for i in 0..3u64 {
            let entry = make_entry(&file, i * 0x1000, vec![0xAB; 4096]);
            assert!(enqueue_entry(&store, &writing, entry));
        }
        assert_eq!(store.queue.lock().unwrap().len(), 3);

        fail_open_with(&store, &state, &writing);
        assert_eq!(state.load(Acquire), FAILED);
        assert!(!writing.load(Acquire));
        assert!(store.queue.lock().unwrap().is_empty());

        // A worker that already passed `keep()` before open failed must not
        // leave an orphaned entry behind in `store.queue`.
        let late = make_entry(&file, 0x9000, vec![0xCD; 8192]);
        assert!(!enqueue_entry(&store, &writing, late));
        assert!(store.queue.lock().unwrap().is_empty());
    }

    #[test]
    fn concurrent_enqueue_and_fail_open_never_leaves_orphaned_entries() {
        let dir = TempDir::new("failed-open-race");
        let store = Store::new(&dir.0, 64 << 20);
        let state = AtomicU8::new(LOADING);
        let writing = AtomicBool::new(true);
        let file = fake_file("G:\\data\\race.rpf");

        std::thread::scope(|s| {
            for t in 0..4u64 {
                let store = &store;
                let writing = &writing;
                let file = &file;
                s.spawn(move || {
                    for i in 0..64u64 {
                        let entry = make_entry(file, (t << 16) + i, vec![t as u8; 512]);
                        let _ = enqueue_entry(store, writing, entry);
                    }
                });
            }
            s.spawn(|| {
                std::thread::yield_now();
                fail_open_with(&store, &state, &writing);
            });
        });

        assert_eq!(state.load(Acquire), FAILED);
        assert!(!writing.load(Acquire));
        assert!(store.queue.lock().unwrap().is_empty());
    }
    /// A store whose cap holds `records` records of `payload` bytes from
    /// `file`, and a few bytes more.
    fn ring(dir: &TempDir, file: &FileId, payload: usize, records: u64) -> (Store, u64) {
        let record = (RECORD_HEAD + file.path.len() + payload) as u64;
        (Store::new(&dir.0, HEADER + records * record + 10), record)
    }

    fn payload(seed: u64, len: usize) -> Vec<u8> {
        (0..len as u64).map(|i| (i.wrapping_mul(31).wrapping_add(seed.wrapping_mul(131)) & 0xff) as u8).collect()
    }

    /// Stores entry `n` (its key by `n`, its bytes by `n`).
    fn store_nth(store: &Store, files: &mut Files, file: &FileId, n: u64, len: usize) -> WriteOutcome {
        let entry = make_entry(file, n * 0x1000, payload(n, len));
        append_entry(store, files, &entry, &mut Vec::new()).expect("write")
    }

    /// Entry `n` as the store serves it: `Some(true)` its own bytes,
    /// `Some(false)` other bytes, `None` not found.
    fn served(store: &Store, file: &FileId, n: u64, len: usize) -> Option<bool> {
        let wanted = Wanted { key: fake_key(file, n * 0x1000, len as u32), file };
        wanted.get_from(store).map(|stored| stored.bytes() == payload(n, len).as_slice())
    }

    fn reopen(dir: &TempDir, cap: u64) -> (Store, Files) {
        READER.with(|c| c.borrow_mut().open = None);
        let store = Store::new(&dir.0, cap);
        let files = load(&store, &dir.0).expect("reload");
        (store, files)
    }

    #[test]
    fn the_turnover_switch_parses() {
        assert!(turnover_for(None));
        assert!(turnover_for(Some("1")));
        assert!(turnover_for(Some("")));
        for off in ["0", "off", " FALSE "] {
            assert!(!turnover_for(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn a_record_goes_where_the_writer_is_or_to_the_start() {
        let cap = HEADER + 1000;
        let yes = &mut |_: u64, _: u64| true;
        let no = &mut |_: u64, _: u64| false;
        // Under the cap, the data growing: where the writer is.
        assert_eq!(turn(HEADER, HEADER, 100, cap, true, yes), Turn::Append);
        assert_eq!(turn(HEADER + 900, HEADER + 900, 100, cap, true, yes), Turn::Append);
        // Past the cap: to the start, or refused for the cap with the switch off.
        assert_eq!(turn(HEADER + 950, HEADER + 950, 100, cap, true, yes), Turn::Wrap);
        assert_eq!(turn(HEADER + 950, HEADER + 950, 100, cap, false, yes), Turn::Refuse { cap: true });
        // Larger than the whole store: never.
        assert_eq!(turn(HEADER + 500, HEADER + 500, 1001, cap, true, yes), Turn::Refuse { cap: true });
        assert_eq!(turn(HEADER, HEADER, 1001, cap, true, yes), Turn::Refuse { cap: true });
        // A drive with no room: the data does not grow, and the store turns
        // over within what it has.
        assert_eq!(turn(HEADER + 400, HEADER + 400, 100, cap, true, no), Turn::Wrap);
        assert_eq!(turn(HEADER + 400, HEADER + 400, 100, cap, false, no), Turn::Refuse { cap: false });
        assert_eq!(turn(HEADER, HEADER, 100, cap, true, no), Turn::Refuse { cap: false });
        // No drive is asked where the data does not grow.
        let mut asked = 0;
        assert_eq!(turn(HEADER + 100, HEADER + 400, 100, cap, true, &mut |_, _| { asked += 1; false }), Turn::Append);
        assert_eq!(asked, 0);
        // The drive is asked for what is more than the data, from its end.
        let mut seen = None;
        assert_eq!(turn(HEADER + 350, HEADER + 400, 100, cap, true, &mut |end, more| { seen = Some((end, more)); true }), Turn::Append);
        assert_eq!(seen, Some((HEADER + 400, 50)));
    }

    #[test]
    fn the_store_turns_over_at_its_end_and_the_oldest_make_room() {
        let dir = TempDir::new("turnover");
        let file = fake_file("G:\\data\\t.rpf");
        const LEN: usize = 1000;
        let (store, record) = ring(&dir, &file, LEN, 5);
        let mut files = load(&store, &dir.0).expect("load new store");
        for n in 0..5 {
            assert!(matches!(store_nth(&store, &mut files, &file, n, LEN), WriteOutcome::Stored));
        }
        assert_eq!((files.data_end, files.high), (HEADER + 5 * record, HEADER + 5 * record));
        // The sixth does not fit: it goes to the start, over the first.
        assert!(matches!(store_nth(&store, &mut files, &file, 5, LEN), WriteOutcome::Stored));
        assert_eq!((files.data_end, files.high), (HEADER + record, HEADER + 5 * record));
        assert_eq!(served(&store, &file, 0, LEN), None);
        for n in 1..=5 {
            assert_eq!(served(&store, &file, n, LEN), Some(true), "entry {n}");
        }
        for n in 6..=7 {
            assert!(matches!(store_nth(&store, &mut files, &file, n, LEN), WriteOutcome::Stored));
        }
        assert_eq!([1, 2].map(|n| served(&store, &file, n, LEN)), [None, None]);
        for n in 3..=7 {
            assert_eq!(served(&store, &file, n, LEN), Some(true), "entry {n}");
        }
        assert_eq!(files.data.metadata().expect("data").len(), HEADER + 5 * record);
        assert!(files.data.metadata().expect("data").len() <= store.cap);
        assert_eq!(store.index.read().unwrap().len(), 5);
        // An entry let go is stored again like any other.
        assert!(matches!(store_nth(&store, &mut files, &file, 0, LEN), WriteOutcome::Stored));
        assert_eq!(served(&store, &file, 3, LEN), None);
        assert_eq!(served(&store, &file, 0, LEN), Some(true));
        let (head, index_end) = (files.data_end, files.index_end);
        drop(files);

        // Read again: the records written over are not served, the writer
        // goes on where it was, and the next record takes the oldest's place.
        let (store, mut files) = reopen(&dir, store.cap);
        assert_eq!((files.data_end, files.high, files.index_end), (head, HEADER + 5 * record, index_end));
        assert_eq!(files.order.front().map(|p| p.offset), Some(head));
        assert_eq!(store.index.read().unwrap().len(), 5);
        assert_eq!([1, 2, 3].map(|n| served(&store, &file, n, LEN)), [None, None, None]);
        for n in [4, 5, 6, 7, 0] {
            assert_eq!(served(&store, &file, n, LEN), Some(true), "entry {n} after the reload");
        }
        assert!(matches!(store_nth(&store, &mut files, &file, 8, LEN), WriteOutcome::Stored));
        assert_eq!(served(&store, &file, 4, LEN), None);
        for n in [5, 6, 7, 0, 8] {
            assert_eq!(served(&store, &file, n, LEN), Some(true), "entry {n} after one more");
        }
    }

    #[test]
    fn records_of_other_lengths_let_go_of_all_they_lie_over() {
        let dir = TempDir::new("turnover-lengths");
        let file = fake_file("G:\\data\\t.rpf");
        let (store, record) = ring(&dir, &file, 1000, 6);
        let mut files = load(&store, &dir.0).expect("load new store");
        for n in 0..6 {
            assert!(matches!(store_nth(&store, &mut files, &file, n, 1000), WriteOutcome::Stored));
        }
        // One of two and a half records' length: it takes the place of three.
        let long = 2 * record as usize + 500;
        assert!(matches!(store_nth(&store, &mut files, &file, 6, long), WriteOutcome::Stored));
        assert_eq!([0, 1, 2].map(|n| served(&store, &file, n, 1000)), [None, None, None]);
        assert_eq!([3, 4, 5].map(|n| served(&store, &file, n, 1000)), [Some(true); 3]);
        assert_eq!(served(&store, &file, 6, long), Some(true));
        // A short one after it lies in the gap the long one left; nothing
        // more is let go for it.
        assert!(matches!(store_nth(&store, &mut files, &file, 7, 100), WriteOutcome::Stored));
        assert_eq!([3, 4, 5].map(|n| served(&store, &file, n, 1000)), [Some(true); 3]);
        drop(files);
        let (store, mut files) = reopen(&dir, store.cap);
        assert_eq!([0, 1, 2].map(|n| served(&store, &file, n, 1000)), [None, None, None]);
        assert_eq!([3, 4, 5].map(|n| served(&store, &file, n, 1000)), [Some(true); 3]);
        assert_eq!((served(&store, &file, 6, long), served(&store, &file, 7, 100)), (Some(true), Some(true)));
        // Going on, the writer reaches the turn before's records in order,
        // then wraps: the long one is the oldest then.
        for n in 8..11 {
            assert!(matches!(store_nth(&store, &mut files, &file, n, 1000), WriteOutcome::Stored));
        }
        assert_eq!([3, 4, 5].map(|n| served(&store, &file, n, 1000)), [None, None, None]);
        assert_eq!(served(&store, &file, 6, long), Some(true));
        assert!(matches!(store_nth(&store, &mut files, &file, 11, 1000), WriteOutcome::Stored));
        assert_eq!(served(&store, &file, 6, long), None);
        for n in [8, 9, 10, 11] {
            assert_eq!(served(&store, &file, n, 1000), Some(true), "entry {n}");
        }
        assert!(files.data.metadata().expect("data").len() <= store.cap);
    }

    #[test]
    fn with_the_switch_off_nothing_more_is_stored_at_the_end() {
        let dir = TempDir::new("turnover-off");
        let file = fake_file("G:\\data\\t.rpf");
        let (mut store, _) = ring(&dir, &file, 1000, 5);
        store.turnover = false;
        let mut files = load(&store, &dir.0).expect("load new store");
        for n in 0..5 {
            assert!(matches!(store_nth(&store, &mut files, &file, n, 1000), WriteOutcome::Stored));
        }
        assert!(matches!(store_nth(&store, &mut files, &file, 5, 1000), WriteOutcome::OverCap));
        for n in 0..5 {
            assert_eq!(served(&store, &file, n, 1000), Some(true), "entry {n}");
        }
        assert_eq!(served(&store, &file, 5, 1000), None);
    }

    #[test]
    fn a_cap_set_lower_lets_go_of_what_lies_past_it() {
        let dir = TempDir::new("turnover-lower");
        let file = fake_file("G:\\data\\t.rpf");
        let (store, record) = ring(&dir, &file, 1000, 5);
        let mut files = load(&store, &dir.0).expect("load new store");
        for n in 0..5 {
            assert!(matches!(store_nth(&store, &mut files, &file, n, 1000), WriteOutcome::Stored));
        }
        drop(files);
        let (store, mut files) = reopen(&dir, HEADER + 3 * record + 10);
        assert_eq!((files.data_end, files.high), (HEADER + 3 * record, HEADER + 3 * record));
        assert_eq!(files.data.metadata().expect("data").len(), HEADER + 3 * record);
        assert_eq!([0, 1, 2].map(|n| served(&store, &file, n, 1000)), [Some(true); 3]);
        assert_eq!([3, 4].map(|n| served(&store, &file, n, 1000)), [None, None]);
        // The next one turns the smaller store over.
        assert!(matches!(store_nth(&store, &mut files, &file, 9, 1000), WriteOutcome::Stored));
        assert_eq!(served(&store, &file, 0, 1000), None);
        assert_eq!([1, 2, 9].map(|n| served(&store, &file, n, 1000)), [Some(true); 3]);
    }

    #[test]
    fn an_index_of_mostly_dead_records_is_written_anew() {
        let dir = TempDir::new("turnover-index");
        let file = fake_file("G:\\data\\t.rpf");
        let (store, record) = ring(&dir, &file, 64, 8);
        let mut files = load(&store, &dir.0).expect("load new store");
        let stored = INDEX_SLACK as u64 + 40;
        for n in 0..stored {
            assert!(matches!(store_nth(&store, &mut files, &file, n, 64), WriteOutcome::Stored));
        }
        assert_eq!(files.index_end, HEADER + stored * INDEX_RECORD as u64);
        let (head, high) = (files.data_end, files.high);
        drop(files);
        let (store, files) = reopen(&dir, store.cap);
        assert_eq!(files.index_end, HEADER + 8 * INDEX_RECORD as u64);
        assert_eq!(files.index.metadata().expect("index").len(), files.index_end);
        assert!(!dir.0.join("index.new").exists());
        assert_eq!((files.data_end, files.high), (head, high));
        assert_eq!(high, HEADER + 8 * record);
        for n in stored - 8..stored {
            assert_eq!(served(&store, &file, n, 64), Some(true), "entry {n}");
        }
        assert_eq!(served(&store, &file, stored - 9, 64), None);
        drop(files);
        // The index written anew reads as the old one did: same entries,
        // the writer in the same place.
        let (store, mut files) = reopen(&dir, store.cap);
        assert_eq!((files.data_end, files.high, files.index_end), (head, high, HEADER + 8 * INDEX_RECORD as u64));
        assert!(matches!(store_nth(&store, &mut files, &file, stored, 64), WriteOutcome::Stored));
        assert_eq!(served(&store, &file, stored - 8, 64), None);
        for n in stored - 7..=stored {
            assert_eq!(served(&store, &file, n, 64), Some(true), "entry {n}");
        }
    }
    /// A copy of a real store's index beside a stand-in for its data, in
    /// the folder `LARP_TEST_STORE`: the index is read as the game reads
    /// it, and one record more turns the store over. The stand-in is a file
    /// of the real data's length that starts with its first 48 bytes; no
    /// record of it is read. The folder is changed: a fresh copy each time.
    #[test]
    #[ignore = "a copy of a real store: LARP_TEST_STORE=<folder>; run by name"]
    fn a_real_stores_index_is_read_and_turns_over() {
        let dir = PathBuf::from(std::env::var_os("LARP_TEST_STORE").expect("LARP_TEST_STORE is set"));
        let records = (std::fs::metadata(dir.join("index.bin")).expect("index.bin").len() - HEADER) / INDEX_RECORD as u64;
        // As it is, under a cap nothing reaches.
        let store = Store::new(&dir, u64::MAX);
        let began = std::time::Instant::now();
        let files = load(&store, &dir).expect("load");
        let entries = store.index.read().unwrap().len();
        println!(
            "read in {:?}: {entries} entries of {records} index records; the data ends at {} MB, the writer is at {} MB",
            began.elapsed(),
            files.high >> 20,
            files.data_end >> 20
        );
        assert_eq!(entries, files.order.len());
        assert_eq!(files.data_end, files.high, "a store that has never turned over");
        assert_eq!(files.index_end, HEADER + records * INDEX_RECORD as u64, "the index is left as it is");
        assert!(
            files.order.iter().zip(files.order.iter().skip(1)).all(|(a, b)| a.offset + a.len <= b.offset),
            "the records in order, none over another"
        );
        let high = files.high;
        drop(files);
        READER.with(|c| c.borrow_mut().open = None);

        // Under a cap it has reached: the next record goes to the start,
        // over the oldest.
        let store = Store::new(&dir, high + 10);
        let mut files = load(&store, &dir).expect("load again");
        assert_eq!(store.index.read().unwrap().len(), entries);
        let file = fake_file("G:\\rehearsal\\t.rpf");
        const LEN: usize = 300_000;
        let record = (RECORD_HEAD + file.path.len() + LEN) as u64;
        assert!(matches!(store_nth(&store, &mut files, &file, 1, LEN), WriteOutcome::Stored));
        let after = store.index.read().unwrap().len();
        println!(
            "one record of {LEN} bytes more: the writer is at {} KB, {} of the oldest entries were let go, {after} entries now, the data ends at {} MB",
            files.data_end >> 10,
            entries + 1 - after,
            files.high >> 20
        );
        assert_eq!((files.data_end, files.high), (HEADER + record, high));
        assert!(after <= entries, "at least one of the oldest made room");
        assert_eq!(files.order.len(), after);
        assert!(files.order.front().is_some_and(|oldest| oldest.offset >= HEADER + record), "what is left lies after the new record");
        assert_eq!(served(&store, &file, 1, LEN), Some(true));
        drop(files);
        READER.with(|c| c.borrow_mut().open = None);

        // Read once more: the same entries, the writer where it was.
        let store = Store::new(&dir, high + 10);
        let files = load(&store, &dir).expect("load a third time");
        assert_eq!(store.index.read().unwrap().len(), after);
        assert_eq!((files.data_end, files.high), (HEADER + record, high));
        assert_eq!(served(&store, &file, 1, LEN), Some(true));
        READER.with(|c| c.borrow_mut().open = None);
    }
}
