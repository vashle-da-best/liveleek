//! Tests of `crate::rrrays`: which programs of the title's are followed, the
//! sizes, and the passes on known pictures (WARP: no card is used).

use super::*;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::Interface;

// ----------------------------------------------------------------------------
// What is followed, and what is asked for

#[test]
fn only_the_opaque_chains_filters_and_its_history_copy_are_followed() {
    assert_eq!(step("63381c3250b287fa"), Some(Step::Filter));
    assert_eq!(step("ff6fdf23ce0b9048"), Some(Step::Filter));
    assert_eq!(step("6fad2980c2774c90"), Some(Step::History));
    // The see-through surfaces' filter, the temporal pass, the last blur,
    // the ray choice, the lighting, nothing.
    for other in ["0b922bb75dab88ed", "71883e40620a567a", "dce085c07b9414b6", "7168dd781ca7efb9", LIGHTING, ""] {
        assert_eq!(step(other), None, "{other}");
    }
}

#[test]
fn the_strength_is_a_share_and_one_without_a_number() {
    for (text, wanted) in [(None, 1.0), (Some(""), 1.0), (Some("0"), 0.0), (Some(" 0.5 "), 0.5), (Some("7"), 1.0)] {
        assert_eq!(strength(text), wanted, "{text:?}");
    }
    for (text, wanted) in [("-1", 0.0), ("nan", 1.0), ("inf", 1.0), ("half", 1.0)] {
        assert_eq!(strength(Some(text)), wanted, "{text:?}");
    }
}

#[test]
fn the_frames_to_save_are_in_order_and_few() {
    assert_eq!(saves(None), Vec::<u64>::new());
    assert_eq!(saves(Some("900, 300,x,,300")), [300, 900]);
    assert_eq!(saves(Some("9,8,7,6,5,4,3,2,1")).len(), 8);
    // Seconds instead, for a run that goes by the clock.
    assert_eq!(saves(Some("240s, 200s")), [200, 240]);
    assert!(by_clock(Some("240s, 200s")) && !by_clock(Some("900")) && !by_clock(None) && !by_clock(Some("")));
}

/// The chain's constants as the title makes them from its textures' sizes,
/// with something in every other word.
fn b17(traced: [u32; 2], full: [u32; 2]) -> Vec<u8> {
    let mut words = [7f32; CHAIN_BYTES as usize / 4];
    words[..2].copy_from_slice(&traced.map(|v| v as f32));
    words[12..14].copy_from_slice(&full.map(|v| v as f32));
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[test]
fn the_sizes_are_the_textures_own_or_nothing_is_taken() {
    // The flight's: DLSS at 0.58 of 3440x1440, on the title's grid of 16.
    let flown = Sizes { traced: [1000, 416], full: [2000, 832], scale: 2 };
    assert_eq!(sizes([1000, 416], [2000, 832]), Ok(flown));
    // Odd pictures, their grids rounded up or down.
    let odd = Sizes { traced: [998, 418], full: [1995, 835], scale: 2 };
    assert_eq!(sizes([998, 418], [1995, 835]), Ok(odd));
    assert_eq!(sizes([997, 417], [1995, 835]), Ok(Sizes { traced: [997, 417], ..odd }));
    // The highest tier: a ray a pixel.
    let whole = Sizes { traced: [1996, 836], full: [1996, 836], scale: 1 };
    assert_eq!(sizes([1996, 836], [1996, 836]), Ok(whole));
    // Textures that are no such pair.
    for (traced, full) in [
        ([0, 0], [1996, 836]),
        ([499, 209], [1996, 836]),
        ([998, 836], [1996, 836]),
        ([1996, 836], [998, 418]),
        ([996, 418], [1996, 836]),
        ([10_000, 10_000], [20_000, 20_000]),
    ] {
        assert!(sizes(traced, full).is_err(), "{traced:?} of {full:?}");
    }
}

/// A view's size is that of the level it shows.
#[test]
fn a_views_level_is_read_where_its_kind_has_it() {
    let words: [u32; 10] = std::array::from_fn(|i| i as u32 + 1);
    let placed: [u32; 16] = std::array::from_fn(|i| i as u32 + 1);
    for (view, wanted) in [
        (View::Shader(0x1000, Some(words)), 5),
        (View::Unordered(0x1000, 0, Some(words)), 3),
        (View::Placed(false, [0; 14], placed), 5),
        (View::Placed(true, [0; 14], placed), 3),
        (View::Shader(0x1000, None), 0),
        (View::Unordered(0x1000, 0, None), 0),
    ] {
        assert_eq!(level(&view), wanted, "{view:?}");
    }
}

#[test]
fn a_colour_whose_values_would_be_rounded_is_left_to_the_title() {
    assert_eq!(colour_read(DXGI_FORMAT_R16G16B16A16_TYPELESS), Some(DXGI_FORMAT_R16G16B16A16_FLOAT));
    assert_eq!(colour_read(DXGI_FORMAT_R11G11B10_FLOAT), Some(DXGI_FORMAT_R11G11B10_FLOAT));
    for format in [DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM] {
        assert_eq!(colour_read(format), None);
    }
}

/// Two objects of the title's over one memory are one picture (it writes the
/// finished reflection as integers and reads it as colours).
#[test]
fn the_light_the_lighting_reads_is_known_by_its_memory() {
    let memory = |object: usize| match object {
        0x1000 | 0x2000 => Some(0x1_0000_5000),
        0x3000 => Some(0x1_0000_6000),
        _ => None,
    };
    let of = |view: View| identity(&view, &memory);
    let taken = of(View::Unordered(0x1000, 0, Some([1; 10])));
    let mut desc = [0u32; 16];
    (desc[10], desc[11]) = (0x5000, 1);
    for (view, same) in [
        (View::Shader(0x1000, None), Some(true)),
        (View::Shader(0x2000, None), Some(true)),
        (View::Placed(false, [0; 14], desc), Some(true)),
        (View::Shader(0x3000, None), Some(false)),
        // An object without memory of its own to compare, or no texture.
        (View::Shader(0x4000, None), None),
        (View::Placed(false, [0; 14], [0; 16]), None),
        (View::Constant(0x5000, 16), None),
    ] {
        assert_eq!(taken.same(of(view.clone())), same, "{view:?}");
    }
    let bare = Of { object: 0x4000, memory: None };
    assert_eq!(bare.same(bare), Some(true));
}

#[test]
fn the_lightings_picture_is_looked_for_until_the_next_frame_is_over() {
    let of = |object, memory| Of { object, memory: Some(memory) };
    let wanted = || Wanted { taken: of(1, 100), frame: 7, read: Vec::new() };
    // Another picture first (another thread's list, an earlier frame's).
    let mut w = wanted();
    assert_eq!(w.seen(Some(of(2, 200)), 7), None);
    assert_eq!(w.seen(None, 7), None);
    let said = w.seen(Some(of(3, 100)), 8).expect("found");
    assert!(said.contains("same=true (two objects over one memory; read 1 frames later)"), "{said}");
    assert!(wanted().seen(Some(of(1, 100)), 7).expect("found").contains("one object; read 0 frames"));
    // Never: said once the frames are over, and not as a wrong picture.
    let mut w = wanted();
    assert_eq!(w.seen(Some(of(2, 200)), 8), None);
    let said = w.seen(Some(of(2, 200)), 9).expect("given up");
    assert!(said.contains("same=not seen") && said.contains("does not prove"), "{said}");
    assert_eq!(w.read, [of(2, 200)]);
}

/// Each picture's first filter takes the rays and the second does not, on
/// whichever lists: the frame's number, which may change between the two, has
/// no say.
#[test]
fn every_pictures_first_filter_takes_the_rays() {
    let (std, full, copy) = ("63381c3250b287fa", "ff6fdf23ce0b9048", "6fad2980c2774c90");
    let mut last = None;
    let mut taken = |list, program: &str| first_of_picture(&mut last, list, step(program).unwrap(), program);
    for list in [1, 1, 2, 1] {
        assert_eq!([std, full, copy].map(|p| taken(list, p)), [true, false, true]);
    }
    // Without its history copy, and in the other order.
    assert_eq!([std, full, std, full].map(|p| taken(1, p)), [true, false, true, false]);
    assert_eq!([full, std, full, std].map(|p| taken(1, p)), [true, false, true, false]);
    // One filter alone.
    assert_eq!([std, std, std].map(|p| taken(1, p)), [true, true, true]);
    // Two pictures recorded at once: twice rather than never.
    assert_eq!([(3, std), (4, std), (3, full), (4, full)].map(|(l, p)| taken(l, p)), [true; 4]);
}

#[test]
fn a_run_without_the_corrected_guides_is_told_so() {
    assert_eq!(guides_warning(0, 500), None);
    let said = guides_warning(3, 500).expect("a warning");
    for part in ["WITHOUT the corrected guides for 3 of 500 pictures", "LARP_RR_GUIDES=1"] {
        assert!(said.contains(part), "{said}");
    }
}

#[test]
fn the_share_of_blocks_with_a_ray_is_said_for_the_picture_and_the_run() {
    let said = Share::line([200, 50, 140, 10], [1000, 400, 500, 100], 5, false);
    for part in ["25.0% of the 200 blocks", "cancelled 70.0%", "never traced 5.0%", "40.0% over the 5", "KEEP_RAYS off"] {
        assert!(said.contains(part), "{said}");
    }
    assert!(Share::line([0; 4], [0; 4], 1, true).contains("0.0% of the 0 blocks"));
}

/// Every picture is in the line, under what became of it.
#[test]
fn the_log_says_how_many_pictures_got_the_rays_and_why_the_others_did_not() {
    let mut t = Tally::NONE;
    let due: Vec<u64> = (0..900).filter_map(|_| t.picture(None)).map(|u| u.pictures).collect();
    assert_eq!(due, [120, 300, 600, 900]);

    // A run in which no capture ever worked, as flown once: a warning.
    let mut t = Tally::NONE;
    t.captured(Step::Filter, Some("no copy on the card"));
    t.captured(Step::History, Some("the finished reflection came before any rays"));
    let until = (0..120).find_map(|_| t.picture(Some("no reflection rays were taken"))).expect("due at 120");
    let (line, warning) = t.line(&until);
    assert!(warning, "{line}");
    for part in ["NONE of the 120 pictures", "120: no reflection rays were taken", "the last capture failed: no copy on the card"] {
        assert!(line.contains(part), "{line}");
    }

    // One that works: two sizes, each picture with its own reason.
    let mut t = Tally::NONE;
    t.captured(Step::Filter, Some("a fault that went away"));
    t.captured(Step::Filter, None);
    for _ in 0..20 {
        assert_eq!(t.picture(Some("Ray Reconstruction has no guides")), None);
    }
    let until = (0..280).filter_map(|_| t.picture(None)).last().expect("due at 300");
    let named = [500.0f32, 208.0, 1000.0, 416.0].map(f32::to_bits);
    t.landed(0, &[0, 0, 100, 2, 0, 0, 0, 0, 0]);
    t.landed(1, &[0, 0, 150, 4, 5, named[0], named[1], named[2], named[3]]);
    // (An earlier list that lands late takes nothing back.)
    t.landed(1, &[0, 0, 90, 1, 0, 0, 0, 0, 0]);
    let (line, warning) = t.line(&until);
    assert!(!warning, "{line}");
    for part in [
        "250 of the 300 pictures",
        "50 did not",
        "20: Ray Reconstruction has no guides",
        "6: no fresh capture",
        "5: the chain's constants on the card name other sizes",
        "a ray grid of 500x208, a picture of 1000x416",
        "19: not told by the card yet",
    ] {
        assert!(line.contains(part), "{part}: {line}");
    }
    assert!(!line.contains("the last capture failed"), "{line}");

    // Reasons without end do not make a line without end.
    let mut t = Tally::NONE;
    let until = (0..120).find_map(|i| t.picture(Some(&format!("reason {i}")))).expect("due");
    assert_eq!(until.refused.len(), Tally::REASONS + 1);
    assert_eq!(until.refused.iter().map(|(_, n)| n).sum::<u64>(), 120);
}

/// What the captures take is in the layer's account of the card's memory.
#[test]
fn the_captures_memory_is_counted_on_warp() {
    let bench = Bench::new();
    let sizes = Sizes { traced: [998, 418], full: [1995, 835], scale: 2 };
    let set = Set::new(&bench.device, sizes).expect("the buffers");
    let bytes = [998 * 418 * 8u64, 1995 * 835 * 4, STATE_BYTES].map(|b| b.next_multiple_of(64 << 10));
    for (made, bytes) in set.buffers.iter().zip(bytes) {
        assert_eq!(crate::hostmem::counted(made), Some((crate::hostmem::Pool::FrameGen, bytes)));
    }
    let back = buffer(&bench.device, 16, true).expect("a readback");
    assert_eq!(crate::hostmem::counted(&back), Some((crate::hostmem::Pool::ReadBack, 64 << 10)));
}

#[test]
fn every_program_is_in_its_place_and_compiles() {
    for (i, (program, define, entry)) in PROGRAMS.iter().enumerate() {
        assert_eq!(*program as usize, i);
        crate::host::compile(&format!("{define}{SOURCE}"), *entry, windows::core::s!("cs_5_1"))
            .unwrap_or_else(|e| panic!("rrrays.hlsl, {program:?}: {e}"));
    }
}

// ----------------------------------------------------------------------------
// The passes

/// A picture and what the title's chain left for it.
#[derive(Clone)]
struct Scene {
    sizes: Sizes,
    /// The card's b17.
    constants: Vec<u8>,
    /// By traced pixel.
    light: Vec<[f32; 4]>,
    record: Vec<u32>,
    /// By pixel.
    mask: Vec<[u8; 2]>,
    clean: Vec<u32>,
    colour: Vec<[f32; 4]>,
    normals: Vec<[f32; 4]>,
    specular: Vec<[f32; 4]>,
    depth: Vec<f32>,
}

const SKY: f32 = 0.0;
/// A record's bit for a ray the title cancelled.
const CANCELLED: u32 = 0x2000_0000;
/// A reflecting pixel's mask, and one that only something else reads.
const REFLECTS: [u8; 2] = [0, 1];

/// R9G9B9E5 with one exponent: `m` / 512 * 2 to the power `e`.
fn packed(m: [u32; 3], e: i32) -> u32 {
    m[0] | m[1] << 9 | m[2] << 18 | ((e + 15) as u32) << 27
}

fn unpacked(v: u32) -> [f32; 3] {
    [v & 511, v >> 9 & 511, v >> 18 & 511].map(|m| m as f32 * 2f32.powi((v >> 27) as i32 - 24))
}

impl Scene {
    /// Every pixel reflects, every ray lives; all values are exact halves.
    fn flat(traced: [u32; 2], full: [u32; 2]) -> Scene {
        let scale = if traced[0] < full[0] { 2 } else { 1 };
        let texels = (full[0] * full[1]) as usize;
        let rays = traced[0] * traced[1];
        Scene {
            sizes: Sizes { traced, full, scale },
            constants: b17(traced, full),
            light: vec![[0.5, 0.25, 1.0, 1.0]; rays as usize],
            // Each ray went to another of its block's pixels.
            record: (0..rays).map(|i| (i * 7 / 3 % 4) << 24 | 0x123456).collect(),
            mask: vec![REFLECTS; texels],
            clean: vec![packed([256, 128, 511], 0); texels],
            colour: vec![[4.0, 5.0, 6.0, 0.75]; texels],
            normals: vec![[0.0, 0.0, 1.0, 0.5]; texels],
            specular: vec![[0.25, 0.5, 0.125, 1.0]; texels],
            depth: vec![0.5; texels],
        }
    }

    fn at(&self, x: u32, y: u32) -> usize {
        (y * self.sizes.full[0] + x) as usize
    }

    /// The picture by the module's text, worked out apart from the shader.
    fn wanted(&self, strength: f32) -> Vec<[f32; 4]> {
        let Sizes { traced, full, scale } = self.sizes;
        let mut out = self.colour.clone();
        for y in 0..full[1] {
            for x in 0..full[0] {
                let i = self.at(x, y);
                let block = [x / scale, y / scale];
                if block[0] >= traced[0] || block[1] >= traced[1] {
                    continue;
                }
                let ray = (block[1] * traced[0] + block[0]) as usize;
                let (light, record) = (self.light[ray], self.record[ray]);
                let own = if scale == 2 { [record >> 24 & 1, record >> 25 & 1] } else { [0, 0] };
                let reflects = |dx: u32, dy: u32| {
                    let (x, y) = (block[0] * scale + dx, block[1] * scale + dy);
                    let green = if x < full[0] && y < full[1] { self.mask[self.at(x, y)][1] } else { 0 };
                    green != 0 && green & 4 == 0
                };
                let live = record != u32::MAX
                    && record & 0x2000_0000 == 0
                    && light[..3].iter().all(|v| v.is_finite() && *v >= 0.0);
                let here = [x % scale, y % scale];
                if !live
                    || !reflects(own[0], own[1])
                    || !reflects(here[0], here[1])
                    || self.normals[i][3] < SMOOTH
                    || self.depth[i] == SKY
                {
                    continue;
                }
                let count = (0..scale * scale).filter(|k| reflects(k % 2, k / 2)).count() as f32;
                let mut raw = [0.0; 3];
                if here == own {
                    raw = [0, 1, 2].map(|c| light[c] * count);
                    let most = raw.iter().fold(0.0f32, |a, b| a.max(*b));
                    if most > CAP {
                        raw = raw.map(|v| v * (CAP / most));
                    }
                }
                let clean = unpacked(self.clean[i]);
                let weight = [0, 1, 2].map(|c| strength * self.specular[i][c]);
                // The share of its worth the reflection still has in the
                // channel it has least in.
                let kept = (0..3)
                    .filter(|&c| weight[c] * clean[c] > 0.0)
                    .map(|c| out[i][c] / (weight[c] * clean[c]))
                    .fold(1.0, f32::min);
                for c in 0..3 {
                    out[i][c] = (out[i][c] + kept * weight[c] * (raw[c] - clean[c])).max(0.0);
                }
            }
        }
        out
    }
}

/// What is recorded into the list, in the order the card runs it.
#[derive(Clone, Copy)]
enum Run {
    Rays,
    Clean,
    Swap(f32),
}

struct Bench {
    device: ID3D12Device,
    passes: Passes,
}

fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let (e, m) = (i32::from(bits >> 10 & 31), f32::from(bits & 1023));
    sign * if e == 0 { m * 2f32.powi(-24) } else { (1024.0 + m) * 2f32.powi(e - 25) }
}

/// What the lists of a test gave: the picture as halves' bits, the state's
/// first four words, and those of a refusal: how many, and the sizes named.
struct Given {
    picture: Vec<[u16; 4]>,
    state: [u32; 4],
    refused: (u32, [f32; 4]),
}

impl Bench {
    fn new() -> Bench {
        // SAFETY: a plain DXGI call.
        Bench::on(|factory| unsafe { factory.EnumWarpAdapter() })
    }

    fn on(adapter: impl FnOnce(&IDXGIFactory4) -> windows::core::Result<IDXGIAdapter>) -> Bench {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain DXGI and D3D12 calls.
        let device = unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a DXGI factory");
            let adapter = adapter(&factory).expect("an adapter");
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a device");
            device.expect("a device")
        };
        let passes = Passes::new(&device, true).unwrap_or_else(|e| panic!("the passes: {e}"));
        Bench { device, passes }
    }

    /// A texture of `texels`, written in place (a software device's memory
    /// is the system's).
    fn texture<T>(&self, size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES, texels: &[T]) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: if state == D3D12_RESOURCE_STATE_UNORDERED_ACCESS {
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
            } else {
                D3D12_RESOURCE_FLAG_NONE
            },
            ..Default::default()
        };
        assert_eq!(texels.len(), (size[0] * size[1]) as usize);
        let made = committed(&self.device, &heap, &desc, state).expect("a texture");
        let row = size[0] * size_of::<T>() as u32;
        // SAFETY: a CPU-visible texture of this size, and as many texels.
        unsafe {
            made.Map(0, None, None).expect("mapped");
            made.WriteToSubresource(0, None, texels.as_ptr().cast(), row, 0).expect("written");
            made.Unmap(0, None);
        }
        made
    }

    /// A buffer of these bytes on the card.
    fn bytes(&self, bytes: &[u8]) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes.len() as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let made = committed(&self.device, &heap, &desc, D3D12_RESOURCE_STATE_GENERIC_READ).expect("a buffer");
        let mut at = std::ptr::null_mut();
        // SAFETY: an upload buffer of this many bytes.
        unsafe {
            made.Map(0, None, Some(&mut at)).expect("mapped");
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast(), bytes.len());
            made.Unmap(0, None);
        }
        made
    }

    /// Records with `record`, runs it and waits; the readback buffers it
    /// gave, read.
    fn submit(&self, record: impl FnOnce(&ID3D12GraphicsCommandList) -> Vec<(ID3D12Resource, u64)>) -> Vec<Vec<u8>> {
        // SAFETY: objects of this device, alive until the wait below ends.
        let read = unsafe {
            let kind = D3D12_COMMAND_LIST_TYPE_COMPUTE;
            let queue: ID3D12CommandQueue = self
                .device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() })
                .expect("a queue");
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind).expect("an allocator");
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, kind, &allocator, None).expect("a list");
            let read = record(&list);
            list.Close().expect("closed");
            queue.ExecuteCommandLists(&[Some(list.cast().expect("a command list"))]);
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            queue.Signal(&fence, 1).expect("a signal");
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while fence.GetCompletedValue() < 1 {
                assert!(std::time::Instant::now() < until, "the passes did not run");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            read
        };
        read.iter().map(|(buffer, bytes)| bytes_of(buffer, *bytes).expect("read")).collect()
    }

    fn set(&self, scene: &Scene) -> Set {
        Set::new(&self.device, scene.sizes).expect("the buffers")
    }

    /// The blocks of `scene` as the log's share counts them.
    fn count(&self, scene: &Scene) -> [u32; 4] {
        let Sizes { traced, full, .. } = scene.sizes;
        let light = self.texture(traced, DXGI_FORMAT_R32G32B32A32_FLOAT, REST, &scene.light);
        let record = self.texture(traced, DXGI_FORMAT_R32_UINT, REST, &scene.record);
        let mask = self.texture(full, DXGI_FORMAT_R8G8_UINT, REST, &scene.mask);
        let into = buffer(&self.device, 16, false).expect("a buffer");
        let constants = self.bytes(&scene.constants);
        let read = self.submit(|l| {
            let table = self.passes.table();
            for (i, r) in [&light, &record, &mask].into_iter().enumerate() {
                // SAFETY: a live resource and a slot of the heap.
                unsafe { self.device.CreateShaderResourceView(r, None, self.passes.slot(table, i as u32)) };
            }
            // SAFETY: a plain query of a live buffer.
            let constants = unsafe { constants.GetGPUVirtualAddress() };
            scene.sizes.count(&self.passes, l, table, constants, &into);
            vec![(read_back(&self.device, l, &into, 16).expect("a readback"), 16)]
        });
        [0, 1, 2, 3].map(|i| word(&read[0], i))
    }

    /// Runs `runs` for `scene`, one list, with `set`.
    fn run(&self, scene: &Scene, set: &Set, runs: &[Run]) -> Given {
        let constants = self.bytes(&scene.constants);
        // SAFETY: a plain query of a live buffer.
        self.run_by(scene, set, runs, unsafe { constants.GetGPUVirtualAddress() })
    }

    /// [`Bench::run`] with the chain's constants at `constants` on the card.
    fn run_by(&self, scene: &Scene, set: &Set, runs: &[Run], constants: u64) -> Given {
        let Sizes { traced, full, .. } = scene.sizes;
        let float4 = DXGI_FORMAT_R32G32B32A32_FLOAT;
        let light = self.texture(traced, float4, REST, &scene.light);
        let record = self.texture(traced, DXGI_FORMAT_R32_UINT, REST, &scene.record);
        let mask = self.texture(full, DXGI_FORMAT_R8G8_UINT, REST, &scene.mask);
        let clean = self.texture(full, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, &scene.clean);
        let bits: Vec<[u16; 4]> = scene.colour.iter().map(|c| c.map(to_half)).collect();
        let colour = self.texture(full, DXGI_FORMAT_R16G16B16A16_FLOAT, REST, &bits);
        let normals = self.texture(full, float4, REST, &scene.normals);
        let specular = self.texture(full, float4, REST, &scene.specular);
        let depth = self.texture(full, DXGI_FORMAT_R32_FLOAT, REST, &scene.depth);
        let bytes = u64::from(full[0] * full[1]) * 8;
        let into = buffer(&self.device, bytes, false).expect("a buffer");
        let state = buffer(&self.device, STATE_BYTES, false).expect("a buffer");
        let (device, passes) = (&self.device, &self.passes);
        let read = self.submit(|l| {
            for run in runs {
                let table = passes.table();
                match *run {
                    Run::Rays => {
                        for (i, r) in [&light, &record, &mask].into_iter().enumerate() {
                            // SAFETY: a live resource and a slot of the heap.
                            unsafe { device.CreateShaderResourceView(r, None, passes.slot(table, i as u32)) };
                        }
                        set.take_rays(passes, l, table, constants);
                    }
                    Run::Clean => {
                        let at = passes.slot(table, UNORDERED);
                        // SAFETY: as above.
                        unsafe { device.CreateUnorderedAccessView(&clean, None::<&ID3D12Resource>, None, at) };
                        set.take_clean(passes, l, table);
                    }
                    Run::Swap(strength) => {
                        let reads = [
                            (&colour, DXGI_FORMAT_R16G16B16A16_FLOAT),
                            (&normals, float4),
                            (&specular, float4),
                            (&depth, DXGI_FORMAT_R32_FLOAT),
                        ];
                        set.views(device, passes, table, reads);
                        set.swap(passes, l, table, strength, SKY);
                    }
                }
            }
            // The picture, by the save's own way out.
            let table = passes.table();
            let format = DXGI_FORMAT_R16G16B16A16_FLOAT;
            // SAFETY: as above.
            unsafe { device.CreateShaderResourceView(&set.picture, Some(&srv(format)), passes.slot(table, 0)) };
            let seen = Seen { table, texture: &set.picture, format, unordered: false, words: HALVES };
            assert_eq!(seen.run(passes, l, &into, full), HALVES);
            set.tell(passes, l, &state);
            vec![
                (read_back(device, l, &into, bytes).expect("a readback"), bytes),
                (read_back(device, l, &state, STATE_BYTES).expect("a readback"), STATE_BYTES),
            ]
        });
        Given {
            picture: read[0].chunks_exact(8).map(|t| [0, 1, 2, 3].map(|c| u16::from_le_bytes([t[c * 2], t[c * 2 + 1]]))).collect(),
            state: [0, 1, 2, 3].map(|i| word(&read[1], i)),
            refused: (word(&read[1], 4), [5, 6, 7, 8].map(|i| f32::from_bits(word(&read[1], i)))),
        }
    }
}

/// The bits of a half of the same value (the tests use no other).
fn to_half(v: f32) -> u16 {
    if v == 0.0 {
        return (v.to_bits() >> 16) as u16;
    }
    let bits = v.to_bits();
    assert_eq!(bits & 0x1FFF, 0, "{v} is no half");
    let e = (bits >> 23 & 255) as i32 - 127 + 15;
    assert!((1..31).contains(&e), "{v} is no normal half");
    ((bits >> 16 & 0x8000) | (e as u32) << 10 | (bits >> 13 & 1023)) as u16
}

const ALL: [Run; 3] = [Run::Rays, Run::Clean, Run::Swap(1.0)];

/// The title's colour, bit for bit.
fn assert_untouched(scene: &Scene, given: &Given, what: &str) {
    for (i, (got, colour)) in given.picture.iter().zip(&scene.colour).enumerate() {
        assert_eq!(*got, colour.map(to_half), "{what}: texel {i}");
    }
}

fn assert_wanted(scene: &Scene, given: &Given, strength: f32, what: &str) {
    let mut touched = 0;
    for (i, (got, wanted)) in given.picture.iter().zip(scene.wanted(strength)).enumerate() {
        let got = got.map(half);
        touched += usize::from(got != scene.colour[i]);
        for c in 0..4 {
            // (A half has eleven bits; a pixel that comes out black may do
            // so by a float's last bit.)
            let step = wanted[c].abs().max(1e-3) / 1000.0;
            assert!((got[c] - wanted[c]).abs() <= step, "{what}: texel {i}: {got:?}, not {wanted:?}");
        }
    }
    assert!(touched > 0, "{what}: nothing was put in");
}

/// Values of every kind, always the same ones: an odd picture whose last
/// blocks are half outside.
fn rough(traced: [u32; 2], full: [u32; 2]) -> Scene {
    let mut scene = Scene::flat(traced, full);
    let mut seed = 0x2545_F491u32;
    let mut next = |below: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % below
    };
    for (light, record) in scene.light.iter_mut().zip(&mut scene.record) {
        *light = [next(64) as f32 / 16.0, next(64) as f32 / 16.0, next(64) as f32 / 16.0, 0.0];
        *record = next(4) << 24 | next(1 << 24) | next(4) << 26;
        match next(8) {
            0 => *record |= 0x2000_0000,
            1 => *record = u32::MAX,
            2 => *light = [f32::NAN, 1.0, 1.0, 1.0],
            3 => *light = [1.0, f32::INFINITY, 1.0, 1.0],
            // Brighter than the cap, weighted or not.
            4 => *light = [300.0, 150.0, 0.0, 1.0],
            _ => {}
        }
    }
    for i in 0..scene.mask.len() {
        scene.mask[i] = [[9, 1], [9, 1], [0, 3], [0, 8], [7, 0], [0, 5]][next(6) as usize];
        scene.clean[i] = packed([next(512), next(512), next(512)], next(3) as i32);
        scene.colour[i] = [next(128) as f32 / 32.0, next(128) as f32 / 32.0, next(128) as f32 / 32.0, 1.0];
        scene.normals[i][3] = [0.0, 0.04, 0.06, 0.5, 1.0][next(5) as usize];
        scene.specular[i] = [next(9) as f32 / 8.0, next(9) as f32 / 8.0, next(9) as f32 / 8.0, 1.0];
        scene.depth[i] = [SKY, 0.25, 0.5, 1.0][next(4) as usize];
    }
    scene
}

#[test]
fn the_passes_give_the_picture_worked_out_apart_from_them_on_warp() {
    let bench = Bench::new();
    for (traced, full) in [([20, 11], [39, 21]), ([19, 10], [39, 21]), ([40, 24], [40, 24])] {
        let scene = rough(traced, full);
        for strength in [1.0, 0.5] {
            let given = bench.run(&scene, &bench.set(&scene), &[Run::Rays, Run::Clean, Run::Swap(strength)]);
            assert_wanted(&scene, &given, strength, &format!("{traced:?} of {full:?} at {strength}"));
            assert_eq!(given.state, [0, 0, 1, 0]);
        }
    }
}

/// The chain's constants lie in a buffer the GPU owns: the title's memory
/// there has rubbish, the card the true ones. (As flown: read from the
/// title's memory they named a grid of [9e-42, 0], and no picture of the
/// flight got its rays.)
#[test]
fn the_cards_constants_decide_and_not_the_titles_memory_on_warp() {
    let bench = Bench::new();
    let (traced, full) = ([20, 11], [39, 21]);
    let scene = rough(traced, full);
    let flown: Vec<u8> = [0x1998u32, 0, 0x3F, 0, 0x1A0, 0, 0x7FC0_0000, 0x3F].iter().flat_map(|w| w.to_le_bytes()).collect();
    let rubbish: Vec<u8> = flown.iter().copied().cycle().take(CHAIN_BYTES as usize).collect();
    let truth = b17(traced, full);
    for (title, card, wanted) in [(&rubbish, &truth, [0, 0, 1, 0]), (&truth, &rubbish, [0, 0, 0, 0])] {
        let on_the_card = bench.bytes(card);
        let address = title.as_ptr() as u64;
        let find = |kind: ResourceType, register: u32| {
            assert!(kind == ResourceType::Cbv && register == CHAIN);
            Some(View::Constant(address, title.len() as u32))
        };
        let copy_of = |at: u64, len: u64| {
            assert!(at == address && len <= CHAIN_BYTES);
            // SAFETY: a plain query of a live buffer.
            Ok(unsafe { on_the_card.GetGPUVirtualAddress() })
        };
        let constants = chain_constants(&find, 0x40, &copy_of).expect("the card's copy");
        let given = bench.run_by(&scene, &bench.set(&scene), &ALL, constants);
        assert_eq!(given.state, wanted);
        if wanted[2] == 1 {
            assert_wanted(&scene, &given, 1.0, "true constants on the card");
            assert_eq!(given.refused.0, 0);
        } else {
            assert_untouched(&scene, &given, "rubbish on the card");
            assert_eq!(given.refused.0, 1);
        }
    }
    // And no way back to the title's memory where the card has no copy.
    let find = |_: ResourceType, _: u32| Some(View::Constant(truth.as_ptr() as u64, truth.len() as u32));
    let why = chain_constants(&find, 0x40, &|_, _| Err("no copy on the card".to_owned())).expect_err("refused");
    assert!(why.contains("b17") && why.contains("no copy on the card"), "{why}");
    let on_card = |_: u64, _: u64| Ok(1u64);
    assert!(chain_constants(&|_, _| None, 0x40, &on_card).is_err());
    assert!(chain_constants(&|_, _| Some(View::Constant(0x1000, 0x30)), 0x40, &on_card).is_err());
}

/// The picture changes its size: a set of the size before is refused on the
/// card, by any of the four sides and by one pixel, and one of the new size
/// has the rays at its first picture.
#[test]
fn a_change_of_size_is_refused_until_the_captures_have_it_on_warp() {
    let bench = Bench::new();
    let before = rough([20, 11], [39, 21]);
    let set = bench.set(&before);
    let given = bench.run(&before, &set, &ALL);
    assert_eq!((given.state, given.refused.0), ([0, 0, 1, 0], 0));
    let mut refused = 0;
    for (traced, full) in [
        ([24, 12], [48, 24]),
        ([20, 11], [40, 21]),
        ([20, 11], [39, 22]),
        ([19, 11], [39, 21]),
        ([20, 10], [39, 21]),
    ] {
        let named = Scene { constants: b17(traced, full), ..before.clone() };
        let given = bench.run(&named, &set, &ALL);
        refused += 1;
        assert_untouched(&before, &given, &format!("the card names {traced:?} of {full:?}"));
        assert_eq!(given.state, [0, 0, 1, 0]);
        assert_eq!(given.refused, (refused, [traced[0], traced[1], full[0], full[1]].map(|v| v as f32)));
        // Nor are such blocks counted.
        assert_eq!(bench.count(&named)[0], u32::MAX);
    }
    // The size before again: the rays are back at once.
    let given = bench.run(&before, &set, &ALL);
    assert_wanted(&before, &given, 1.0, "the size before again");
    let after = rough([24, 12], [48, 24]);
    let given = bench.run(&after, &bench.set(&after), &ALL);
    assert_wanted(&after, &given, 1.0, "the new size");
    assert_eq!((given.state, given.refused.0), ([0, 0, 1, 0], 0));
}

#[test]
fn strength_0_gives_the_titles_colour_bit_for_bit_on_warp() {
    let bench = Bench::new();
    let scene = rough([20, 11], [39, 21]);
    let given = bench.run(&scene, &bench.set(&scene), &[Run::Rays, Run::Clean, Run::Swap(0.0)]);
    assert_untouched(&scene, &given, "strength 0");
}

/// The rays go to one pixel of a block and stand for all: the picture's
/// average stays where the title's reflection is the rays' average.
#[test]
fn a_flat_scene_keeps_its_average_on_warp() {
    let bench = Bench::new();
    let mut scene = Scene::flat([20, 12], [40, 24]);
    // What the rays bring, as R9G9B9E5 has it to the bit.
    scene.clean.fill(packed([128, 64, 256], 1));
    // Three of four pixels of a block reflect in the lower half: the pixel
    // the ray went to is one of them, whichever it was.
    for y in (12..24).step_by(2) {
        for x in (0..40).step_by(2) {
            let own = scene.record[(y / 2 * 20 + x / 2) as usize] >> 24 & 3;
            let not = own ^ 3;
            let at = scene.at(x + (not & 1), y + (not >> 1));
            scene.mask[at] = [0, 0];
        }
    }
    let given = bench.run(&scene, &bench.set(&scene), &ALL);
    assert_wanted(&scene, &given, 1.0, "flat");
    for c in 0..3 {
        let mean = |values: &mut dyn Iterator<Item = f32>| values.sum::<f32>() / 960.0;
        let got = mean(&mut given.picture.iter().map(|t| half(t[c])));
        let was = mean(&mut scene.colour.iter().map(|t| t[c]));
        assert!((got - was).abs() < was * 1e-3, "channel {c}: {got}, was {was}");
    }
}

/// The mean of the picture's channel `c` over `texels`.
fn mean(values: impl Iterator<Item = f32>) -> f32 {
    let (sum, n) = values.fold((0.0f64, 0u32), |(sum, n), v| (sum + f64::from(v), n + 1));
    (sum / f64::from(n)) as f32
}

/// The title shows less of the reflection than the guide says (occlusion,
/// fog) on a surface with little other light: the ray is dimmed alike, so
/// each block keeps its light and none of its pixels is cut off at black.
#[test]
fn a_dimmed_reflection_keeps_each_blocks_mean_on_warp() {
    let bench = Bench::new();
    // (Shares and other light are sums of few powers of two: exact halves.)
    for shown in [1.0, 0.75, 0.5, 0.25] {
        for other in [0.0, 0.25] {
            let mut scene = Scene::flat([20, 12], [40, 24]);
            let light = [0.5, 0.25, 1.0];
            scene.clean.fill(packed([128, 64, 256], 1));
            scene.specular.fill([1.0; 4]);
            scene.colour.fill([light[0] * shown + other, light[1] * shown + other, light[2] * shown + other, 1.0]);
            let given = bench.run(&scene, &bench.set(&scene), &ALL);
            let what = format!("{shown} of the reflection, other light {other}");
            assert_wanted(&scene, &given, 1.0, &what);
            for y in (0..24).step_by(2) {
                for x in (0..40).step_by(2) {
                    let block = [0, 1, 2, 3].map(|i| scene.at(x + (i & 1), y + (i >> 1)));
                    for c in 0..3 {
                        let got = mean(block.iter().map(|&i| half(given.picture[i][c])));
                        let was = scene.colour[block[0]][c];
                        assert!((got - was).abs() <= was * 2e-3, "{what}: block {x} {y}, channel {c}: {got}, was {was}");
                    }
                }
            }
        }
    }
}

/// Where the dimming changes within a block (a shadow's or the fog's edge)
/// one picture's block may be off, but not the pictures: a ray goes to each
/// pixel in one picture of four, and over those every pixel keeps its light.
#[test]
fn an_edge_of_the_dimming_keeps_each_pixels_mean_over_pictures_on_warp() {
    let bench = Bench::new();
    let mut scene = Scene::flat([20, 12], [40, 24]);
    let light = [0.5, 0.25, 1.0];
    scene.clean.fill(packed([128, 64, 256], 1));
    for i in 0..scene.colour.len() {
        let shown = [1.0, 0.25, 0.5, 0.0625, 0.75, 0.125, 0.0][i * 5 % 7];
        let specular = [1.0, 0.5, 0.25][i % 3];
        scene.specular[i] = [specular; 4];
        scene.colour[i] = [0, 1, 2, 3].map(|c| if c < 3 { specular * light[c] * shown } else { 1.0 });
    }
    let mut sums = vec![[0.0f32; 3]; scene.colour.len()];
    for own in 0..4 {
        scene.record.fill(own << 24);
        let given = bench.run(&scene, &bench.set(&scene), &ALL);
        assert_wanted(&scene, &given, 1.0, "an edge");
        for (sum, got) in sums.iter_mut().zip(&given.picture) {
            *sum = [0, 1, 2].map(|c| sum[c] + half(got[c]) / 4.0);
        }
    }
    for (i, (got, was)) in sums.iter().zip(&scene.colour).enumerate() {
        for c in 0..3 {
            assert!((got[c] - was[c]).abs() <= was[c] * 2e-3, "texel {i}, channel {c}: {}, was {}", got[c], was[c]);
        }
    }
}

#[test]
fn the_blocks_with_a_ray_are_counted_on_warp() {
    let bench = Bench::new();
    for (traced, full) in [([20, 11], [39, 21]), ([40, 24], [40, 24])] {
        let scene = rough(traced, full);
        let scale = scene.sizes.scale;
        // Reflecting blocks, and of them live, cancelled, never traced.
        let mut wanted = [0u32; 4];
        for (i, (&record, light)) in scene.record.iter().zip(&scene.light).enumerate() {
            let block = [i as u32 % traced[0], i as u32 / traced[0]];
            let covered = [0, 1, 2, 3].map(|k| {
                let (x, y) = (block[0] * scale + k % 2, block[1] * scale + k / 2);
                k < scale * scale && x < full[0] && y < full[1] && matches!(scene.mask[scene.at(x, y)][1], 1 | 3 | 8)
            });
            if !covered.contains(&true) {
                continue;
            }
            let own = if scale == 2 { (record >> 24 & 3) as usize } else { 0 };
            wanted[0] += 1;
            wanted[1] += u32::from(record < u32::MAX && record & CANCELLED == 0 && light[0].is_finite() && light[1].is_finite() && covered[own]);
            wanted[2] += u32::from(record < u32::MAX && record & CANCELLED != 0);
            wanted[3] += u32::from(record == u32::MAX);
        }
        assert!(wanted.iter().all(|n| *n > 0), "{wanted:?}");
        assert_eq!(bench.count(&scene), wanted);
    }
}

#[test]
fn a_capture_that_is_missing_old_or_out_of_order_leaves_the_titles_colour_on_warp() {
    let bench = Bench::new();
    let scene = Scene::flat([20, 12], [40, 24]);
    let swap = Run::Swap(1.0);
    for (what, runs, counts) in [
        ("nothing was taken", &[swap][..], [0, 1]),
        ("no finished reflection", &[Run::Rays, swap], [0, 1]),
        ("no rays", &[Run::Clean, swap], [0, 1]),
        // The finished reflection is an earlier picture's.
        ("the reflection before the rays", &[Run::Clean, Run::Rays, swap], [0, 1]),
        ("the picture after", &[Run::Rays, Run::Clean, swap, swap], [1, 1]),
        ("half a picture after", &[Run::Rays, Run::Clean, swap, Run::Rays, swap], [1, 1]),
    ] {
        let given = bench.run(&scene, &bench.set(&scene), runs);
        assert_untouched(&scene, &given, what);
        assert_eq!(given.state, [0, 0, counts[0], counts[1]], "{what}");
    }
    // And back to the rays once both are there again.
    let set = bench.set(&scene);
    bench.run(&scene, &set, &[swap]);
    let given = bench.run(&scene, &set, &ALL);
    assert_wanted(&scene, &given, 1.0, "after a picture without");
    assert_eq!(given.state, [0, 0, 1, 1]);
}

#[test]
fn a_saved_texture_is_what_the_texture_was_on_warp() {
    let bench = Bench::new();
    let (device, passes) = (&bench.device, &bench.passes);
    let size = [13, 9];
    let texels = 13 * 9;
    let unordered = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    let integers: Vec<u32> = (0..texels).map(|i| i * 0x0123_4567).collect();
    let depths: Vec<f32> = (0..texels).map(|i| i as f32 / 977.0).collect();
    let colours: Vec<[u16; 4]> = (0..texels as u16).map(|i| [i * 100, 0x3C00 + i, 0xBC00, 0]).collect();
    let r32 = bench.texture(size, DXGI_FORMAT_R32_UINT, REST, &integers);
    let r32_written = bench.texture(size, DXGI_FORMAT_R32_UINT, unordered, &integers);
    let depth = bench.texture(size, DXGI_FORMAT_R32_FLOAT, REST, &depths);
    let colour = bench.texture(size, DXGI_FORMAT_R16G16B16A16_FLOAT, unordered, &colours);
    let bytes = u64::from(texels) * 8;
    let intos: Vec<_> = (0..5).map(|_| buffer(device, bytes, false).expect("a buffer")).collect();
    let read = bench.submit(|l| {
        let mut read = Vec::new();
        for (into, (texture, format, unordered, words, kind)) in intos.iter().zip([
            (&r32, DXGI_FORMAT_R32_UINT, false, HALVES, INTEGERS),
            (&r32_written, DXGI_FORMAT_R32_UINT, true, HALVES, INTEGERS),
            (&depth, DXGI_FORMAT_R32_FLOAT, false, FLOATS, FLOATS),
            (&colour, DXGI_FORMAT_R16G16B16A16_FLOAT, true, HALVES, HALVES),
        ]) {
            let table = passes.table();
            // SAFETY: live resources and slots of the heap.
            unsafe {
                if unordered {
                    device.CreateUnorderedAccessView(texture, None::<&ID3D12Resource>, None, passes.slot(table, UNORDERED));
                } else {
                    device.CreateShaderResourceView(texture, None, passes.slot(table, 0));
                }
            }
            assert_eq!(Seen { table, texture, format, unordered, words }.run(passes, l, into, size), kind);
            read.push((read_back(device, l, into, bytes).expect("a readback"), bytes));
        }
        // A buffer's first words, from another of ours just written.
        // SAFETY: plain queries; an open list.
        unsafe {
            let to = intos[4].GetGPUVirtualAddress();
            let readable = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
            l.ResourceBarrier(&[transition(&intos[0], unordered, readable)]);
            let bound = Bound { buffers: [to; 3], bytes: intos[0].GetGPUVirtualAddress() + 16 };
            passes.run(l, Program::DumpBuffer, &[0; 12], passes.table(), bound, [2, 1]);
        }
        read.push((read_back(device, l, &intos[4], 16).expect("a readback"), 16));
        read
    });
    for i in 0..texels as usize {
        assert_eq!([word(&read[0], i * 2), word(&read[0], i * 2 + 1)], [integers[i], 0]);
        assert_eq!(word(&read[1], i * 2), integers[i]);
        assert_eq!(word(&read[2], i * 2), depths[i].to_bits());
        let colour = [0, 1, 2, 3].map(|c| u16::from_le_bytes([read[3][i * 8 + c * 2], read[3][i * 8 + c * 2 + 1]]));
        assert_eq!(colour, colours[i]);
    }
    assert_eq!([word(&read[4], 0), word(&read[4], 2)], [integers[2], integers[3]]);
}

/// What a save writes of a swap is what that swap read: each block's ray, its
/// pixel, the pixels it stands for, and the finished reflection, also behind
/// the swap, which uses the captures up.
#[test]
fn the_saved_captures_are_what_the_swap_read_on_warp() {
    let bench = Bench::new();
    let (traced, full) = ([20, 11], [39, 21]);
    let scene = rough(traced, full);
    let set = bench.set(&scene);
    let given = bench.run(&scene, &set, &ALL);
    assert_eq!(given.state, [0, 0, 1, 0]);
    let save = Save { frame: 7, folder: PathBuf::from("frame-7") };
    let captures = save.captures(&set);
    for ((_, _, what), (name, size, kind)) in
        captures.iter().zip([("used-rays.bin", traced, INTEGERS), ("used-clean.bin", full, WORDS)])
    {
        let Landing::File(path, header) = what else { panic!("no file") };
        assert_eq!(path, &save.folder.join(name));
        assert_eq!([2, 3, 4].map(|i| word(header, i)), [size[0], size[1], kind]);
    }
    let read = bench.submit(|l| {
        captures.iter().map(|(from, bytes, _)| (read_back(&bench.device, l, from, *bytes).expect("a readback"), *bytes)).collect()
    });
    let mut live = 0;
    for (i, (&record, light)) in scene.record.iter().zip(&scene.light).enumerate() {
        let (low, high) = (word(&read[0], i * 2), word(&read[0], i * 2 + 1));
        let block = [i as u32 % traced[0] * 2, i as u32 / traced[0] * 2];
        let covered = (0..4u32).filter(|k| {
            let (x, y) = (block[0] + k % 2, block[1] + k / 2);
            x < full[0] && y < full[1] && matches!(scene.mask[scene.at(x, y)][1], 1 | 3 | 8)
        });
        assert_eq!(high >> 16 & 3, record >> 24 & 3, "block {i}");
        assert_eq!(high >> 18 & 15, covered.map(|k| 1 << k).sum::<u32>(), "block {i}");
        let is_live = record < u32::MAX && record & CANCELLED == 0 && light.iter().take(3).all(|v| v.is_finite());
        assert_eq!(high >> 22, u32::from(is_live), "block {i}");
        if is_live {
            live += 1;
            assert_eq!([low as u16, (low >> 16) as u16, high as u16].map(half), [light[0], light[1], light[2]], "block {i}");
        }
    }
    assert!(live > 0);
    for (i, clean) in scene.clean.iter().enumerate() {
        assert_eq!(word(&read[1], i), *clean, "pixel {i}");
    }
}

/// The passes on WARP under the D3D12 debug layer, which must find nothing
/// wrong; a dispatch with no pipeline set is what it is shown to see.
#[test]
#[ignore = "the D3D12 debug layer (Graphics Tools), for the whole process; run by name"]
fn the_passes_are_legal_by_the_debug_layer_on_warp() {
    let mut debug: Option<ID3D12Debug> = None;
    // SAFETY: before this process makes a device (run by name).
    unsafe {
        D3D12GetDebugInterface(&mut debug).expect("the D3D12 debug layer (install Graphics Tools)");
        debug.expect("the debug interface").EnableDebugLayer();
    }
    let bench = Bench::new();
    let info: ID3D12InfoQueue = bench.device.cast().expect("the debug layer's messages");
    let errors = || {
        let mut found = Vec::new();
        // SAFETY: each message is read into a buffer of the length asked.
        unsafe {
            for i in 0..info.GetNumStoredMessages() {
                let mut len = 0usize;
                let _ = info.GetMessage(i, None, &mut len);
                let mut bytes = vec![0u64; len.div_ceil(8).max(1)];
                let message = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if info.GetMessage(i, Some(message), &mut len).is_ok()
                    && ((*message).Severity == D3D12_MESSAGE_SEVERITY_ERROR
                        || (*message).Severity == D3D12_MESSAGE_SEVERITY_CORRUPTION)
                {
                    let text = std::slice::from_raw_parts((*message).pDescription, (*message).DescriptionByteLength);
                    found.push(String::from_utf8_lossy(text).into_owned());
                }
            }
            info.ClearStoredMessages();
        }
        found
    };
    let scene = rough([20, 11], [39, 21]);
    let set = bench.set(&scene);
    // Two pictures on one list, then another list with the same buffers.
    bench.run(&scene, &set, &[Run::Rays, Run::Clean, Run::Swap(1.0), Run::Rays, Run::Clean, Run::Swap(1.0)]);
    let given = bench.run(&scene, &set, &ALL);
    assert_wanted(&scene, &given, 1.0, "under the debug layer");
    assert!(bench.count(&scene)[0] > 0);
    // A save's copies of the captures, on a list that has just used them.
    let save = Save { frame: 7, folder: PathBuf::new() };
    let clean = bench.texture(scene.sizes.full, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, &scene.clean);
    let table = bench.passes.table();
    let at = bench.passes.slot(table, UNORDERED);
    // SAFETY: a live resource and a slot of the heap.
    unsafe { bench.device.CreateUnorderedAccessView(&clean, None::<&ID3D12Resource>, None, at) };
    bench.submit(|l| {
        set.take_clean(&bench.passes, l, table);
        let copy = |(from, bytes, _): &(&ID3D12Resource, u64, Landing)| (read_back(&bench.device, l, from, *bytes).expect("a readback"), *bytes);
        save.captures(&set).iter().map(copy).collect()
    });
    assert_eq!(errors(), Vec::<String>::new());
    // SAFETY: a live device; the list is only recorded and closed.
    unsafe {
        let kind = D3D12_COMMAND_LIST_TYPE_COMPUTE;
        let allocator: ID3D12CommandAllocator = bench.device.CreateCommandAllocator(kind).expect("an allocator");
        let list: ID3D12GraphicsCommandList = bench.device.CreateCommandList(0, kind, &allocator, None).expect("a list");
        list.SetComputeRootSignature(&bench.passes.root);
        list.Dispatch(1, 1, 1);
        let _ = list.Close();
    }
    assert!(!errors().is_empty(), "the debug layer did not see a dispatch without a pipeline");
}

/// What the passes cost on this machine's card at the title's size with
/// DLSS at 0.58 of 3440x1440, every pixel taking the swap's longest way.
/// Nothing asserted: it is read with `--nocapture`. The textures are
/// zeros, which a card may read for less than a picture.
#[test]
#[ignore = "times this machine's card; run by name, with nothing else on the card"]
fn what_the_passes_cost_on_this_card() {
    // SAFETY: a plain DXGI call.
    let bench = Bench::on(|factory| unsafe { factory.EnumAdapters(0) });
    let (device, passes) = (&bench.device, &bench.passes);
    let sizes = Sizes { traced: [998, 418], full: [1995, 835], scale: 2 };
    let set = Set::new(device, sizes).expect("the buffers");
    let texture = |size: [u32; 2], format, unordered: bool| {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let state = if unordered { D3D12_RESOURCE_STATE_UNORDERED_ACCESS } else { REST };
        committed(device, &heap, &desc, state).expect("a texture")
    };
    let half = DXGI_FORMAT_R16G16B16A16_FLOAT;
    let light = texture(sizes.traced, DXGI_FORMAT_R11G11B10_FLOAT, false);
    let record = texture(sizes.traced, DXGI_FORMAT_R32_UINT, false);
    let mask = texture(sizes.full, DXGI_FORMAT_R8G8_UINT, false);
    let clean = texture(sizes.full, DXGI_FORMAT_R32_UINT, true);
    let [colour, normals, specular] = [(); 3].map(|()| texture(sizes.full, half, false));
    let depth = texture(sizes.full, DXGI_FORMAT_R32_FLOAT, false);
    let b17 = bench.bytes(&b17(sizes.traced, sizes.full));
    // SAFETY: a plain query of a live buffer.
    let constants = unsafe { b17.GetGPUVirtualAddress() };
    // Live rays for whole blocks, and both captures fresh.
    let rays: Vec<[u32; 2]> = (0..998 * 418u32).map(|i| [0x3800_3800, 0x3800 | (i % 4) << 16 | 15 << 18 | 1 << 22]).collect();
    let bytes = rays.len() as u64 * 8;
    let upload = {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes + 16,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let made = committed(device, &heap, &desc, D3D12_RESOURCE_STATE_GENERIC_READ).expect("an upload buffer");
        let mut at = std::ptr::null_mut();
        // SAFETY: an upload buffer of this many bytes.
        unsafe {
            made.Map(0, None, Some(&mut at)).expect("mapped");
            std::ptr::copy_nonoverlapping(rays.as_ptr().cast::<u8>(), at.cast(), bytes as usize);
            std::ptr::copy_nonoverlapping([1u32, 1, 0, 0].as_ptr().cast::<u8>(), at.cast::<u8>().add(bytes as usize), 16);
            made.Unmap(0, None);
        }
        made
    };
    const ROUNDS: u32 = 40;
    let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: ROUNDS * 6, NodeMask: 0 };
    let mut queries: Option<ID3D12QueryHeap> = None;
    // SAFETY: a plain creation.
    unsafe { device.CreateQueryHeap(&desc, &mut queries) }.expect("a query heap");
    let queries = queries.expect("a query heap");
    let mut words = set.words(1.0, 1.0);
    words[7] = 0.0f32.to_bits();
    let mut stretches = [Vec::new(), Vec::new(), Vec::new()];
    // (The first lists wake the card.)
    for warm in 0..60 {
        let read = bench.submit(|l| {
            let results = buffer(device, u64::from(ROUNDS) * 48, true).expect("a readback");
            // SAFETY: an open list, live resources and slots of the heap.
            unsafe {
                let [rays, _, state] = &set.buffers;
                for round in 0..ROUNDS {
                    let time = |at: u32| l.EndQuery(&queries, D3D12_QUERY_TYPE_TIMESTAMP, round * 6 + at);
                    let table = passes.table();
                    for (i, r) in [&light, &record, &mask].into_iter().enumerate() {
                        device.CreateShaderResourceView(r, None, passes.slot(table, i as u32));
                    }
                    let at = passes.slot(table, UNORDERED);
                    device.CreateUnorderedAccessView(&clean, None::<&ID3D12Resource>, None, at);
                    l.ResourceBarrier(&[unordered_barrier()]);
                    time(0);
                    set.take_rays(passes, l, table, constants);
                    time(1);
                    time(2);
                    set.take_clean(passes, l, table);
                    time(3);
                    let (writing, filling) = (D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST);
                    l.ResourceBarrier(&[transition(rays, writing, filling), transition(state, writing, filling)]);
                    l.CopyBufferRegion(rays, 0, &upload, 0, bytes);
                    l.CopyBufferRegion(state, 0, &upload, bytes, 16);
                    l.ResourceBarrier(&[transition(rays, filling, writing), transition(state, filling, writing)]);
                    let table = passes.table();
                    let reads = [(&colour, half), (&normals, half), (&specular, half), (&depth, DXGI_FORMAT_R32_FLOAT)];
                    set.views(device, passes, table, reads);
                    l.ResourceBarrier(&[transition(&set.picture, REST, writing)]);
                    time(4);
                    passes.run(l, Program::Swap, &words, table, set.bound(), [250, 105]);
                    passes.run(l, Program::Clear, &words, table, set.bound(), [1, 1]);
                    time(5);
                    l.ResourceBarrier(&[transition(&set.picture, writing, REST)]);
                }
                l.ResolveQueryData(&queries, D3D12_QUERY_TYPE_TIMESTAMP, 0, ROUNDS * 6, &results, 0);
            }
            vec![(results, u64::from(ROUNDS) * 48)]
        });
        if warm < 20 {
            continue;
        }
        let ticks: Vec<u64> =
            read[0].chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().expect("eight bytes"))).collect();
        for round in ticks.chunks_exact(6) {
            for (i, stretch) in stretches.iter_mut().enumerate() {
                stretch.push(round[i * 2 + 1].saturating_sub(round[i * 2]));
            }
        }
    }
    // SAFETY: a plain query.
    let hz = unsafe {
        let kind = D3D12_COMMAND_LIST_TYPE_COMPUTE;
        let queue: ID3D12CommandQueue =
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).expect("a queue");
        queue.GetTimestampFrequency().expect("its clock")
    };
    for (name, stretch) in ["rays taken", "reflection taken", "put in"].iter().zip(&mut stretches) {
        stretch.sort_unstable();
        let ms = |i: usize| stretch[i] as f64 * 1e3 / hz as f64;
        let n = stretch.len();
        eprintln!("{name}: median {:.4} ms, 5% to 95% {:.4} to {:.4}, of {n}", ms(n / 2), ms(n / 20), ms(n * 19 / 20));
    }
}
