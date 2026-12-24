//! The picture and the interface over it in one draw against the copy and the
//! blend, on WARP.

use super::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::Interface;

const W: u32 = 128;
const H: u32 = 72;

struct Card {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    pass: Pass,
}

fn texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made = None;
    // SAFETY: plain object creation.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.expect("a texture");
    made.expect("a texture")
}

fn buffer(device: &ID3D12Device, bytes: u64, kind: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let mut made = None;
    // SAFETY: plain object creation.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.expect("a buffer");
    made.expect("a buffer")
}

/// The place of a texture's rows of `bytes` a texel in a buffer.
fn placed(of: &ID3D12Resource, format: DXGI_FORMAT, size: [u32; 2], bytes: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed interface that outlives the use of the copy.
        pResource: unsafe { std::mem::transmute_copy(of) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: size[0], Height: size[1], Depth: 1, RowPitch: size[0] * bytes },
            },
        },
    }
}

fn whole_of(of: &ID3D12Resource) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as in [`placed`].
        pResource: unsafe { std::mem::transmute_copy(of) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    }
}

impl Card {
    fn new() -> Card {
        // SAFETY: plain creation calls.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a DXGI factory");
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().expect("the WARP adapter");
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0, &mut device).expect("a WARP device");
            let device = device.expect("a WARP device");
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).expect("a queue");
            let pass = Pass::new(&device).expect("the pass");
            Card { device, queue, pass }
        }
    }

    fn run(&self, record: impl FnOnce(&ID3D12GraphicsCommandList)) {
        // SAFETY: plain use of objects of the test's own; the list has run
        // when this returns.
        unsafe {
            let allocator: ID3D12CommandAllocator =
                self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
            let list: ID3D12GraphicsCommandList =
                self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("a list");
            record(&list);
            list.Close().expect("a closed list");
            self.queue.ExecuteCommandLists(&[Some(list.cast().expect("a command list"))]);
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            self.queue.Signal(&fence, 1).expect("a signal");
            while fence.GetCompletedValue() < 1 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }

    fn filled(&self, size: [u32; 2], format: DXGI_FORMAT, texels: &[u32]) -> ID3D12Resource {
        let made = texture(&self.device, size, format, D3D12_RESOURCE_STATE_COPY_DEST);
        let up = buffer(&self.device, texels.len() as u64 * 4, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        // SAFETY: the buffer holds as many texels; the list has run on return.
        unsafe {
            let mut at = std::ptr::null_mut();
            up.Map(0, None, Some(&mut at)).expect("mapped");
            std::ptr::copy_nonoverlapping(texels.as_ptr(), at.cast::<u32>(), texels.len());
            up.Unmap(0, None);
            self.run(|list| {
                list.CopyTextureRegion(&whole_of(&made), 0, 0, 0, &placed(&up, format, size, texels.len() as u32 * 4 / (size[0] * size[1])), None);
                let read = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_COPY_SOURCE;
                list.ResourceBarrier(&[crate::host::transition(&made, D3D12_RESOURCE_STATE_COPY_DEST, read)]);
            });
        }
        made
    }

    /// The window's texels after the picture and the plane over it, in one
    /// draw or by a copy and a blend.
    fn shown(&self, format: DXGI_FORMAT, picture: &ID3D12Resource, (plane, viewed): (&ID3D12Resource, DXGI_FORMAT), one: bool) -> Vec<u32> {
        let size = [W, H];
        let back = texture(&self.device, size, format, D3D12_RESOURCE_STATE_COPY_DEST);
        let down = buffer(&self.device, u64::from(W * H) * 4, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        // SAFETY: objects of the test's own; the list has run before the read.
        unsafe {
            let heap: ID3D12DescriptorHeap = self
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() })
                .expect("a heap");
            let target = heap.GetCPUDescriptorHandleForHeapStart();
            self.device.CreateRenderTargetView(&back, None, target);
            self.run(|list| {
                if !one {
                    list.CopyResource(&back, picture);
                }
                list.ResourceBarrier(&[crate::host::transition(&back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
                if one {
                    let (root, pipeline) = self.pass.whole(&self.device, format).expect("the pipeline for both");
                    draw(&self.pass, &self.device, list, target, size, root, &pipeline, &[(plane, viewed), (picture, format)], true);
                } else {
                    let pipeline = self.pass.pipeline(&self.device, format, true).expect("the blending pipeline");
                    draw(&self.pass, &self.device, list, target, size, &self.pass.root, &pipeline, &[(plane, viewed)], true);
                }
                list.ResourceBarrier(&[crate::host::transition(&back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                list.CopyTextureRegion(&placed(&down, format, size, 4), 0, 0, 0, &whole_of(&back), None);
            });
            let mut at = std::ptr::null_mut();
            down.Map(0, None, Some(&mut at)).expect("mapped");
            let texels = std::slice::from_raw_parts(at.cast::<u32>(), (W * H) as usize).to_vec();
            down.Unmap(0, None);
            texels
        }
    }
}

fn noise(seed: u64) -> impl FnMut() -> u32 {
    let mut s = seed;
    move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 16) as u32
    }
}

/// The channels of a texel of `format`.
fn channels(format: DXGI_FORMAT, t: u32) -> [i32; 4] {
    if format == DXGI_FORMAT_R10G10B10A2_UNORM {
        [t & 1023, t >> 10 & 1023, t >> 20 & 1023, t >> 30].map(|c| c as i32)
    } else {
        t.to_le_bytes().map(i32::from)
    }
}

/// In both formats the window has, with an interface of no, all and every
/// alpha between (its colours weighted by it, as the title's are) and an
/// interface of another size: no channel differs by more than one step, and
/// where the interface shows nothing the picture is untouched.
#[test]
#[ignore = "WARP; run by name"]
fn one_draw_shows_what_the_copy_and_the_blend_show() {
    let card = Card::new();
    let mut next = noise(0x9e37_79b9_7f4a_7c15);
    for format in [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM] {
        let picture: Vec<u32> = (0..W * H).map(|_| next()).collect();
        let under = card.filled([W, H], format, &picture);
        for size in [[W, H], [96, 40]] {
            let interface: Vec<u32> = (0..size[0] * size[1])
                .map(|i| {
                    let alpha = match i % 4 {
                        0 | 1 if size == [W, H] => 0,
                        2 => 255,
                        _ => next() & 255,
                    };
                    let c = |v: u32| (v & 255) * alpha / 255;
                    c(next()) | c(next()) << 8 | c(next()) << 16 | alpha << 24
                })
                .collect();
            let over = card.filled(size, DXGI_FORMAT_R8G8B8A8_UNORM, &interface);
            let (two, one) = {
                let over = (&over, DXGI_FORMAT_R8G8B8A8_UNORM);
                (card.shown(format, &under, over, false), card.shown(format, &under, over, true))
            };
            let mut off = 0;
            let mut channel_count = 0;
            for i in 0..two.len() {
                let (a, b) = (channels(format, two[i]), channels(format, one[i]));
                for (x, y) in a.iter().zip(b) {
                    assert!((x - y).abs() <= 1, "texel {i} of {format:?}: {a:?} by two, {b:?} by one");
                    off += u32::from(*x != y);
                    channel_count += 1;
                }
                if size == [W, H] && interface[i] == 0 {
                    assert_eq!(one[i], picture[i], "the picture under nothing, texel {i}");
                    assert_eq!(two[i], picture[i]);
                }
            }
            assert!(one.iter().zip(&picture).any(|(a, b)| a != b), "the interface was drawn");
            println!("{format:?}, interface {size:?}: {off} of {channel_count} channels differ, by one step");
        }
    }
}

/// An interface of half floats with colours and alphas below 0 and above 1:
/// the blend takes them as 0 and 1, and so does the one draw.
#[test]
#[ignore = "WARP; run by name"]
fn an_interface_past_its_range_is_laid_over_as_the_blend_does() {
    let card = Card::new();
    let mut next = noise(0x1234_5678_9abc_def1);
    // -1, -0.25, 0, 0.5, 1, 1.5, 4 as half floats.
    let half = [0xbc00u32, 0xb400, 0, 0x3800, 0x3c00, 0x3e00, 0x4400];
    let plane: Vec<u32> = (0..W * H * 2).map(|_| half[next() as usize % 7] | half[next() as usize % 7] << 16).collect();
    let over = card.filled([W, H], DXGI_FORMAT_R16G16B16A16_FLOAT, &plane);
    for format in [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM] {
        let picture: Vec<u32> = (0..W * H).map(|_| next()).collect();
        let under = card.filled([W, H], format, &picture);
        let over = (&over, DXGI_FORMAT_R16G16B16A16_FLOAT);
        let (two, one) = (card.shown(format, &under, over, false), card.shown(format, &under, over, true));
        for i in 0..two.len() {
            let (a, b) = (channels(format, two[i]), channels(format, one[i]));
            assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1), "texel {i} of {format:?}: {a:?} by two, {b:?} by one");
        }
    }
}

#[test]
#[ignore = "WARP; run by name"]
fn two_views_next_to_each_other_never_wrap() {
    let card = Card::new();
    for _ in 0..200 {
        card.pass.slots(1);
        assert!(card.pass.slots(2) + 2 <= VIEWS);
    }
}
