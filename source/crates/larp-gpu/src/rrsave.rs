//! Pictures of Ray Reconstruction's guides, for a check flight:
//! `LARP_RR_GUIDES_SAVE=<seconds,...>` (off unless set; at most
//! [`MOST_TIMES`] times). At the first upscaler dispatch with guides of its
//! own frame (`crate::rrguide::prepare`) at or after each of those seconds
//! since the process was made, five PNG files go into the folder of the
//! run's log ([`folder`]): the specular and the diffuse albedo, the normals,
//! the roughness beside them, and the colour the upscaler is given. In the
//! specular one a target 2 that no longer holds the G-buffer shows by eye.
//!
//! On the title's thread only the copies into one read-back buffer are
//! recorded, with a mark behind them. The list holds the buffer; when the
//! list has run and is reset, a thread of its own reads, converts and writes
//! ([`Shots`]). The mark tells a list that never ran. A run with the switch
//! is not one to measure.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// Times taken from the switch; the rest are left out, and said.
const MOST_TIMES: usize = 8;

/// The mark the card writes behind the copies.
const DONE: u32 = 0x5252_4744;

/// `LARP_RR_GUIDES_SAVE`: seconds in rising order, and the words that are
/// none or too many.
fn parsed(value: &str) -> (Vec<f64>, Vec<String>) {
    let (mut times, mut refused) = (Vec::new(), Vec::new());
    for word in value.split(',').map(str::trim).filter(|w| !w.is_empty()) {
        match word.parse::<f64>() {
            Ok(seconds) if seconds.is_finite() && seconds >= 0.0 && times.len() < MOST_TIMES => times.push(seconds),
            _ => refused.push(word.to_owned()),
        }
    }
    times.sort_by(f64::total_cmp);
    (times, refused)
}

fn times() -> &'static [f64] {
    static TIMES: OnceLock<Vec<f64>> = OnceLock::new();
    TIMES.get_or_init(|| {
        let Ok(value) = std::env::var("LARP_RR_GUIDES_SAVE") else { return Vec::new() };
        let (times, refused) = parsed(&value);
        if !refused.is_empty() {
            tracing::warn!(?refused, "LARP_RR_GUIDES_SAVE: left out (seconds, at most {MOST_TIMES} of them)");
        }
        if !times.is_empty() {
            tracing::info!(
                seconds = ?times,
                "DLSS Ray Reconstruction: its guides are saved as pictures at these seconds (LARP_RR_GUIDES_SAVE)"
            );
        }
        times
    })
}

/// How many of `times` are taken once `now` is over, `taken` being taken;
/// `None` if none is newly due. Several due at once are one.
fn due(times: &[f64], taken: usize, now: f64) -> Option<usize> {
    let over = times.partition_point(|&t| t <= now);
    (over > taken).then_some(over)
}

/// Seconds since the process was made (since the first call, if Windows does
/// not say).
pub(crate) fn seconds() -> f64 {
    use std::time::{Instant, SystemTime, UNIX_EPOCH};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    static START: OnceLock<(Instant, f64)> = OnceLock::new();
    let &(first, before) = START.get_or_init(|| {
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [made, exited, kernel, user] = &mut t;
        // SAFETY: our own process and four valid out pointers.
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), made, exited, kernel, user) };
        let made = u64::from(made.dwHighDateTime) << 32 | u64::from(made.dwLowDateTime);
        // FILETIME: 100 ns units since 1601, 11,644,473,600 s before 1970.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64() + 11_644_473_600.0;
        let age = if ok != 0 { (now - made as f64 / 1e7).max(0.0) } else { 0.0 };
        (Instant::now(), age)
    });
    before + first.elapsed().as_secs_f64()
}

/// The folder of the run's log: that of the file the log goes to (standard
/// error), else `logs` beside the folder of the program, else
/// `LARP_DATA_DIR`.
pub(crate) fn folder() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, GetFileType, GetFinalPathNameByHandleW};
    let mut name = [0u16; 1024];
    let error = std::io::stderr().as_raw_handle();
    // SAFETY: plain queries of our own handle, into a buffer of the length
    // given.
    let len = unsafe {
        if error.is_null() || GetFileType(error) != FILE_TYPE_DISK {
            0
        } else {
            GetFinalPathNameByHandleW(error, name.as_mut_ptr(), name.len() as u32, 0) as usize
        }
    };
    if len != 0 && len < name.len() {
        let file = PathBuf::from(std::ffi::OsString::from_wide(&name[..len]));
        if let Some(folder) = file.parent() {
            return Some(folder.to_owned());
        }
    }
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.parent()?.join("logs")));
    beside
        .filter(|folder| folder.is_dir())
        .or_else(|| std::env::var_os("LARP_DATA_DIR").filter(|d| !d.is_empty()).map(PathBuf::from))
}

/// What a texture's texels are, and so how they become a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    /// Linear, 0 to 1.
    Albedo(&'static str),
    /// Unit vectors (shown as `x * 0.5 + 0.5`), and the roughness in the
    /// fourth.
    Normals,
    /// The picture's light, of any brightness.
    Colour,
}

struct Shot {
    what: What,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
}

/// The pictures one list copies out: written when this is dropped, which is
/// when the list that holds it has run and is reset.
struct Shots(Option<Taken>);

struct Taken {
    buffer: ID3D12Resource,
    /// The buffer's length: the mark is in its last four bytes.
    len: usize,
    shots: Vec<Shot>,
    /// The files' names up to the kind of picture.
    name: String,
    folder: PathBuf,
}

// SAFETY: a D3D12 buffer is free-threaded; the rest is plain data.
unsafe impl Send for Taken {}

impl Drop for Shots {
    fn drop(&mut self) {
        let Some(taken) = self.0.take() else { return };
        if let Err(e) = std::thread::Builder::new().name("rr-guides-save".into()).spawn(move || taken.write()) {
            tracing::warn!("LARP_RR_GUIDES_SAVE: no thread to write the pictures ({e})");
        }
    }
}

/// If a time of `LARP_RR_GUIDES_SAVE` is over: records the copies of
/// `guides`, just made on `list` for `render`, and of `colour`, the title's
/// texture the upscaler is given (`host`: its host copy).
pub(crate) fn take(
    list: &crate::host::HostList,
    guides: &crate::rrguide::Guides,
    colour: crate::object::This,
    host: Option<&ID3D12Resource>,
    render: [u32; 2],
) {
    static TAKEN: AtomicUsize = AtomicUsize::new(0);
    let times = times();
    let taken = TAKEN.load(Relaxed);
    if taken >= times.len() {
        return;
    }
    let now = seconds();
    let Some(over) = due(times, taken, now) else { return };
    if TAKEN.compare_exchange(taken, over, Relaxed, Relaxed).is_err() {
        return;
    }
    let Some(folder) = folder() else {
        tracing::warn!("LARP_RR_GUIDES_SAVE: no folder for the pictures (no log file, no logs folder, no LARP_DATA_DIR)");
        return;
    };
    let Some(device) = crate::host::host().map(|h| &h.device) else { return };
    // A title texture its shaders read is one the layer's copies read too
    // (`crate::barriers`). One of the layer's own is moved, and back.
    const COPY_SOURCE: u32 = 0x800;
    const NON_PIXEL_SHADER_RESOURCE: u32 = 0x40;
    let own = crate::resource::made_copy(colour).filter(|copy| copy.rest().is_some());
    if let Some(copy) = &own {
        list.own_use(copy, COPY_SOURCE);
    }
    let kind = if guides.corrected { "corrected" } else { "not-corrected" };
    let name = format!("rr-guides-{now:.0}s-frame{}-{kind}", crate::frame::current());
    let recorded = record(device, &list.list7, guides, host, render, name, folder);
    if let Some(copy) = &own {
        list.own_use(copy, NON_PIXEL_SHADER_RESOURCE);
    }
    match recorded {
        Ok(shots) => list.hold(Box::new(shots)),
        Err(why) => tracing::warn!("LARP_RR_GUIDES_SAVE: no pictures: {why}"),
    }
}

/// Records the copies: of the guides, in their resting state before and
/// after, and of `colour`, readable by a copy.
fn record(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList7,
    guides: &crate::rrguide::Guides,
    colour: Option<&ID3D12Resource>,
    render: [u32; 2],
    name: String,
    folder: PathBuf,
) -> Result<Shots, String> {
    let own = [
        (What::Albedo("specular"), &guides.specular),
        (What::Albedo("diffuse"), &guides.diffuse),
        (What::Normals, &guides.normals),
    ];
    let mut copies: Vec<(What, &ID3D12Resource)> = own.to_vec();
    if let Some(colour) = colour {
        // SAFETY: a plain query of a live resource.
        let d = unsafe { colour.GetDesc() };
        let covers = u64::from(render[0]) <= d.Width && render[1] <= d.Height;
        // (A copy of a part, which a multisampled texture does not allow.)
        if d.SampleDesc.Count == 1 && covers && Texel::of(d.Format).is_some() {
            copies.push((What::Colour, colour));
        } else {
            tracing::warn!(
                "LARP_RR_GUIDES_SAVE: no picture of the colour ({}x{}, DXGI format {}, {} samples)",
                d.Width,
                d.Height,
                d.Format.0,
                d.SampleDesc.Count
            );
        }
    }
    let mut len = 0u64;
    let shots: Vec<Shot> = copies
        .iter()
        .map(|&(what, texture)| {
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut bytes = 0;
            // SAFETY: a live resource; outputs for one subresource.
            unsafe {
                let desc = D3D12_RESOURCE_DESC {
                    Width: u64::from(render[0]),
                    Height: render[1],
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                    ..texture.GetDesc()
                };
                let from = len.next_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT));
                device.GetCopyableFootprints(&desc, 0, 1, from, Some(&mut footprint), None, None, Some(&mut bytes));
                len = from + bytes;
            }
            Shot { what, footprint }
        })
        .collect();
    len = len.next_multiple_of(4) + 4;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: len,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a resource.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)
    }
    .map_err(|e| format!("a read-back buffer of {len} bytes ({e})"))?;
    let buffer = buffer.ok_or("a read-back buffer")?;
    crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &heap, &buffer);
    let moved = |from, to| {
        own.map(|(_, guide)| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: a borrowed pointer, not released (ManuallyDrop).
                    pResource: unsafe { std::mem::transmute_copy(guide) },
                    StateBefore: from,
                    StateAfter: to,
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                }),
            },
        })
    };
    let rest = crate::rrguide::REST;
    let part = D3D12_BOX { left: 0, top: 0, front: 0, right: render[0], bottom: render[1], back: 1 };
    // SAFETY: an open list; live resources: the guides, which the caller's
    // list holds, the colour, an input of the list's, and the buffer, whose
    // footprints and mark lie inside it and which the caller holds.
    unsafe {
        list.ResourceBarrier(&moved(rest, D3D12_RESOURCE_STATE_COPY_SOURCE));
        for (shot, (_, texture)) in shots.iter().zip(&copies) {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: shot.footprint },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(*texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, Some(&part));
        }
        list.ResourceBarrier(&moved(D3D12_RESOURCE_STATE_COPY_SOURCE, rest));
        let mark = D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: buffer.GetGPUVirtualAddress() + len - 4, Value: DONE };
        list.WriteBufferImmediate(1, &mark, Some(&D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT));
    }
    Ok(Shots(Some(Taken { buffer, len: len as usize, shots, name, folder })))
}

impl Taken {
    /// Reads the buffer and writes the pictures (on a thread of its own).
    fn write(self) {
        let mut data = std::ptr::null_mut();
        // SAFETY: a read-back buffer of `len` bytes that nothing writes any
        // more: its list was reset. Unmapped after the last read.
        let written = unsafe {
            if let Err(e) = self.buffer.Map(0, None, Some(&mut data)) {
                tracing::warn!("LARP_RR_GUIDES_SAVE: the pictures cannot be read ({e})");
                return;
            }
            let written = self.pictures(std::slice::from_raw_parts(data.cast::<u8>(), self.len));
            self.buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            written
        };
        match written {
            Ok(files) => tracing::info!(
                folder = %self.folder.display(),
                ?files,
                "DLSS Ray Reconstruction: its guides saved as pictures (LARP_RR_GUIDES_SAVE)"
            ),
            Err(why) => tracing::warn!("LARP_RR_GUIDES_SAVE: {why}"),
        }
    }

    fn pictures(&self, bytes: &[u8]) -> Result<Vec<String>, String> {
        if bytes[self.len - 4..] != DONE.to_le_bytes() {
            return Err(format!("the list that copied {} never ran", self.name));
        }
        let mut files = Vec::new();
        for shot in &self.shots {
            let f = shot.footprint.Footprint;
            let texel = Texel::of(f.Format).ok_or("a format not read")?;
            let mut texels = Vec::with_capacity(f.Width as usize * f.Height as usize);
            for y in 0..f.Height as usize {
                let from = shot.footprint.Offset as usize + y * f.RowPitch as usize;
                let row = &bytes[from..][..f.Width as usize * texel.bytes()];
                texels.extend(row.chunks_exact(texel.bytes()).map(|t| texel.read(t)));
            }
            for (kind, rgb) in drawn(shot.what, &texels) {
                let file = format!("{}-{kind}.png", self.name);
                save(&self.folder.join(&file), f.Width, f.Height, &rgb)
                    .map_err(|e| format!("{file} could not be written ({e})"))?;
                files.push(file);
            }
        }
        Ok(files)
    }
}

fn save(path: &Path, width: u32, height: u32, rgb: &[[u8; 3]]) -> std::io::Result<()> {
    let mut raw = Vec::with_capacity((width as usize * 3 + 1) * height as usize);
    for row in rgb.chunks_exact(width.max(1) as usize) {
        raw.push(0);
        raw.extend_from_slice(row.as_flattened());
    }
    std::fs::write(path, crate::capture::png(width, height, &raw))
}

/// 0 to 1 as a byte (0 for what is no number).
fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    byte(if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 })
}

/// The pictures of `texels`, each with its kind for the file's name.
fn drawn(what: What, texels: &[[f32; 4]]) -> Vec<(&'static str, Vec<[u8; 3]>)> {
    let each = |of: &dyn Fn(&[f32; 4]) -> [u8; 3]| texels.iter().map(of).collect::<Vec<_>>();
    match what {
        What::Albedo(kind) => vec![(kind, each(&|t| [t[0], t[1], t[2]].map(srgb)))],
        What::Normals => vec![
            ("normals", each(&|t| [t[0], t[1], t[2]].map(|v| byte(v * 0.5 + 0.5)))),
            ("roughness", each(&|t| [byte(t[3]); 3])),
        ],
        What::Colour => {
            // Its middle brightness (the mean of the logarithm) to 0.18, and
            // the bright end bent under 1: a picture to compare shapes with,
            // not the title's own exposure.
            let lights = texels.iter().map(|t| 0.2126 * t[0] + 0.7152 * t[1] + 0.0722 * t[2]);
            let (sum, count) = lights
                .filter(|light| light.is_finite() && *light > 0.0)
                .fold((0f64, 0u64), |(sum, count), light| (sum + f64::from(light).ln(), count + 1));
            let scale = if count == 0 { 1.0 } else { (0.18 / (sum / count as f64).exp()) as f32 };
            let bent = |v: f32| {
                let v = v.max(0.0) * scale;
                srgb(v / (1.0 + v))
            };
            vec![("colour", each(&|t| [t[0], t[1], t[2]].map(bent)))]
        }
    }
}

/// The formats read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Texel {
    Half4,
    Float111110,
    Unorm8,
    Unorm1010102,
}

impl Texel {
    fn of(format: DXGI_FORMAT) -> Option<Texel> {
        match format {
            DXGI_FORMAT_R16G16B16A16_TYPELESS | DXGI_FORMAT_R16G16B16A16_FLOAT => Some(Texel::Half4),
            DXGI_FORMAT_R11G11B10_FLOAT => Some(Texel::Float111110),
            DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM => Some(Texel::Unorm8),
            DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM => Some(Texel::Unorm1010102),
            _ => None,
        }
    }

    fn bytes(self) -> usize {
        if self == Texel::Half4 { 8 } else { 4 }
    }

    fn read(self, t: &[u8]) -> [f32; 4] {
        let word = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
        match self {
            Texel::Half4 => std::array::from_fn(|i| half(u16::from_le_bytes([t[2 * i], t[2 * i + 1]]))),
            // (Halves without a sign and with a shorter fraction.)
            Texel::Float111110 => {
                [half((word & 0x7FF) as u16 * 16), half((word >> 11 & 0x7FF) as u16 * 16), half((word >> 22) as u16 * 32), 1.0]
            }
            Texel::Unorm8 => [t[0], t[1], t[2], t[3]].map(|b| f32::from(b) / 255.0),
            Texel::Unorm1010102 => {
                let ten = |at: u32| (word >> at & 0x3FF) as f32 / 1023.0;
                [ten(0), ten(10), ten(20), (word >> 30) as f32 / 3.0]
            }
        }
    }
}

fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let (exponent, fraction) = (i32::from(bits >> 10 & 31), f32::from(bits & 1023));
    sign * match exponent {
        0 => fraction * (-24f32).exp2(),
        31 if fraction == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        e => (1024.0 + fraction) * ((e - 25) as f32).exp2(),
    }
}

/// For the pass's tests on a device of their own: records as [`take`] does;
/// what is given back writes the files once the list has run.
#[cfg(test)]
pub(crate) fn record_for_test(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList7,
    guides: &crate::rrguide::Guides,
    colour: Option<&ID3D12Resource>,
    render: [u32; 2],
    folder: &Path,
) -> impl FnOnce() + use<> {
    let made = record(device, list, guides, colour, render, "test".to_owned(), folder.to_owned());
    let taken = made.expect("recorded").0.take().expect("taken");
    move || taken.write()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_times_are_seconds_in_order_and_bounded() {
        assert_eq!(parsed(" 90, 30.5,,60 "), (vec![30.5, 60.0, 90.0], Vec::new()));
        let (times, refused) = parsed("5,x,-1,inf");
        assert_eq!((times, refused.len()), (vec![5.0], 3));
        let (times, refused) = parsed("1,2,3,4,5,6,7,8,9,10");
        assert_eq!((times.len(), refused), (MOST_TIMES, vec!["9".to_owned(), "10".to_owned()]));
        assert_eq!(parsed(""), (Vec::new(), Vec::new()));
    }

    #[test]
    fn each_time_is_taken_once_and_those_missed_together_as_one() {
        let times = [30.0, 60.0, 90.0];
        assert_eq!(due(&times, 0, 29.9), None);
        assert_eq!(due(&times, 0, 30.0), Some(1));
        assert_eq!(due(&times, 1, 45.0), None);
        assert_eq!(due(&times, 1, 100.0), Some(3));
        assert_eq!(due(&times, 3, 1e9), None);
        assert_eq!(due(&[], 0, 1e9), None);
    }

    #[test]
    fn the_clock_counts_from_the_process_not_from_the_first_call() {
        let (a, b) = (seconds(), seconds());
        assert!(a >= 0.0 && b >= a && a < 86_400.0, "{a}, {b}");
    }

    #[test]
    fn texels_are_read_by_their_format() {
        assert_eq!([0x3C00, 0xC000, 0x3800, 0x0001].map(half), [1.0, -2.0, 0.5, (-24f32).exp2()]);
        assert!(half(0x7C00).is_infinite() && half(0x7E00).is_nan());
        // 1, 2 and 0.5 in 11, 11 and 10 bits.
        let word = 0x3C0u32 | 0x400 << 11 | 0x1C0 << 22;
        assert_eq!(Texel::Float111110.read(&word.to_le_bytes()), [1.0, 2.0, 0.5, 1.0]);
        assert_eq!(Texel::Unorm1010102.read(&(1023u32 | 3 << 30).to_le_bytes()), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(Texel::of(DXGI_FORMAT_D32_FLOAT), None);
    }

    #[test]
    fn a_picture_shows_a_value_where_one_looks_for_it() {
        let t = [[1.0, 0.0, -1.0, 0.5]];
        assert_eq!(drawn(What::Normals, &t), [("normals", vec![[255, 128, 0]]), ("roughness", vec![[128; 3]])]);
        assert_eq!(drawn(What::Albedo("specular"), &[[0.5, 1.0, f32::NAN, 1.0]]), [("specular", vec![[188, 255, 0]])]);
        // Whatever the light's level, its middle is the same grey.
        for level in [0.001, 1.0, 5000.0] {
            assert_eq!(drawn(What::Colour, &[[level, level, level, 1.0]])[0].1, [[srgb(0.18 / 1.18); 3]], "{level}");
        }
    }
}
