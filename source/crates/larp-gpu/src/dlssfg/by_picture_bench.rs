//! NGX's frame generation on a compute queue, all pictures of a set in one
//! list against a list for each (`LARP_FG_FIRST`): the same pictures, and how
//! much sooner the first is there.

use super::*;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R10G10B10A2_UNORM};

const RENDER: [u32; 2] = [1995, 835];
const SHOWN: [u32; 2] = [3440, 1440];
const COUNT: u32 = 3;
const FRAMES: u32 = 40;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

fn picture(size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
    texture(
        &D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        },
        state,
    )
    .expect("a texture")
}

/// When `fence` reaches `value`, watched without a pause.
fn when_reached(fence: &ID3D12Fence, value: u64) -> Instant {
    let until = Instant::now() + Duration::from_secs(20);
    // SAFETY: our fence.
    while unsafe { fence.GetCompletedValue() } < value {
        assert!(Instant::now() < until, "the card did not finish");
        std::hint::spin_loop();
    }
    Instant::now()
}

struct Ran {
    /// The bytes of the generated pictures of each eighth frame.
    pictures: Vec<Vec<u8>>,
    first_ms: f64,
    all_ms: f64,
}

/// Boxes that move over a still ground, with their motion vectors, for
/// [`FRAMES`] frames.
fn run(single: bool) -> Ran {
    let format = DXGI_FORMAT_R10G10B10A2_UNORM;
    let host = crate::host::host().expect("the host device");
    // SAFETY: plain D3D12 calls on objects this test makes and keeps until the
    // card has finished with them.
    unsafe {
        let device = &host.device;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let made_fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let direct: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        let own: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() })
            .unwrap();
        let list_of = |kind| {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None).unwrap();
            (allocator, list)
        };
        let (allocator, list) = list_of(D3D12_COMMAND_LIST_TYPE_DIRECT);
        let evals: Vec<_> = (0..COUNT).map(|_| list_of(D3D12_COMMAND_LIST_TYPE_COMPUTE)).collect();
        for (_, eval) in &evals {
            eval.Close().unwrap();
        }
        let made = (SHOWN[0], SHOWN[1], format.0);
        let feature = make_ngx(&list, made, RENDER, true).expect("NGX makes the feature");
        let pictures = Pictures {
            kept: picture(SHOWN, format, READ),
            generated: (0..COUNT).map(|_| picture(SHOWN, format, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)).collect(),
            over: Vec::new(),
            made_for: made,
            over_for: Vec::new(),
        };
        let copies = Arc::new(InputCopies {
            depth: picture(RENDER, DXGI_FORMAT_R32_FLOAT, READ),
            vectors: picture(RENDER, DXGI_FORMAT_R16G16_FLOAT, READ),
            made_for: [
                (RENDER[0].into(), RENDER[1], DXGI_FORMAT_R32_FLOAT.0),
                (RENDER[0].into(), RENDER[1], DXGI_FORMAT_R16G16_FLOAT.0),
            ],
        });
        let inputs = Inputs {
            copies: copies.clone(),
            render: RENDER,
            vectors_size: RENDER,
            vectors_scale: [1.0, 1.0],
            jitter: [0.0, 0.0],
            reset: false,
            planes: [0.1, 1000.0],
            fov: 60f32.to_radians(),
            depth_inverted: true,
            vectors_jittered: false,
            vectors_at_output: false,
            camera: None,
        };
        let same = [[1.0f32, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let camera = Camera { matrix: same, near: 0.1, far: 1000.0, fov_degrees: 60.0, aspect: 3440.0 / 1440.0 };
        let view = View::of(&camera, &inputs).expect("a camera");
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 3, ..Default::default() })
            .unwrap();
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step };
        let filled = [&pictures.kept, &copies.depth, &copies.vectors];
        for (i, texture) in filled.into_iter().enumerate() {
            device.CreateRenderTargetView(texture, None, at(i));
        }
        let row = (SHOWN[0] * 4).next_multiple_of(256);
        let bytes = u64::from(row * SHOWN[1] * COUNT);
        let mut back: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bytes,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut back,
            )
            .unwrap();
        let back = back.unwrap();
        let mut out = Ran { pictures: Vec::new(), first_ms: 0.0, all_ms: 0.0 };
        let mut value = 0;
        for frame in 0..FRAMES {
            if frame != 0 {
                allocator.Reset().unwrap();
                list.Reset(&allocator, None).unwrap();
            }
            for texture in filled {
                list.ResourceBarrier(&[transition(texture, READ, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            }
            list.ClearRenderTargetView(at(0), &[0.2, 0.3, 0.4, 1.0], None);
            list.ClearRenderTargetView(at(1), &[0.01; 4], None);
            list.ClearRenderTargetView(at(2), &[0.0; 4], None);
            for k in 0..24i32 {
                let moves = [6 + k % 7, (k % 5) - 2];
                let (x, y) = (20 + (k % 8) * 230 + moves[0] * frame as i32, 60 + (k / 8) * 250 + moves[1] * frame as i32);
                let small = RECT { left: x, top: y, right: x + 90, bottom: y + 120 };
                let up = |v: i32, axis: usize| (v as f32 * SHOWN[axis] as f32 / RENDER[axis] as f32) as i32;
                let large = RECT { left: up(small.left, 0), top: up(small.top, 1), right: up(small.right, 0), bottom: up(small.bottom, 1) };
                let c = k as f32 / 24.0;
                list.ClearRenderTargetView(at(0), &[c, 1.0 - c, (c * 7.0).fract(), 1.0], Some(&[large]));
                list.ClearRenderTargetView(at(1), &[0.05 + c * 0.2; 4], Some(&[small]));
                list.ClearRenderTargetView(at(2), &[-moves[0] as f32, -moves[1] as f32, 0.0, 0.0], Some(&[small]));
            }
            for texture in filled {
                list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_RENDER_TARGET, READ)]);
            }
            list.Close().unwrap();
            direct.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            value += 1;
            direct.Signal(&fence, value).unwrap();
            when_reached(&fence, value);
            // The evaluation, held until all of it is sent.
            let lists = if single { COUNT } else { 1 };
            own.Wait(&fence, value + 1).unwrap();
            for k in 0..lists {
                let (allocator, eval) = &evals[k as usize];
                allocator.Reset().unwrap();
                eval.Reset(allocator, None).unwrap();
                let part = if single { k + 1..=k + 1 } else { 1..=COUNT };
                for index in part {
                    let e = Evaluation {
                        feature: &feature, pictures: &pictures, inputs: &inputs, view: &view, clip_to_earlier: same,
                        earlier_to_clip: same, reset: frame == 0, count: COUNT, hudless: None,
                    };
                    let result = evaluate(eval, &e, index);
                    assert!(succeeded(result), "picture {index}: {}", result_text(result));
                }
                eval.Close().unwrap();
                own.ExecuteCommandLists(&[Some(eval.cast().unwrap())]);
                own.Signal(&made_fence, made_value(u64::from(frame) + 1, k + 1)).unwrap();
            }
            let begin = Instant::now();
            value += 1;
            fence.Signal(value).unwrap();
            let first = when_reached(&made_fence, made_value(u64::from(frame) + 1, 1));
            let all = when_reached(&made_fence, made_value(u64::from(frame) + 1, lists));
            if frame >= 8 {
                out.first_ms += (first - begin).as_secs_f64() * 1e3 / f64::from(FRAMES - 8);
                out.all_ms += (all - begin).as_secs_f64() * 1e3 / f64::from(FRAMES - 8);
            }
            if frame % 8 != 7 {
                continue;
            }
            allocator.Reset().unwrap();
            list.Reset(&allocator, None).unwrap();
            for (i, texture) in pictures.generated.iter().enumerate() {
                let there = D3D12_RESOURCE_STATE_COPY_SOURCE;
                list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, there)]);
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&back),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: i as u64 * u64::from(row * SHOWN[1]),
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: SHOWN[0], Height: SHOWN[1], Depth: 1, RowPitch: row },
                        },
                    },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(texture),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                list.ResourceBarrier(&[transition(texture, there, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            }
            list.Close().unwrap();
            direct.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            value += 1;
            direct.Signal(&fence, value).unwrap();
            when_reached(&fence, value);
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data)).unwrap();
            out.pictures.push(std::slice::from_raw_parts(data.cast::<u8>(), bytes as usize).to_vec());
            back.Unmap(0, None);
        }
        out
    }
}

#[test]
#[ignore = "an NVIDIA card with DLSS-G: LARP_DLSS_PATH=<folder of nvngx_dlssg.dll>; run by name"]
fn a_list_for_each_picture_makes_the_same_pictures_and_the_first_sooner() {
    crate::host::host().expect("the host device");
    println!("{}", crate::dlss::prepare().expect("DLSS"));
    let (whole, again, single) = (run(false), run(false), run(true));
    let differ = |a: &Ran, b: &Ran| -> usize {
        a.pictures.iter().zip(&b.pictures).map(|(a, b)| a.iter().zip(b).filter(|(a, b)| a != b).count()).sum()
    };
    println!(
        "one list for all: first and all pictures {:.3} ms; again {:.3} ms, {} bytes differ from the first run\n\
         a list for each: the first {:.3} ms, all {:.3} ms, {} bytes differ",
        whole.all_ms, again.all_ms, differ(&whole, &again), single.first_ms, single.all_ms, differ(&whole, &single)
    );
    // (Pictures of a set differ from one another: they were made.)
    let one = whole.pictures[1].len() / COUNT as usize;
    assert_ne!(whole.pictures[1][..one], whole.pictures[1][one..2 * one]);
    assert!(differ(&whole, &single) <= differ(&whole, &again), "a list for each picture made other pictures");
    assert!(single.first_ms < whole.all_ms);
}
