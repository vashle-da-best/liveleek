//! Tiny copies (`LARP_TINY_STANDIN`, on; `0` off): a texture slot whose view
//! the host cannot make yet (its texture waits for its host copy, or its
//! view does not fit the copy yet) shows the right texture at low detail
//! instead of the 1x1 grey stand-in (`super::host`'s `neutral_for`, which lit
//! surfaces turn white: the white faces and the white phone of 1.2.42 to
//! 1.2.52; magenta with `LARP_STANDIN_COLOR=magenta`).
//!
//! A tiny copy is the texture's smallest level of at most [`TINY_TEXELS`]
//! texels a side, read from title memory and detiled on the CPU into a
//! texture the CPU writes directly (a custom heap, write-combined, in the
//! PC's memory), whole before the slot is written: every list, also one
//! that reads the slot by an index it computes, reads the right texture at
//! low detail. The smallest levels lie at the start of a texture's memory
//! and stream in first. Made again only when its bytes changed ([`CACHE`]).
//!
//! Ported from Darner-fix (freezouille/Darner-fix, `crates/darner-gpu/src/
//! descriptor/noneutral.rs`, its `(b)` way, at main of 2026-12-08; commits
//! d35ddd0353 and fe31e6a6fc): the tiny copy, its cache, the view checks
//! that keep D3D12 from removing the device, the CPU-written texture and the
//! heap it is placed in. Left out: its other ways (an upload recorded before
//! a draw, the slot keeping what it showed, zero copies for targets), which
//! lean on its slot history. Added here: all-zero memory makes no tiny copy
//! (zeros read through the title's YCoCg and two-channel normals are green,
//! `super::host`'s `unmake`); a bound on copies read a frame
//! (`LARP_TINY_PER_FRAME`); screens first (`LARP_SCREEN_PRIORITY`).
//!
//! Screens (`LARP_SCREEN_PRIORITY`, on; `0` off): textures shaped like the
//! phone's screen or a TV's (`crate::resource::screen_like`). One the host
//! renders to gets its host copy when a slot is written with a view of it,
//! instead of waiting for a list to name it (`super::wait_for`): a target
//! has no contents in title memory to make a tiny copy of. One the title
//! fills (a video's frames) has its tiny copy made whatever the bound a
//! frame says, read again after [`SCREEN_RECHECK_FRAMES`], and kept in the
//! cache before others. Each is said once in play.log.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::View;

/// Whether tiny copies are made (`LARP_TINY_STANDIN`; on unless `0`).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| switch_on(std::env::var("LARP_TINY_STANDIN").ok().as_deref()))
}

/// Whether screens go first (`LARP_SCREEN_PRIORITY`; on unless `0`).
pub(crate) fn screens_first() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| switch_on(std::env::var("LARP_SCREEN_PRIORITY").ok().as_deref()))
}

/// A switch that is on unless it says `0` (or `off`, `false`, `no`).
fn switch_on(v: Option<&str>) -> bool {
    !v.map(str::trim).is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// The most tiny copies read from title memory in one frame
/// (`LARP_TINY_PER_FRAME`, 256 unless set, 16 to 65,536); past it a slot
/// shows the grey stand-in, as before, and is asked again at its next
/// making. Copies found in the cache and screens are not counted. Darner's
/// logs (RTX 4080, 2026-12-02) had 214,642 made in 8 minutes before its
/// cache, the recording threads slowed to 5.7 frames a second.
fn per_frame() -> u32 {
    static MOST: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("LARP_TINY_PER_FRAME").ok().and_then(|v| v.trim().parse::<u32>().ok()).map_or(256, |n| n.clamp(16, 65_536))
    })
}

/// The frame the counts of [`read_allowed`] are of, and the reads in it.
static FRAME_READS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether one more tiny copy may be read from title memory this frame.
fn read_allowed(frame: u64) -> bool {
    if FRAME_READS[0].swap(frame, Relaxed) != frame {
        FRAME_READS[1].store(0, Relaxed);
    }
    FRAME_READS[1].fetch_add(1, Relaxed) < u64::from(per_frame())
}

/// Why no tiny copy was made ([`tiny_view`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoTiny {
    NotTexture,
    Dimension,
    Layout,
    Xor,
    Format,
    Slices,
    TooBig,
    Unmapped,
    /// Its memory holds zeros (not streamed in yet, or black): the grey
    /// stand-in shows instead (zeros are green through YCoCg).
    Zeros,
    NotMade,
    /// Made, but no view of it D3D12 takes ([`stand_in_srv`]).
    View,
    /// Past [`per_frame`] this frame.
    Budget,
}

const NO_TINY: usize = 12;
const NO_TINY_NAMES: [&str; NO_TINY] = [
    "not a texture",
    "dimension",
    "layout",
    "XOR mode",
    "format",
    "slices",
    "too big",
    "memory not mapped",
    "zeros",
    "not made",
    "no view D3D12 takes",
    "past the frame's bound",
];

/// Counters since the last line ([`line`]).
struct Counts {
    made: AtomicU64,
    cached: AtomicU64,
    fresh: AtomicU64,
    no_tiny: [AtomicU64; NO_TINY],
    ns: AtomicU64,
    most_ns: AtomicU64,
    screen_targets: AtomicU64,
    screen_tiny: AtomicU64,
}

static COUNTS: Counts = Counts {
    made: AtomicU64::new(0),
    cached: AtomicU64::new(0),
    fresh: AtomicU64::new(0),
    no_tiny: [const { AtomicU64::new(0) }; NO_TINY],
    ns: AtomicU64::new(0),
    most_ns: AtomicU64::new(0),
    screen_targets: AtomicU64::new(0),
    screen_tiny: AtomicU64::new(0),
};

/// The tiny-copy line since the last one (the stand-in line's companion),
/// `None` if nothing was asked.
pub(crate) fn line() -> Option<String> {
    let made = COUNTS.made.swap(0, Relaxed);
    let cached = COUNTS.cached.swap(0, Relaxed);
    let fresh = COUNTS.fresh.swap(0, Relaxed);
    let no: [u64; NO_TINY] = std::array::from_fn(|i| COUNTS.no_tiny[i].swap(0, Relaxed));
    let ns = COUNTS.ns.swap(0, Relaxed);
    let most_ns = COUNTS.most_ns.swap(0, Relaxed);
    let screen_targets = COUNTS.screen_targets.swap(0, Relaxed);
    let screen_tiny = COUNTS.screen_tiny.swap(0, Relaxed);
    let none: u64 = no.iter().sum();
    if made + cached + none + screen_targets == 0 {
        return None;
    }
    let why: Vec<String> =
        (0..NO_TINY).filter(|&i| no[i] > 0).map(|i| format!("{} {}", NO_TINY_NAMES[i], no[i])).collect();
    let held = CACHE.lock().map_or(0, |c| c.as_ref().map_or(0, std::collections::HashMap::len));
    Some(format!(
        "tiny copies shown in place of the stand-in: {} made, {} found made ({fresh} without reading), {none} not made{}; \
         {} ms making them, the longest {} us; {held} kept; screens: {screen_targets} targets given their copy at once, \
         {screen_tiny} tiny copies of screens",
        made,
        cached,
        if why.is_empty() { String::new() } else { format!(" ({})", why.join(", ")) },
        ns / 1_000_000,
        most_ns / 1_000,
    ))
}

/// The largest side of a tiny copy, in texels.
pub(crate) const TINY_TEXELS: u32 = 16;
/// The most array slices (cube faces) a tiny copy has.
pub(crate) const MOST_SLICES: u32 = 256;
/// The most title memory read at once for one: a single 2D texture reads
/// only the start of its memory (its smallest levels lie there); an array,
/// a 3D texture ([`gather`]) the span a slice's level lies in.
const MOST_READ: u64 = 1 << 20;
/// The most title memory [`gather`] reads for one tiny copy.
const MOST_GATHER: u64 = 4 << 20;

/// The level of a `width` x `height` x `depth` texture of `mips` levels a
/// tiny copy is made of: the largest whose sides are at most
/// [`TINY_TEXELS`], else the last.
pub(crate) fn tiny_level_of(width: u32, height: u32, depth: u32, mips: u32) -> u32 {
    let last = mips.max(1) - 1;
    let fits = |l: u32| [width, height, depth].iter().all(|&s| (s >> l).max(1) <= TINY_TEXELS);
    (0..=last).find(|&l| fits(l)).unwrap_or(last)
}

/// SRV dimensions (the title's view words' second word).
const TEXTURE2D: u32 = 4;
const TEXTURE2D_ARRAY: u32 = 5;
const TEXTURE3D: u32 = 8;
const TEXTURECUBE: u32 = 9;
const TEXTURECUBE_ARRAY: u32 = 10;

/// The array slices of the texture a view of dimension `dimension` reads
/// (`first`, `count` from its words), of a texture of `slices`: the first
/// slice and how many the tiny copy holds, or why none.
pub(crate) fn tiny_slices(dimension: u32, first: u32, count: u32, slices: u32) -> Result<(u32, u32), NoTiny> {
    let (first, count) = match dimension {
        TEXTURE2D => (0, 1),
        TEXTURE2D_ARRAY => (first, count.min(slices.saturating_sub(first))),
        TEXTURECUBE => (0, 6),
        // (`first` a face, `count` cubes.)
        TEXTURECUBE_ARRAY => (first, count.saturating_mul(6).min(slices.saturating_sub(first))),
        _ => return Err(NoTiny::Dimension),
    };
    if count == 0 || first + count > slices {
        return Err(NoTiny::Slices);
    }
    if count > MOST_SLICES || (dimension == TEXTURECUBE_ARRAY && !count.is_multiple_of(6)) {
        return Err(NoTiny::Slices);
    }
    Ok((first, count))
}

/// Level `level` of slices `first..first + count` of a texture in `layout`
/// (3D: its depth slices, `first` 0), element by element through
/// [`larp_formats::texture::Layout::offset`]. `read(offset, bytes)` fills
/// `bytes` from the texture's memory at `offset`, false if it cannot
/// (memory not mapped). Linear rows of the level's elements, a slice after
/// the other.
pub(crate) fn gather(
    layout: &larp_formats::texture::Layout,
    level: u32,
    first: u32,
    count: u32,
    mut read: impl FnMut(u64, &mut [u8]) -> bool,
) -> Result<Vec<u8>, NoTiny> {
    let m = layout.mips.get(level as usize).ok_or(NoTiny::Layout)?;
    let (mw, mh) = (m.width, m.height);
    let eb = layout.desc.element_bytes as usize;
    let elements = mw as usize * mh as usize;
    let plane = elements * eb;
    let mut out = vec![0u8; plane * count as usize];
    let mut offsets = Vec::with_capacity(elements);
    let mut span = Vec::new();
    let mut total = 0u64;
    for s in 0..count {
        offsets.clear();
        for y in 0..mh {
            for x in 0..mw {
                let at = layout.offset(level, x, y, first + s).map_err(|e| match e {
                    larp_formats::texture::Error::Unsupported => NoTiny::Xor,
                    _ => NoTiny::Layout,
                })?;
                offsets.push(at);
            }
        }
        let lo = offsets.iter().copied().min().ok_or(NoTiny::Layout)?;
        let hi = offsets.iter().copied().max().ok_or(NoTiny::Layout)? + eb as u64;
        total += hi - lo;
        if hi - lo > MOST_READ || total > MOST_GATHER {
            return Err(NoTiny::TooBig);
        }
        span.clear();
        span.resize((hi - lo) as usize, 0);
        if !read(lo, &mut span) {
            return Err(NoTiny::Unmapped);
        }
        let out = &mut out[s as usize * plane..(s as usize + 1) * plane];
        for (i, &at) in offsets.iter().enumerate() {
            let at = (at - lo) as usize;
            out[i * eb..(i + 1) * eb].copy_from_slice(&span[at..at + eb]);
        }
    }
    Ok(out)
}

/// The texture a texture view is of and the view's words (a view without
/// a description: the resource's own, `crate::resource::own_view_words`).
/// The title's null views are none ([`super::host`] gives them zeros).
fn view_words(view: &View) -> Result<(crate::object::This, [u32; 10]), NoTiny> {
    match view {
        View::Shader(r, Some(words)) if *r != 0 => Ok((*r as crate::object::This, *words)),
        View::Shader(r, None) if *r != 0 => {
            let this = *r as crate::object::This;
            Ok((this, crate::resource::own_view_words(this).ok_or(NoTiny::NotTexture)?))
        }
        View::Placed(false, resource, desc) if resource[0] != 1 => {
            let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            // A streaming handle (`crate::mips::is_handle`) is no memory to
            // read, and asking for an object there is a mip request: never
            // here. (1.2.53 asked, got no object, and crashed on it.)
            if address == 0 || crate::mips::is_handle(address) || !crate::resource::placed_fills(resource) {
                return Err(NoTiny::NotTexture);
            }
            let this = crate::resource::texture_at(address, resource).ok_or(NoTiny::NotTexture)?;
            Ok((this, desc[..10].try_into().map_err(|_| NoTiny::NotTexture)?))
        }
        _ => Err(NoTiny::NotTexture),
    }
}

/// A tiny copy made, by what it was made of: the title memory and its
/// description, the view's format and slices.
type Key = (u64, [u32; 4], u32, u32, u32);

/// A tiny copy kept ([`CACHE`]): the digest of the bytes it was made of,
/// the frame they were last read in, the last frame it was served, and
/// whether it is of a screen.
struct Tiny {
    tiny: ID3D12Resource,
    digest: u64,
    read: u64,
    used: u64,
    screen: bool,
}

static CACHE: Mutex<Option<std::collections::HashMap<Key, Tiny>>> = Mutex::new(None);
static CACHE_ORDER: Mutex<std::collections::VecDeque<Key>> = Mutex::new(std::collections::VecDeque::new());
/// Memory found all zeros ([`NoTiny::Zeros`]) and the frame it was: not
/// read again for [`RECHECK_FRAMES`].
static ZEROS_SEEN: Mutex<Option<std::collections::HashMap<Key, u64>>> = Mutex::new(None);

/// A tiny copy whose bytes were read this many frames ago or fewer is served
/// again without reading them (Darner: every look at a waiting slot read,
/// detiled and hashed up to 1 MiB of title memory otherwise).
const RECHECK_FRAMES: u64 = 30;
/// The same for a screen's ([`screens_first`]): a video's frames change.
const SCREEN_RECHECK_FRAMES: u64 = 4;

/// A copy served this recently is not the one let go when the cache is
/// full ([`keep_within`]), as long as an older one can go instead.
const USED_LATELY_FRAMES: u64 = 120;

/// The most tiny copies kept (`LARP_TINY_CACHE`, 2,048 unless set, 512 to
/// 65,536). Slots that show one keep it alive beyond that. Each is a small
/// texture in the PC's memory (4 KiB in a shared heap, or 64 KiB committed).
fn cache_most() -> usize {
    static MOST: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("LARP_TINY_CACHE").ok().and_then(|v| v.trim().parse::<usize>().ok()).map_or(2048, |n| n.clamp(512, 65_536))
    })
}

/// Lets go of the oldest entries of `order` past `most`; one served within
/// [`USED_LATELY_FRAMES`] of `frame` goes to the back instead, at most
/// `spins` times, then the oldest go whatever their use. Returns the keys
/// let go.
fn keep_within<K: Copy>(
    order: &mut std::collections::VecDeque<K>,
    most: usize,
    frame: u64,
    mut spins: usize,
    used: impl Fn(&K) -> Option<u64>,
) -> Vec<K> {
    let mut gone = Vec::new();
    while order.len() > most {
        let Some(old) = order.pop_front() else { break };
        if spins > 0 && used(&old).is_some_and(|u| frame.saturating_sub(u) < USED_LATELY_FRAMES) {
            spins -= 1;
            order.push_back(old);
        } else {
            gone.push(old);
        }
    }
    gone
}

/// The tiny copy of the texture `view` shows, its view written at `at`;
/// the resource the slot (or the list) must hold while it shows it.
pub(crate) fn tiny_view(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Result<ID3D12Resource, NoTiny> {
    let began = std::time::Instant::now();
    let made = make_tiny(view, at);
    let ns = began.elapsed().as_nanos() as u64;
    COUNTS.ns.fetch_add(ns, Relaxed);
    COUNTS.most_ns.fetch_max(ns, Relaxed);
    if let Err(why) = made {
        COUNTS.no_tiny[why as usize].fetch_add(1, Relaxed);
    }
    made
}

fn make_tiny(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Result<ID3D12Resource, NoTiny> {
    use larp_formats::texture::Dimension;
    let (this, words) = view_words(view)?;
    if !crate::resource::title_fills(this) {
        // A target or a texture the host writes: nothing in title memory.
        return Err(NoTiny::NotTexture);
    }
    let dimension = words[1];
    let volume = dimension == TEXTURE3D;
    if !volume && !matches!(dimension, TEXTURE2D | TEXTURE2D_ARRAY | TEXTURECUBE | TEXTURECUBE_ARRAY) {
        return Err(NoTiny::Dimension);
    }
    let (layout, memory, _) = crate::resource::title_texture(this).ok_or(NoTiny::Layout)?;
    let want = if volume { Dimension::Tex3d } else { Dimension::Tex2d };
    if layout.desc.samples != 1 || layout.desc.dimension != want {
        return Err(NoTiny::Layout);
    }
    let xor = layout.desc.swizzle.xor();
    if !layout.addressable() {
        return Err(if xor { NoTiny::Xor } else { NoTiny::Layout });
    }
    let format = crate::resource::pc_format(words[0]);
    let element = (u64::from(layout.desc.element_bytes), u64::from(layout.desc.block));
    if format == 0 || format > 99 || crate::resource::element(format) != Some(element) {
        return Err(NoTiny::Format);
    }
    if !stand_in_format_ok(format) {
        return Err(NoTiny::Format);
    }
    let screen = screens_first() && crate::resource::screen_like(this) == Some(false);
    let depth = if volume { layout.desc.depth } else { 1 };
    let level = tiny_level_of(layout.desc.width, layout.desc.height, depth, layout.desc.mips);
    let m = layout.mips.get(level as usize).ok_or(NoTiny::Layout)?;
    let (mw, mh, md) = (m.width, m.height, m.depth);
    // The view's slices: words 4.. after format, dimension, mapping, pad:
    // a 2D array's most detailed mip, mips, first slice, size; a cube
    // array's most detailed mip, mips, first face, cubes. 3D: the level's
    // depth slices.
    let (first, count) = if volume { (0, md) } else { tiny_slices(dimension, words[6], words[7], layout.slices)? };
    let key: Key = (memory as u64, [layout.desc.width, layout.desc.height, layout.desc.mips, layout.slices], format, first, count);
    let width = mw * layout.desc.block;
    let height = mh * layout.desc.block;
    let host = crate::host::host().ok_or(NoTiny::NotMade)?;
    let frame = crate::frame::current();
    let recheck = if screen { SCREEN_RECHECK_FRAMES } else { RECHECK_FRAMES };
    if screen {
        COUNTS.screen_tiny.fetch_add(1, Relaxed);
        said_once(this, "a screen the title fills (its tiny copy goes first)");
    }
    // Read within the last `recheck` frames: as it was, without reading
    // the title's memory.
    let fresh = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.as_mut().and_then(|c| c.get_mut(&key)).filter(|e| frame.saturating_sub(e.read) <= recheck).map(|e| {
            e.used = frame;
            e.tiny.clone()
        })
    };
    if let Some(tiny) = fresh {
        COUNTS.cached.fetch_add(1, Relaxed);
        COUNTS.fresh.fetch_add(1, Relaxed);
        return if stand_in_view(&host.device, &tiny, dimension, format, words[2], at) { Ok(tiny) } else { Err(NoTiny::View) };
    }
    let zero_lately = ZEROS_SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|z| z.get(&key))
        .is_some_and(|&at| frame.saturating_sub(at) <= recheck);
    if zero_lately {
        return Err(NoTiny::Zeros);
    }
    if !screen && !read_allowed(frame) {
        return Err(NoTiny::Budget);
    }
    let eb = layout.desc.element_bytes as usize;
    let row = mw as usize * eb;
    let plane = row * mh as usize;
    let whole = if layout.slices == 1 { layout.bytes_from(level) } else { layout.size };
    // An array is gathered: its smallest levels lie apart, one by slice, and
    // reading it whole read every slice's large levels too.
    let linear = if !xor && !volume && !layout.thick && layout.slices == 1 && whole <= MOST_READ {
        // (`crate::host::read_into` reads nothing where a page is not
        // readable: a level not streamed in yet. Darner asked the pages
        // first, `crate::texture::mapped_bytes`, which this tree has in
        // diagnostics builds alone.)
        let mut tiled = vec![0u8; whole as usize];
        if !crate::host::read_into(memory as *const u8, &mut tiled) {
            return Err(NoTiny::Unmapped);
        }
        let mut linear = vec![0u8; plane * count as usize];
        for s in 0..count {
            let out = &mut linear[s as usize * plane..(s as usize + 1) * plane];
            layout.detile(&tiled, level, first + s, out, row, plane).map_err(|_| NoTiny::Layout)?;
        }
        linear
    } else {
        gather(&layout, level, first, count, |offset, bytes| {
            let at = (memory as *const u8).wrapping_add(offset as usize);
            crate::host::read_into(at, bytes)
        })?
    };
    if linear.iter().all(|&b| b == 0) {
        // Not streamed in yet (or black): the grey stand-in, not zeros,
        // which YCoCg and two-channel normals turn green.
        let mut zeros = ZEROS_SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let zeros = zeros.get_or_insert_with(Default::default);
        if zeros.len() >= 1 << 14 {
            zeros.clear();
        }
        zeros.insert(key, frame);
        return Err(NoTiny::Zeros);
    }
    let digest = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        linear.hash(&mut h);
        h.finish()
    };
    let cached = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.as_mut().and_then(|c| c.get_mut(&key)).filter(|e| e.digest == digest).map(|e| {
            e.read = frame;
            e.used = frame;
            e.tiny.clone()
        })
    };
    let tiny = match cached {
        Some(t) => {
            COUNTS.cached.fetch_add(1, Relaxed);
            t
        }
        None => {
            let shape = if volume { Shape::Volume } else { Shape::Flat };
            let t = cpu_texture(&host.device, shape, width, height, count, format, &linear, row, plane).ok_or(NoTiny::NotMade)?;
            COUNTS.made.fetch_add(1, Relaxed);
            let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            let cache = cache.get_or_insert_with(Default::default);
            let entry = Tiny { tiny: t.clone(), digest, read: frame, used: frame, screen };
            match cache.insert(key, entry) {
                // The copy it replaces: a slot or a running list may still
                // read it, which holds it; let go after what runs now.
                Some(old) => crate::host::retire_release(0, old.tiny),
                None => {
                    let mut order = CACHE_ORDER.lock().unwrap_or_else(|e| e.into_inner());
                    order.push_back(key);
                    // (Slots that show one let go keep it alive. Screens
                    // count as served now.)
                    let gone = keep_within(&mut order, cache_most(), frame, 64, |k| {
                        cache.get(k).map(|e| if e.screen { frame } else { e.used })
                    });
                    for old in gone {
                        if let Some(old) = cache.remove(&old) {
                            crate::host::retire_release(0, old.tiny);
                        }
                    }
                }
            }
            t
        }
    };
    if stand_in_view(&host.device, &tiny, dimension, format, words[2], at) { Ok(tiny) } else { Err(NoTiny::View) }
}

/// Says `what` of texture `this` in play.log once per texture (the first
/// 256), with its description: which textures were taken for screens.
fn said_once(this: crate::object::This, what: &str) {
    static SAID: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if said.len() >= 256 || said.contains(&(this as usize)) {
            return;
        }
        said.push(this as usize);
    }
    tracing::info!("screens: {what}: {}", crate::resource::describe_object(this));
}

/// A slot is to wait for the host copy of `resource`
/// (`super::wait_for`): true if it is a screen the host renders to and
/// [`screens_first`], its copy to be made now.
pub(crate) fn screen_target_now(resource: crate::object::This) -> bool {
    if !screens_first() || crate::resource::screen_like(resource) != Some(true) {
        return false;
    }
    COUNTS.screen_targets.fetch_add(1, Relaxed);
    said_once(resource, "a screen the host renders to (its host copy made when a slot shows it)");
    true
}

/// Whether a stand-in can be made in `format`: a PC format (after
/// `pc_format`) the host knows the size of, no depth format, none of the
/// two-plane depth-stencil families.
pub(crate) fn stand_in_format_ok(format: u32) -> bool {
    format != 0
        && format <= 115
        && crate::resource::element(format).is_some()
        && !crate::resource::DEPTH_FORMATS.iter().any(|&(typed, _)| typed == format)
        && !matches!(format, 19..=22 | 44..=47)
}

/// D3D12 format support (`Support1`) of `format` on the host's card, asked
/// once per format.
fn format_support(device: &ID3D12Device, format: u32) -> u32 {
    const UNASKED: u32 = u32::MAX;
    static SUPPORT: [AtomicU32; 192] = [const { AtomicU32::new(UNASKED) }; 192];
    let Some(slot) = SUPPORT.get(format as usize) else { return 0 };
    let known = slot.load(Relaxed);
    if known != UNASKED {
        return known;
    }
    let mut data = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: DXGI_FORMAT(format as i32), ..Default::default() };
    // SAFETY: a plain query into a structure of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_FORMAT_SUPPORT,
            std::ptr::from_mut(&mut data).cast(),
            std::mem::size_of::<D3D12_FEATURE_DATA_FORMAT_SUPPORT>() as u32,
        )
    };
    let support = if asked.is_ok() { data.Support1.0 as u32 } else { 0 };
    slot.store(support, Relaxed);
    support
}

/// Whether `mapping` is a component mapping D3D12 takes: four 3-bit
/// components of at most 5 (`FORCE_VALUE_1`) and the always-set bit 12,
/// nothing above it.
pub(crate) fn mapping_ok(mapping: u32) -> bool {
    mapping >> 12 == 1 && (0..4).all(|c| (mapping >> (3 * c)) & 7 <= 5)
}

/// The view of the tiny copy described by `desc` for a title view of
/// `dimension`, `format` and `mapping`, checked against every rule of
/// `CreateShaderResourceView` a stand-in can break (an invalid view removes
/// the device, DXGI_ERROR_INVALID_CALL). `None`: no view can be made of it.
pub(crate) fn stand_in_srv(
    device: &ID3D12Device,
    desc: &D3D12_RESOURCE_DESC,
    dimension: u32,
    format: u32,
    mapping: u32,
) -> Option<D3D12_SHADER_RESOURCE_VIEW_DESC> {
    const TEX2D: u32 = 0x20;
    const TEX3D: u32 = 0x40;
    const CUBE: u32 = 0x80;
    const SHADER_LOAD: u32 = 0x100;
    if !stand_in_format_ok(format) {
        return None;
    }
    let own = desc.Format.0 as u32;
    if own != format && own != crate::resource::family(format) {
        return None;
    }
    if matches!(own, 19..=22 | 44..=47) || desc.SampleDesc.Count != 1 || desc.MipLevels < 1 {
        return None;
    }
    let slices = if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(desc.DepthOrArraySize) };
    let (needs, wants) = match dimension {
        TEXTURE2D | TEXTURE2D_ARRAY => (D3D12_RESOURCE_DIMENSION_TEXTURE2D, TEX2D),
        TEXTURE3D => (D3D12_RESOURCE_DIMENSION_TEXTURE3D, TEX3D),
        TEXTURECUBE | TEXTURECUBE_ARRAY => (D3D12_RESOURCE_DIMENSION_TEXTURE2D, CUBE),
        _ => return None,
    };
    if desc.Dimension != needs || slices == 0 {
        return None;
    }
    if wants == CUBE && (desc.Width != u64::from(desc.Height) || slices < 6 || !slices.is_multiple_of(6)) {
        return None;
    }
    if format_support(device, format) & (wants | SHADER_LOAD) != wants | SHADER_LOAD {
        return None;
    }
    let mapping = if mapping_ok(mapping) { mapping } else { 0 };
    Some(tiny_srv(dimension, format, mapping, slices))
}

/// Writes at `at` the view of the tiny copy `texture` for a title view of
/// `dimension`, `format` and `mapping`, if [`stand_in_srv`] allows one;
/// false: not written.
fn stand_in_view(
    device: &ID3D12Device,
    texture: &ID3D12Resource,
    dimension: u32,
    format: u32,
    mapping: u32,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> bool {
    // SAFETY: a plain query.
    let desc = unsafe { texture.GetDesc() };
    let Some(srv) = stand_in_srv(device, &desc, dimension, format, mapping) else {
        return false;
    };
    // SAFETY: a slot of our heap, a live texture the view was checked
    // against.
    unsafe { device.CreateShaderResourceView(texture, Some(&srv), at) };
    crate::shows::wrote(at, Some(texture), "tiny copy");
    true
}

/// The view of a tiny copy of `count` slices for a title view of
/// `dimension`, `format` and component `mapping`.
pub(crate) fn tiny_srv(dimension: u32, format: u32, mapping: u32, count: u32) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    let (view_dimension, anonymous) = match dimension {
        TEXTURE2D => (
            D3D12_SRV_DIMENSION_TEXTURE2D,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
        ),
        TEXTURE2D_ARRAY => (
            D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_SRV { MipLevels: 1, ArraySize: count, ..Default::default() },
            },
        ),
        TEXTURE3D => (
            D3D12_SRV_DIMENSION_TEXTURE3D,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture3D: D3D12_TEX3D_SRV { MipLevels: 1, ..Default::default() } },
        ),
        TEXTURECUBE => (
            D3D12_SRV_DIMENSION_TEXTURECUBE,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 { TextureCube: D3D12_TEXCUBE_SRV { MipLevels: 1, ..Default::default() } },
        ),
        _ => (
            D3D12_SRV_DIMENSION_TEXTURECUBEARRAY,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                TextureCubeArray: D3D12_TEXCUBE_ARRAY_SRV { MipLevels: 1, NumCubes: count / 6, ..Default::default() },
            },
        ),
    };
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT(format as i32),
        ViewDimension: view_dimension,
        Shader4ComponentMapping: if mapping == 0 { D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING } else { mapping },
        Anonymous: anonymous,
    }
}

/// What a texture the CPU writes is ([`cpu_texture`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// 2D, `count` array slices.
    Flat,
    /// 3D, `count` deep.
    Volume,
}

/// A one-level texture of `shape` and `count` slices in memory the CPU
/// writes (a custom heap: write-combined pages in the PC's memory), filled
/// with `linear` (`row` bytes a row of elements, `plane` a slice) before
/// this returns: nothing on the card has to run before a shader reads it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cpu_texture(
    device: &ID3D12Device,
    shape: Shape,
    width: u32,
    height: u32,
    count: u32,
    format: u32,
    linear: &[u8],
    row: usize,
    plane: usize,
) -> Option<ID3D12Resource> {
    // The two-plane depth-stencil families: asking the size of one at the
    // small alignment removes the device.
    if matches!(format, 19..=22 | 44..=47) {
        return None;
    }
    // Nothing the runtime refuses: 96-bit formats cannot be mapped, a format
    // in a dimension the card has no texture of, sides not whole blocks
    // (the two-texel packed formats are 2 wide).
    let wants = match shape {
        Shape::Flat => 0x20,
        Shape::Volume => 0x40,
    };
    let (block_width, block_height) = match format {
        68 | 69 => (2, 1),
        f => crate::resource::element(f).map_or((1, 1), |(_, b)| (b as u32, b as u32)),
    };
    if matches!(format, 5..=8)
        || format_support(device, format) & wants == 0
        || !width.max(1).is_multiple_of(block_width)
        || !height.max(1).is_multiple_of(block_height)
    {
        return None;
    }
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_CUSTOM,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE,
        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
        ..Default::default()
    };
    let dimension = match shape {
        Shape::Flat => D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Shape::Volume => D3D12_RESOURCE_DIMENSION_TEXTURE3D,
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: dimension,
        Width: u64::from(width.max(1)),
        Height: height.max(1),
        DepthOrArraySize: u16::try_from(count.max(1)).ok()?,
        MipLevels: 1,
        Format: DXGI_FORMAT(format as i32),
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = placed(device, &heap, &desc);
    // SAFETY: plain creation; the texture is ours alone until it is
    // returned, written whole by the CPU under its mapping.
    unsafe {
        if made.is_none() {
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)
                .ok()?;
        }
        let made = made?;
        let none = D3D12_RANGE { Begin: 0, End: 0 };
        // A 3D texture is one subresource, its depth slices `plane` apart.
        let (subresources, each) = if shape == Shape::Volume { (1, plane * count as usize) } else { (count, plane) };
        for s in 0..subresources {
            let bytes = linear.get(s as usize * each..(s as usize + 1) * each)?;
            made.Map(s, Some(&none), None).ok()?;
            let written = made.WriteToSubresource(s, None, bytes.as_ptr().cast(), row as u32, plane as u32);
            made.Unmap(s, None);
            written.ok()?;
        }
        Some(made)
    }
}

/// Bytes of one heap tiny copies are placed in, one after the other
/// ([`placed`]).
const HEAP_BYTES: u64 = 4 << 20;

/// The heap tiny copies are placed in now, the bytes of it taken, and the
/// device it is of (a heap is never used on another).
static HEAP: Mutex<Option<(ID3D12Heap, u64, usize)>> = Mutex::new(None);

/// A tiny copy placed at 4 KiB in a heap of CPU-written memory (a committed
/// texture takes 64 KiB and some hundred microseconds to make). Memory is
/// never placed twice: a full heap is let go, and goes when the last
/// texture placed in it does (each holds it). `None`: not so (too big for
/// the small alignment, or refused); made committed instead.
fn placed(device: &ID3D12Device, heap: &D3D12_HEAP_PROPERTIES, desc: &D3D12_RESOURCE_DESC) -> Option<ID3D12Resource> {
    use windows::core::Interface;
    let mut desc = *desc;
    desc.Alignment = u64::from(D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT);
    // SAFETY: plain queries and creation.
    unsafe {
        let info = device.GetResourceAllocationInfo(0, &[desc]);
        if info.Alignment != desc.Alignment || info.SizeInBytes > 64 << 10 {
            return None;
        }
        let size = info.SizeInBytes.next_multiple_of(desc.Alignment);
        let mut held = HEAP.lock().unwrap_or_else(|e| e.into_inner());
        let on = device.as_raw() as usize;
        if held.as_ref().is_none_or(|&(_, used, of)| of != on || used + size > HEAP_BYTES) {
            let mut made: Option<ID3D12Heap> = None;
            device
                .CreateHeap(
                    &D3D12_HEAP_DESC {
                        SizeInBytes: HEAP_BYTES,
                        Properties: *heap,
                        Alignment: 0,
                        Flags: D3D12_HEAP_FLAG_DENY_BUFFERS | D3D12_HEAP_FLAG_DENY_RT_DS_TEXTURES,
                    },
                    &mut made,
                )
                .ok()?;
            *held = Some((made?, 0, on));
        }
        let (h, used, _) = held.as_ref()?;
        let (h, at): (ID3D12Heap, u64) = (h.clone(), *used);
        let mut made: Option<ID3D12Resource> = None;
        device.CreatePlacedResource(&h, at, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made).ok()?;
        if let Some((_, used, _)) = held.as_mut() {
            *used += size;
        }
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1.2.53 crashed (larp.exe+0x36051b, a write at 0xcd) on a placed view
    /// at a streaming handle: it asked `texture_at` there, which got no
    /// object. A handle is no texture of ours to copy.
    #[test]
    fn a_placed_view_at_a_streaming_handle_is_no_texture() {
        let mut resource = [0u32; 14];
        resource[0] = 3;
        assert!(crate::resource::placed_fills(&resource));
        let handle = crate::mips::HANDLE | 0x3002e35;
        let mut desc = [0u32; 16];
        desc[0] = 28;
        desc[1] = 4;
        desc[10] = handle as u32;
        desc[11] = (handle >> 32) as u32;
        assert!(matches!(view_words(&View::Placed(false, resource, desc)), Err(NoTiny::NotTexture)));
    }

    #[test]
    fn switches_are_on_unless_they_say_off() {
        assert!(switch_on(None));
        assert!(switch_on(Some("1")));
        assert!(switch_on(Some("")));
        for off in ["0", " 0 ", "off", "FALSE", "no"] {
            assert!(!switch_on(Some(off)), "{off}");
        }
    }

    #[test]
    fn the_tiny_level_is_at_most_sixteen_a_side() {
        assert_eq!(tiny_level_of(2048, 2048, 1, 12), 7);
        assert_eq!(tiny_level_of(16, 16, 1, 5), 0);
        assert_eq!(tiny_level_of(1024, 256, 1, 11), 6);
        // Too few levels: the last.
        assert_eq!(tiny_level_of(2048, 2048, 1, 3), 2);
        assert_eq!(tiny_level_of(64, 64, 64, 7), 2);
    }

    #[test]
    fn tiny_slices_by_dimension() {
        assert_eq!(tiny_slices(TEXTURE2D, 3, 9, 1), Ok((0, 1)));
        assert_eq!(tiny_slices(TEXTURE2D_ARRAY, 2, 3, 8), Ok((2, 3)));
        assert_eq!(tiny_slices(TEXTURE2D_ARRAY, 2, u32::MAX, 8), Ok((2, 6)));
        assert_eq!(tiny_slices(TEXTURECUBE, 0, 1, 6), Ok((0, 6)));
        assert_eq!(tiny_slices(TEXTURECUBE_ARRAY, 6, 2, 18), Ok((6, 12)));
        assert_eq!(tiny_slices(TEXTURECUBE, 0, 1, 1), Err(NoTiny::Slices));
        assert_eq!(tiny_slices(TEXTURE2D_ARRAY, 8, 1, 8), Err(NoTiny::Slices));
        assert_eq!(tiny_slices(TEXTURE2D_ARRAY, 0, 300, 300), Err(NoTiny::Slices));
        assert_eq!(tiny_slices(2, 0, 1, 1), Err(NoTiny::Dimension));
    }

    #[test]
    fn the_tiny_cache_lets_the_oldest_unused_go_first() {
        let mut order: std::collections::VecDeque<u32> = (0..5).collect();
        // 1 was served lately: 0 and 2 go, 1 goes to the back.
        let used = |k: &u32| Some(if *k == 1 { 1000 } else { 0 });
        let gone = keep_within(&mut order, 3, 1000, 64, used);
        assert_eq!(gone, vec![0, 2]);
        assert_eq!(order, std::collections::VecDeque::from(vec![3, 4, 1]));
        // No spins left: the oldest goes whatever its use.
        let mut order: std::collections::VecDeque<u32> = (0..3).collect();
        let gone = keep_within(&mut order, 2, 1000, 0, |_| Some(1000));
        assert_eq!(gone, vec![0]);
    }

    #[test]
    fn stand_in_mappings_and_formats() {
        assert!(mapping_ok(0x1688));
        assert!(!mapping_ok(0x0688));
        assert!(!mapping_ok(0x1688 | 6));
        assert!(!mapping_ok(0x3688));
        assert!(stand_in_format_ok(28));
        assert!(stand_in_format_ok(71));
        assert!(!stand_in_format_ok(0));
        assert!(!stand_in_format_ok(20));
        assert!(!stand_in_format_ok(45));
    }

    #[test]
    fn gather_reads_what_detile_does() {
        use larp_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};
        // A 64x64 R8G8B8A8 texture of seven levels in the 4 KiB standard
        // swizzle, bytes numbered: the tiny level gathered element by
        // element matches the level detiled from the whole.
        let t = Texture::new(&TextureDesc {
            dimension: Dimension::Tex2d,
            width: 64,
            height: 64,
            depth_or_array: 1,
            mips: 7,
            format: 28,
            samples: 1,
            swizzle: Swizzle::SW_4KB_S,
        })
        .expect("layout");
        let layout = &t.planes[0].layout;
        let tiled: Vec<u8> = (0..layout.size).map(|i| (i % 251) as u8).collect();
        let level = tiny_level_of(64, 64, 1, 7);
        assert_eq!(level, 2);
        let m = &layout.mips[level as usize];
        let row = m.width as usize * 4;
        let plane = row * m.height as usize;
        let mut detiled = vec![0u8; plane];
        layout.detile(&tiled, level, 0, &mut detiled, row, plane).expect("detile");
        let gathered = gather(layout, level, 0, 1, |offset, bytes| {
            bytes.copy_from_slice(&tiled[offset as usize..offset as usize + bytes.len()]);
            true
        })
        .expect("gather");
        assert_eq!(gathered, detiled);
    }
}
