//! The pass on WARP, Windows' own software device, over the made-up street of
//! `super::super::tearbench` and over a camera that turns fast.

use std::sync::Arc;

use super::super::tearbench::{self, Bench, Kind, RENDER, bytes_of, half};
use super::super::{Camera, INPUT_REST, InputCopies, View};
use super::*;

fn warp() -> ID3D12Device {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
    // SAFETY: plain creations.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("a factory");
        let adapter: IDXGIAdapter = factory.EnumWarpAdapter().expect("the WARP adapter");
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a WARP device");
        device.expect("a WARP device")
    }
}

fn unpacked(v: [u8; 4]) -> [f32; 2] {
    let of = |bits: u16| {
        let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
        let (power, part) = (i32::from(bits >> 10 & 31), f32::from(bits & 0x3FF));
        sign * match power {
            0 => part * 2f32.powi(-24),
            31 if part == 0.0 => f32::INFINITY,
            31 => f32::NAN,
            _ => (1.0 + part / 1024.0) * 2f32.powi(power - 15),
        }
    };
    [of(u16::from_le_bytes([v[0], v[1]])), of(u16::from_le_bytes([v[2], v[3]]))]
}

/// Runs the pass in `mode` over a frame with this depth and these vectors: the
/// vectors after it, and what it counted.
fn passed(
    bench: &mut Bench,
    mode: Mode,
    [now, earlier]: [&Camera; 2],
    depth: &[f32],
    vectors: &[[u8; 4]],
    scale: f32,
) -> (Vec<[u8; 4]>, Counts) {
    let depth_texture = bench.texture(RENDER, DXGI_FORMAT_R32_FLOAT, INPUT_REST);
    let vectors_texture = bench.texture(RENDER, DXGI_FORMAT_R16G16_FLOAT, INPUT_REST);
    let key = |format: DXGI_FORMAT| (u64::from(RENDER[0]), RENDER[1], format.0);
    let copies = Arc::new(InputCopies {
        depth: depth_texture.clone(),
        vectors: vectors_texture.clone(),
        made_for: [key(DXGI_FORMAT_R32_FLOAT), key(DXGI_FORMAT_R16G16_FLOAT)],
    });
    let mut inputs = tearbench::inputs(&copies);
    inputs.vectors_scale = [scale; 2];
    let view = |camera| View::of(camera, &inputs).expect("a camera");
    let mut pass = Pass::make(&bench.device, mode).expect("the pass");
    let depth: Vec<[u8; 4]> = depth.iter().map(|d| d.to_le_bytes()).collect();
    let _keep = [bench.fill(&depth_texture, RENDER, &depth, INPUT_REST), bench.fill(&vectors_texture, RENDER, vectors, INPUT_REST)];
    let frame = Frame::of(&inputs, &view(now), &view(earlier));
    pass.record(&bench.list, &frame, INPUT_REST, 7, &depth_texture).expect("recorded");
    if mode == Mode::Save {
        // SAFETY: an open list; the texture in its state of rest.
        unsafe {
            bench.list.ResourceBarrier(&[transition(&depth_texture, INPUT_REST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            pass.picture(&bench.list, &depth_texture, 7);
            bench.list.ResourceBarrier(&[transition(&depth_texture, D3D12_RESOURCE_STATE_COPY_SOURCE, INPUT_REST)]);
        }
    }
    let after = bench.read(&vectors_texture, RENDER, INPUT_REST);
    assert_eq!(pass.land(6), [], "not finished yet");
    let counts = pass.land(7);
    assert_eq!(counts.len(), 1);
    assert_eq!(pass.land(7), [], "taken once");
    (after, counts[0])
}

/// The pixels whose title vector is not the one a sound title would give (the
/// surface was behind the camera), and those whose vector is past what a half
/// holds (it was about beside the camera, on either side of it).
fn from_behind(t: f64) -> (Vec<bool>, Vec<bool>) {
    let (title, sound) = (tearbench::vectors(t, Kind::Title), tearbench::vectors(t, Kind::Zero));
    let endless: Vec<bool> = bytes_of(&title).into_iter().map(|v| unpacked(v).iter().any(|v| v.is_infinite())).collect();
    let behind = title.iter().zip(sound).zip(&endless).map(|((a, b), endless)| *a != b && !endless).collect();
    (behind, endless)
}

fn count(which: &[bool]) -> u32 {
    which.iter().filter(|b| **b).count() as u32
}

/// A car that comes from behind the camera: each vector that leads to the
/// wrong side is repaired, to its own side and past the edge, and no other is
/// touched.
#[test]
fn vectors_from_behind_the_camera_are_repaired_and_no_others_on_warp() {
    let mut bench = Bench::new(&warp());
    for t in [4.0, 5.0, 6.0] {
        let title = bytes_of(&tearbench::vectors(t, Kind::Title));
        let (behind, endless) = from_behind(t);
        let many = count(&behind);
        assert!(many > 5000, "{many} at {t}");
        let cameras = [&tearbench::camera(t), &tearbench::camera(t - 1.0)];
        let (after, counts) = passed(&mut bench, Mode::Fix, cameras, &tearbench::depths(t), &title, 1.0);
        assert_eq!((counts.wrong, counts.wrong_left, counts.no_number), (many, many, count(&endless)), "{counts:?} at {t}");
        for (i, ((before, after), behind)) in title.iter().zip(&after).zip(&behind).enumerate() {
            if endless[i] {
                let is = unpacked(*after);
                let x = (i % RENDER[0] as usize) as f32;
                assert!(is.iter().all(|v| v.is_finite()) && x + is[0] < 0.0, "pixel {i} at {t}: {is:?}");
                continue;
            }
            if !behind {
                assert_eq!(before, after, "pixel {i} at {t}");
                continue;
            }
            let (was, is) = (unpacked(*before), unpacked(*after));
            let x = (i % RENDER[0] as usize) as f32;
            assert!(x + was[0] > RENDER[0] as f32 / 2.0, "pixel {i} at {t}: the title's leads to the far side");
            assert!(x + is[0] < 0.0, "pixel {i} at {t}: {is:?} leads out on the car's own side");
            let (long, dot) = (is[0].hypot(is[1]), was[0] * is[0] + was[1] * is[1]);
            assert!((long - RENDER[0] as f32 * AWAY).abs() < 2.0 && dot < 0.0, "pixel {i} at {t}: {was:?} {is:?}");
        }
    }
}

/// Only counted: the same counts, and nothing changed.
#[test]
fn counting_and_saving_change_no_vector_on_warp() {
    let mut bench = Bench::new(&warp());
    let title = bytes_of(&tearbench::vectors(5.0, Kind::Title));
    let many = count(&from_behind(5.0).0);
    for mode in [Mode::Count, Mode::Save] {
        let cameras = [&tearbench::camera(5.0), &tearbench::camera(4.0)];
        let (after, counts) = passed(&mut bench, mode, cameras, &tearbench::depths(5.0), &title, 1.0);
        assert_eq!(counts.wrong, many);
        assert!(counts.long > 0, "{counts:?}");
        assert!(after == title, "a vector changed");
    }
}

/// Vectors in another unit than pixels are measured and written in theirs.
#[test]
fn the_titles_scale_is_kept_on_warp() {
    let mut bench = Bench::new(&warp());
    // (Halved, as doubled ones near the camera would not fit a half.)
    let halved: Vec<[f32; 2]> = tearbench::vectors(6.0, Kind::Title).iter().map(|v| v.map(|v| v / 2.0)).collect();
    let behind = from_behind(6.0).0;
    let cameras = [&tearbench::camera(6.0), &tearbench::camera(5.0)];
    let (after, counts) = passed(&mut bench, Mode::Fix, cameras, &tearbench::depths(6.0), &bytes_of(&halved), 2.0);
    assert!(counts.wrong.abs_diff(count(&behind)) <= count(&from_behind(6.0).1), "{counts:?}");
    let first = behind.iter().position(|b| *b).unwrap();
    let is = unpacked(after[first]);
    assert!((is[0].hypot(is[1]) - RENDER[0] as f32 * AWAY / 2.0).abs() < 1.0, "{is:?}");
}

/// A world that stands still under a camera that turns by 50 degrees in one
/// frame: the vectors are thousands of pixels long and right wherever the
/// surface was ahead of the camera, and only those of surfaces that were
/// behind it are taken for wrong.
#[test]
fn a_fast_turn_is_not_taken_for_it_on_warp() {
    let mut bench = Bench::new(&warp());
    let turned = |degrees: f32| {
        let (s, c) = degrees.to_radians().sin_cos();
        let mut camera = tearbench::camera(0.0);
        (camera.matrix[0], camera.matrix[2]) = ([c, 0.0, -s, 0.0], [s, 0.0, c, 0.0]);
        camera
    };
    let (now, earlier) = (turned(50.0), turned(0.0));
    let texture = bench.texture([8, 8], DXGI_FORMAT_R32_FLOAT, INPUT_REST);
    let copies = Arc::new(InputCopies { depth: texture.clone(), vectors: texture, made_for: [(8, 8, 0); 2] });
    let inputs = tearbench::inputs(&copies);
    let view = |camera| View::of(camera, &inputs).expect("a camera");
    let to_earlier = view(&now).clip_to_clip_of(&view(&earlier));
    let (w, h) = (RENDER[0] as usize, RENDER[1] as usize);
    // Surfaces from 1 to 9 metres away.
    let depth: Vec<f32> = (0..w * h).map(|i| 0.1 / (1.0 + (i / w % 9) as f32)).collect();
    let mut behind = 0;
    let vectors: Vec<[f32; 2]> = (0..w * h)
        .map(|i| {
            let at = [((i % w) as f64 + 0.5) / w as f64, ((i / w) as f64 + 0.5) / h as f64];
            let clip = [at[0] * 2.0 - 1.0, 1.0 - at[1] * 2.0, f64::from(depth[i]), 1.0];
            let [x, y, _, d] = [0, 1, 2, 3].map(|j| (0..4).map(|k| clip[k] * to_earlier[k][j]).sum::<f64>());
            behind += u32::from(d < 0.0);
            [((x / d + 1.0) / 2.0 - at[0]) * w as f64, ((1.0 - y / d) / 2.0 - at[1]) * h as f64].map(|v| v as f32)
        })
        .collect();
    assert!(behind > 1000, "some of it was behind the camera: {behind}");
    let (_, counts) = passed(&mut bench, Mode::Count, [&now, &earlier], &depth, &bytes_of(&vectors), 1.0);
    assert!(counts.long > 1000, "{counts:?}");
    // (Endless ones where the earlier w is next to nothing.)
    assert!((counts.wrong + counts.no_number).abs_diff(behind) <= counts.no_number, "{counts:?}, {behind} were behind");
}

/// A thing that crosses the view near the camera at 25 m/s (at 25 frames a
/// second) keeps its vectors.
#[test]
fn a_thing_that_crosses_ahead_keeps_its_vectors_on_warp() {
    let mut bench = Bench::new(&warp());
    let (w, h) = (RENDER[0] as usize, RENDER[1] as usize);
    // Two metres ahead: one metre to the left, in pixels.
    let across = 1.0 / 2.0 / 30f32.to_radians().tan() * h as f32 / 2.0;
    let vectors = vec![[-across, 0.0]; w * h];
    let camera = tearbench::camera(0.0);
    let bytes = bytes_of(&vectors);
    let (after, counts) = passed(&mut bench, Mode::Fix, [&camera, &camera], &vec![0.05; w * h], &bytes, 1.0);
    assert_eq!(counts, Counts::default());
    assert!(after == bytes);
}

/// What goes along with the camera (hands, the inside of one's own car) keeps
/// its vectors where the camera moves by more than its distance in a frame,
/// and so does a picture after a cut whose vectors are 0.
#[test]
fn things_that_go_along_with_the_camera_keep_their_vectors_on_warp() {
    let mut bench = Bench::new(&warp());
    let texels = RENDER[0] as usize * RENDER[1] as usize;
    // (A tremble of 40 pixels.)
    let bytes = bytes_of(&vec![[40.0f32, -12.0]; texels]);
    let now = tearbench::camera(0.0);
    // Half a metre away; the camera came from 1.2 metres to the side, or ahead
    // of where it is; or looked the other way (a cut).
    let (mut beside, mut ahead, mut cut) = (now, now, now);
    beside.matrix[3][0] = 1.2;
    ahead.matrix[3][2] = -1.2;
    (cut.matrix[0], cut.matrix[2]) = ([-1.0, 0.0, 0.0, 0.0], [0.0, 0.0, -1.0, 0.0]);
    for earlier in [beside, ahead, cut] {
        let (after, counts) = passed(&mut bench, Mode::Fix, [&now, &earlier], &vec![0.2; texels], &bytes, 1.0);
        assert_eq!(counts, Counts::default());
        assert!(after == bytes);
    }
}

/// The bars of the title's films: every vector there is -10000, -10000, at the
/// near plane (read from a saved frame of a flight).
#[test]
fn the_titles_mark_for_no_picture_is_left_alone_on_warp() {
    let mut bench = Bench::new(&warp());
    let texels = RENDER[0] as usize * RENDER[1] as usize;
    let camera = tearbench::camera(0.0);
    let bytes = bytes_of(&vec![[-10000.0f32, -10000.0]; texels]);
    let (after, counts) = passed(&mut bench, Mode::Fix, [&camera, &camera], &vec![1.0; texels], &bytes, 1.0);
    assert_eq!(counts, Counts::default());
    assert!(after == bytes);
    // Only that exact pair: next to it a vector is judged as any other.
    let bytes = bytes_of(&vec![[-10000.0f32, -9992.0]; texels]);
    let (_, counts) = passed(&mut bench, Mode::Count, [&camera, &camera], &vec![1.0; texels], &bytes, 1.0);
    assert!(counts.wrong > 0);
}

#[test]
fn values_that_are_no_number_are_counted_and_replaced_on_warp() {
    let mut bench = Bench::new(&warp());
    let (w, h) = (RENDER[0] as usize, RENDER[1] as usize);
    let mut vectors = bytes_of(&vec![[0.0f32; 2]; w * h]);
    let left = h / 2 * w + 100;
    vectors[left] = bytes_of(&[[f32::INFINITY, f32::NEG_INFINITY]])[0];
    vectors[left + 1] = bytes_of(&[[f32::NAN, 0.0]])[0];
    let camera = tearbench::camera(0.0);
    let (after, counts) = passed(&mut bench, Mode::Fix, [&camera, &camera], &vec![0.05; w * h], &vectors, 1.0);
    assert_eq!(counts, Counts { no_number: 2, ..Default::default() });
    let (endless, nan) = (unpacked(after[left]), unpacked(after[left + 1]));
    assert!((endless[0] + w as f32 * AWAY).abs() < 2.0, "outward: {endless:?}");
    assert!(nan.iter().all(|v| v.abs() < 0.01), "as if it stood still: {nan:?}");
}

/// A frame with many wrong vectors goes to files: the text says where each part
/// lies, and the vectors in it are those the title gave.
#[test]
fn a_frame_with_many_wrong_ones_is_saved_on_warp() {
    let mut bench = Bench::new(&warp());
    let folder = std::env::temp_dir().join(format!("larp-fg-vectors-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let depth = bench.texture(RENDER, DXGI_FORMAT_R32_FLOAT, INPUT_REST);
    let vectors = bench.texture(RENDER, DXGI_FORMAT_R16G16_FLOAT, INPUT_REST);
    let copies = Arc::new(InputCopies { depth: depth.clone(), vectors: vectors.clone(), made_for: [(0, 0, 0); 2] });
    let inputs = tearbench::inputs(&copies);
    let view = |t| View::of(&tearbench::camera(t), &inputs).expect("a camera");
    let title = bytes_of(&tearbench::vectors(5.0, Kind::Title));
    let depths: Vec<[u8; 4]> = tearbench::depths(5.0).iter().map(|d| d.to_le_bytes()).collect();
    let _keep = [bench.fill(&depth, RENDER, &depths, INPUT_REST), bench.fill(&vectors, RENDER, &title, INPUT_REST)];
    let mut pass = Pass::make(&bench.device, Mode::Save).unwrap();
    pass.folder = Some(folder.clone());
    pass.record(&bench.list, &Frame::of(&inputs, &view(5.0), &view(4.0)), INPUT_REST, 1, &depth).unwrap();
    bench.run();
    pass.land(1);
    let found = |end: &str| {
        std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap().path()).find(|p| p.extension().is_some_and(|e| e == end))
    };
    // (The text is written last.)
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while found("txt").is_none_or(|p| std::fs::metadata(p).unwrap().len() == 0) {
        assert!(std::time::Instant::now() < until, "nothing was saved");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let (text, bytes) = (std::fs::read_to_string(found("txt").unwrap()).unwrap(), std::fs::read(found("bin").unwrap()).unwrap());
    let size = title.len() * 4;
    assert!(text.contains(&format!("part depth offset {size} width {} height {}", RENDER[0], RENDER[1])), "{text}");
    assert!(text.contains("clip_to_earlier [["), "{text}");
    assert!(bytes[..size] == *title.as_flattened() && bytes[size..2 * size] == *depths.as_flattened());
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn the_switch_reads_its_words() {
    for (word, mode) in [("0", None), ("off", None), ("count", Some(Mode::Count)), ("fix", Some(Mode::Fix)), ("1", Some(Mode::Fix)), ("save", Some(Mode::Save))] {
        assert!(WORDS.contains(&word));
        assert_eq!(mode_of(Some(word)), mode, "{word}");
    }
    assert_eq!(mode_of(None), Some(Mode::Fix));
}

#[test]
fn a_saved_frame_is_packed_without_padding() {
    let part = |name, offset, row| {
        let footprint = D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R32_FLOAT, Width: 1, Height: 2, Depth: 1, RowPitch: 256 };
        (name, D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: offset, Footprint: footprint }, row)
    };
    let saved = Saved { parts: [part("vectors", 0, 4), part("depth", 512, 4), part("generated", 1024, 4)], said: "said\n".into() };
    let bytes: Vec<u8> = (0..1536u32).map(|i| (i / 256) as u8).collect();
    let (text, out) = saved.packed(&bytes, 3, 1.5, Counts::default());
    assert_eq!(out, [[0u8; 4], [1; 4], [2; 4], [3; 4], [4; 4], [5; 4]].concat());
    assert!(text.contains("part depth offset 8 width 1 height 2 row 4 format 41\n"), "{text}");
}

#[test]
fn halves_are_what_the_tests_take_them_for() {
    for v in [0.0, 1.0, -2.5, 1000.0, -65504.0, f32::INFINITY] {
        assert_eq!(unpacked(bytes_of(&[[v, -v]])[0]), [v, -v]);
    }
    assert!(unpacked([half(f32::NAN).to_le_bytes(), [0; 2]].concat().try_into().unwrap())[0].is_nan());
}

/// The pass and the copies of `save` under the D3D12 debug layer.
#[test]
#[ignore = "the D3D12 debug layer (Graphics Tools), for the whole process; run by name"]
fn the_vectors_pass_is_legal_by_the_debug_layer_on_warp() {
    let mut debug: Option<ID3D12Debug> = None;
    // SAFETY: before this process makes a device (run by name).
    unsafe {
        D3D12GetDebugInterface(&mut debug).expect("the D3D12 debug layer (install Graphics Tools)");
        let debug = debug.expect("the debug interface");
        debug.EnableDebugLayer();
        debug.cast::<ID3D12Debug1>().expect("validation on the card").SetEnableGPUBasedValidation(true);
    }
    let device = warp();
    let info: ID3D12InfoQueue = device.cast().expect("the debug layer's messages");
    // SAFETY: plain queries.
    let errors = || unsafe {
        (0..info.GetNumStoredMessages())
            .filter(|&i| {
                let mut len = 0usize;
                let _ = info.GetMessage(i, None, &mut len);
                let mut bytes = vec![0u64; len.div_ceil(8).max(1)];
                let message = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
                let bad = info.GetMessage(i, Some(message), &mut len).is_ok()
                    && [D3D12_MESSAGE_SEVERITY_ERROR, D3D12_MESSAGE_SEVERITY_CORRUPTION].contains(&(*message).Severity);
                if bad {
                    let text = std::slice::from_raw_parts((*message).pDescription, (*message).DescriptionByteLength);
                    println!("{}", String::from_utf8_lossy(text));
                }
                bad
            })
            .count()
    };
    let mut bench = Bench::new(&device);
    let title = bytes_of(&tearbench::vectors(5.0, Kind::Title));
    for mode in [Mode::Fix, Mode::Save] {
        let cameras = [&tearbench::camera(5.0), &tearbench::camera(4.0)];
        passed(&mut bench, mode, cameras, &tearbench::depths(5.0), &title, 1.0);
        assert_eq!(errors(), 0, "{mode:?}");
    }
    // What it is shown to see: a dispatch with no pipeline.
    // SAFETY: an open list of ours.
    unsafe {
        let pass = Pass::make(&device, Mode::Fix).unwrap();
        bench.list.SetComputeRootSignature(&pass.root);
        bench.list.Dispatch(1, 1, 1);
        let _ = bench.list.Close();
    }
    assert_ne!(errors(), 0, "the debug layer did not see a dispatch without a pipeline");
}

/// What the pass costs the card at the size the title was flown at.
#[test]
#[ignore = "a measurement, on the card; run by name"]
fn what_the_vectors_pass_costs() {
    const SIZE: [u32; 2] = [2000, 832];
    let host = crate::host::host().expect("the host device");
    let mut bench = Bench::new(&host.device);
    let depth = bench.texture(SIZE, DXGI_FORMAT_R32_FLOAT, INPUT_REST);
    let vectors = bench.texture(SIZE, DXGI_FORMAT_R16G16_FLOAT, INPUT_REST);
    // The street's, twice as large.
    let grown = |small: Vec<[u8; 4]>| -> Vec<[u8; 4]> {
        let (w, sw) = (SIZE[0] as usize, RENDER[0] as usize);
        (0..w * SIZE[1] as usize).map(|i| small[i / w / 2 * sw + i % w / 2]).collect()
    };
    let depths = grown(tearbench::depths(5.0).iter().map(|d| d.to_le_bytes()).collect());
    let title = grown(bytes_of(&tearbench::vectors(5.0, Kind::Title)));
    let key = (u64::from(SIZE[0]), SIZE[1], 0);
    let copies = Arc::new(InputCopies { depth: depth.clone(), vectors: vectors.clone(), made_for: [key; 2] });
    let mut inputs = tearbench::inputs(&copies);
    (inputs.render, inputs.vectors_size) = (SIZE, SIZE);
    let view = |t| View::of(&tearbench::camera(t), &inputs).expect("a camera");
    let frame = Frame::of(&inputs, &view(5.0), &view(4.0));
    // SAFETY: a heap and a read-back buffer of ours, on our own list.
    unsafe {
        let stamps: ID3D12QueryHeap = {
            let mut made = None;
            let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
            host.device.CreateQueryHeap(&desc, &mut made).unwrap();
            made.unwrap()
        };
        let back = bench.buffer(16, D3D12_HEAP_TYPE_READBACK);
        let rate = bench.queue.GetTimestampFrequency().unwrap() as f64;
        for mode in [Mode::Count, Mode::Fix] {
            let mut pass = Pass::make(&host.device, mode).unwrap();
            let mut times = Vec::new();
            for value in 1..=40 {
                let _keep = [bench.fill(&depth, SIZE, &depths, INPUT_REST), bench.fill(&vectors, SIZE, &title, INPUT_REST)];
                bench.run();
                bench.list.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                pass.record(&bench.list, &frame, INPUT_REST, value, &depth).unwrap();
                bench.list.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                bench.list.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &back, 0);
                bench.run();
                assert!(pass.land(value)[0].wrong > MANY);
                let mut at = std::ptr::null_mut();
                back.Map(0, None, Some(&mut at)).unwrap();
                let [from, to] = at.cast::<[u64; 2]>().read();
                back.Unmap(0, None);
                times.push((to - from) as f64 / rate * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            println!("{mode:?}: {:.4} ms in the middle, {:.4} at most", times[20], times[39]);
        }
    }
}
