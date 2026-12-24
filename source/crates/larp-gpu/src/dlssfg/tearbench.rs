//! A made-up street with a car that overtakes a low, slowly moving camera,
//! given to the real DLSS-G feature: what it makes of motion vectors whose
//! earlier point was behind the camera. Offline, with no window and no title.
//!
//! The scene is drawn here at any moment, so the pictures DLSS-G generates
//! are compared with what was really there. The vectors are the title's
//! formula: the earlier clip position over its own w, with no look at the
//! sign of that w.

use super::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R32_FLOAT};

pub(super) const RENDER: [u32; 2] = [1000, 416];
const SHOWN: [u32; 2] = [2000, 832];
const NEAR: f64 = 0.1;
const FAR: f64 = 1000.0;
const FOV_DEGREES: f32 = 60.0;
/// Metres a frame of the title: the camera, and the car past it.
const CAMERA_STEP: f64 = 0.2;
const CAR_STEP: f64 = 0.8;
/// The car: its near side, far side, bottom, top and length.
const CAR: [f64; 5] = [-0.8, -2.6, -0.35, 0.7, 4.5];
const FRAMES: usize = 9;

/// How far the car's front is ahead of the camera at `t` (frames).
fn front(t: f64) -> f64 {
    -2.3 + CAR_STEP * t
}

fn tangents() -> [f64; 2] {
    let y = (f64::from(FOV_DEGREES).to_radians() / 2.0).tan();
    [y * f64::from(RENDER[0]) / f64::from(RENDER[1]), y]
}

/// What is seen at a point of the picture (-1 to 1, y up) at `t`: colour,
/// distance along the view, and whether it is the car.
fn seen(x: f64, y: f64, t: f64) -> ([f64; 3], f64, bool) {
    let [tx, ty] = tangents();
    let (dx, dy) = (x * tx, y * ty);
    let at = CAMERA_STEP * t;
    let (mut z, mut colour) = (FAR * 0.999, [0.45, 0.55, 0.7]);
    // Waves that fade before they are finer than a pixel.
    let wave = |v: f64, z: f64, finest: f64| (v * std::f64::consts::TAU / finest).sin() * (1.0 - z * 0.012 / finest).clamp(0.0, 1.0);
    let mut hit = |distance: f64, what: &dyn Fn() -> [f64; 3]| {
        if distance > NEAR && distance < z {
            z = distance;
            colour = what();
        }
    };
    if dy < 0.0 {
        let d = -0.5 / dy;
        hit(d, &|| {
            let (wx, wz) = (dx * d, d + at);
            let v = 0.3 + 0.06 * wave(wz, d, 0.7) + 0.05 * wave(wx, d, 0.45);
            let line = (0.5 - 30.0 * ((wx - 0.9).abs() - 0.06)).clamp(0.0, 1.0);
            [v + 0.5 * line, v + 0.5 * line, v + 0.45 * line]
        });
    }
    for side in [-6.0, 2.5] {
        let d = side / dx;
        let top = if side > 0.0 { 0.35 } else { 5.0 };
        if d > 0.0 && dy * d < top {
            hit(d, &|| {
                let v = 0.55 + 0.1 * wave(d + at, d, 0.9) + 0.08 * wave(dy * d, d, 0.5);
                [v, v * 0.95, v * 0.8]
            });
        }
    }
    let (nearest, front) = (NEAR, front(t));
    let mut car = false;
    let paint = |u: f64, v: f64, d: f64| {
        let s = 0.9 + 0.1 * wave(u, d, 0.5) + 0.08 * wave(v, d, 0.3);
        [0.85 * s, 0.3 * s, 0.05 * s]
    };
    // Its near side, then its front end is turned away from the camera.
    if dx < 0.0 {
        let d = CAR[0] / dx;
        let h = dy * d;
        if d > nearest && d < front && d > front - CAR[4] && h > CAR[2] && h < CAR[3] && d < z {
            (z, colour, car) = (d, paint(d - front, h, d), true);
        }
    }
    // Its rear end, once it is past.
    let rear = front - CAR[4];
    if rear > nearest && rear < z {
        let (wx, h) = (dx * rear, dy * rear);
        if wx < CAR[0] && wx > CAR[1] && h > CAR[2] && h < CAR[3] {
            (z, colour, car) = (rear, paint(wx, h, rear), true);
        }
    }
    (colour, z, car)
}

fn in_rows<T: Send + Clone + Default>(size: [u32; 2], texel: impl Fn(f64, f64) -> T + Sync) -> Vec<T> {
    let (w, h) = (size[0] as usize, size[1] as usize);
    let mut out = vec![T::default(); w * h];
    let next = std::sync::Mutex::new(out.chunks_mut(w).enumerate());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                loop {
                    let Some((y, row)) = next.lock().unwrap().next() else { break };
                    for (x, to) in row.iter_mut().enumerate() {
                        *to = texel((x as f64 + 0.5) / w as f64 * 2.0 - 1.0, 1.0 - (y as f64 + 0.5) / h as f64 * 2.0);
                    }
                }
            });
        }
    });
    out
}

pub(super) fn drawn(t: f64) -> Vec<[u8; 4]> {
    in_rows(SHOWN, |x, y| {
        let (c, ..) = seen(x, y, t);
        let [r, g, b] = c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        [r, g, b, 255]
    })
}

pub(super) fn depths(t: f64) -> Vec<f32> {
    let (a, b) = (NEAR / (FAR - NEAR), NEAR * FAR / (FAR - NEAR));
    in_rows(RENDER, |x, y| (b / seen(x, y, t).1 - a) as f32)
}

/// What is put where the earlier point was behind the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    /// The title's formula, whatever the sign of w.
    Title,
    Zero,
    /// As if the car stood still in the world.
    Camera,
    /// Away from the flipped point, this many picture widths.
    Away(f64),
    Infinite,
    /// The title's, through the pass (`super::vectors`).
    Repaired,
}

/// Render pixels, from the pixel to where its surface was.
pub(super) fn vectors(t: f64, kind: Kind) -> Vec<[f32; 2]> {
    let [tx, ty] = tangents();
    let (w, h) = (f64::from(RENDER[0]), f64::from(RENDER[1]));
    in_rows(RENDER, |x, y| {
        let (_, z, car) = seen(x, y, t);
        // In the camera's axes; it only moves along its view.
        let (px, py) = (x * tx * z, y * ty * z);
        let step = if car { -CAR_STEP } else { CAMERA_STEP };
        let to = |before: f64| [(px / before / tx - x) * w / 2.0, -(py / before / ty - y) * h / 2.0];
        let title = to(z + step);
        let v = if z + step > 0.0 {
            title
        } else {
            match kind {
                Kind::Title | Kind::Repaired => title,
                Kind::Zero => [0.0; 2],
                Kind::Camera => to(z + CAMERA_STEP),
                Kind::Away(widths) => {
                    let long = title[0].hypot(title[1]).max(1e-6);
                    title.map(|v| -v / long * w * widths)
                }
                Kind::Infinite => [f64::INFINITY; 2],
            }
        };
        v.map(|v| v as f32)
    })
}

/// `f32` as the bits of a half, toward zero (enough for a test).
pub(super) fn half(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = (bits >> 16) as u16 & 0x8000;
    let power = ((bits >> 23) & 0xFF) as i32 - 112;
    let part = (bits >> 13) as u16 & 0x3FF;
    match power {
        143 => sign | 0x7C00 | u16::from(bits & 0x7F_FFFF != 0),
        31.. => sign | 0x7C00,
        1.. => sign | (power as u16) << 10 | part,
        _ => sign,
    }
}

pub(super) struct Bench {
    pub device: ID3D12Device,
    pub queue: ID3D12CommandQueue,
    pub allocator: ID3D12CommandAllocator,
    pub list: ID3D12GraphicsCommandList,
    pub fence: ID3D12Fence,
    value: u64,
}

impl Bench {
    pub fn new(device: &ID3D12Device) -> Bench {
        // SAFETY: plain creations.
        unsafe {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            Bench {
                device: device.clone(),
                queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap(),
                allocator,
                list,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
                value: 0,
            }
        }
    }

    /// Runs what was recorded, waits for it and opens the list again.
    pub fn run(&mut self) {
        // SAFETY: our own list, queue and fence.
        unsafe {
            self.list.Close().unwrap();
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
            self.value += 1;
            self.queue.Signal(&self.fence, self.value).unwrap();
            let until = Instant::now() + Duration::from_secs(20);
            while self.fence.GetCompletedValue() < self.value {
                assert!(Instant::now() < until, "the card did not finish");
                std::thread::sleep(Duration::from_micros(200));
            }
            assert_ne!(self.fence.GetCompletedValue(), u64::MAX, "the device went away");
            self.allocator.Reset().unwrap();
            self.list.Reset(&self.allocator, None).unwrap();
        }
    }

    pub fn buffer(&self, bytes: u64, heap: D3D12_HEAP_TYPE) -> ID3D12Resource {
        let mut made: Option<ID3D12Resource> = None;
        let state = if heap == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COPY_DEST };
        // SAFETY: plain creation.
        unsafe {
            self.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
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
                    state,
                    None,
                    &mut made,
                )
                .unwrap();
        }
        made.unwrap()
    }

    pub fn texture(&self, size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: u64::from(size[0]),
                        Height: size[1],
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                        ..Default::default()
                    },
                    state,
                    None,
                    &mut made,
                )
                .unwrap();
        }
        made.unwrap()
    }

    fn ends(texture: &ID3D12Resource, buffer: &ID3D12Resource, size: [u32; 2]) -> (D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION) {
        // SAFETY: borrowed pointers, not released (ManuallyDrop in both).
        unsafe {
            let format = texture.GetDesc().Format;
            (
                D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(texture),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                },
                D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(buffer),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: format,
                                Width: size[0],
                                Height: size[1],
                                Depth: 1,
                                RowPitch: (size[0] * 4).next_multiple_of(256),
                            },
                        },
                    },
                },
            )
        }
    }

    /// Fills `texture` (four bytes a texel, at rest in `rest`); the buffer
    /// must live until the list has run.
    #[must_use]
    pub fn fill(&self, texture: &ID3D12Resource, size: [u32; 2], texels: &[[u8; 4]], rest: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let row = (size[0] * 4).next_multiple_of(256) as usize;
        let buffer = self.buffer((row * size[1] as usize) as u64, D3D12_HEAP_TYPE_UPLOAD);
        // SAFETY: a mapped upload buffer of `row` bytes for each line.
        unsafe {
            let mut to = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut to)).unwrap();
            for (y, line) in texels.chunks_exact(size[0] as usize).enumerate() {
                std::ptr::copy_nonoverlapping(line.as_ptr().cast::<u8>(), to.cast::<u8>().add(y * row), line.len() * 4);
            }
            buffer.Unmap(0, None);
            let (texture_end, buffer_end) = Self::ends(texture, &buffer, size);
            self.list.ResourceBarrier(&[transition(texture, rest, D3D12_RESOURCE_STATE_COPY_DEST)]);
            self.list.CopyTextureRegion(&texture_end, 0, 0, 0, &buffer_end, None);
            self.list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_COPY_DEST, rest)]);
        }
        buffer
    }

    /// Runs the list so far, and `texture` read back.
    pub fn read(&mut self, texture: &ID3D12Resource, size: [u32; 2], rest: D3D12_RESOURCE_STATES) -> Vec<[u8; 4]> {
        let row = (size[0] * 4).next_multiple_of(256) as usize;
        let buffer = self.buffer((row * size[1] as usize) as u64, D3D12_HEAP_TYPE_READBACK);
        let mut out = vec![[0u8; 4]; (size[0] * size[1]) as usize];
        // SAFETY: a read-back buffer the card has finished with.
        unsafe {
            let (texture_end, buffer_end) = Self::ends(texture, &buffer, size);
            self.list.ResourceBarrier(&[transition(texture, rest, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            self.list.CopyTextureRegion(&buffer_end, 0, 0, 0, &texture_end, None);
            self.list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, rest)]);
            self.run();
            let mut from = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut from)).unwrap();
            for (y, line) in out.chunks_exact_mut(size[0] as usize).enumerate() {
                std::ptr::copy_nonoverlapping(from.cast::<u8>().add(y * row), line.as_mut_ptr().cast::<u8>(), line.len() * 4);
            }
            buffer.Unmap(0, None);
        }
        out
    }
}

pub(super) fn camera(t: f64) -> Camera {
    Camera {
        matrix: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, -(CAMERA_STEP * t) as f32, 1.0]],
        near: NEAR as f32,
        far: FAR as f32,
        fov_degrees: FOV_DEGREES,
        aspect: RENDER[0] as f32 / RENDER[1] as f32,
    }
}

pub(super) fn bytes_of(vectors: &[[f32; 2]]) -> Vec<[u8; 4]> {
    vectors
        .iter()
        .map(|v| {
            let ([a, b], [c, d]) = (half(v[0]).to_le_bytes(), half(v[1]).to_le_bytes());
            [a, b, c, d]
        })
        .collect()
}

pub(super) fn inputs(copies: &Arc<InputCopies>) -> Inputs {
    Inputs {
        copies: copies.clone(),
        render: RENDER,
        vectors_size: RENDER,
        vectors_scale: [1.0, 1.0],
        jitter: [0.0, 0.0],
        reset: false,
        planes: [NEAR as f32, FAR as f32],
        fov: FOV_DEGREES.to_radians(),
        depth_inverted: true,
        vectors_jittered: false,
        vectors_at_output: false,
        camera: None,
    }
}

/// The mean difference from the truth (0 to 255) over the picture's left and
/// right half: the car is only ever in the left one.
fn wrong(made: &[[u8; 4]], truth: &[[u8; 4]]) -> [f64; 2] {
    let mut sums = [0.0; 2];
    for (i, (a, b)) in made.iter().zip(truth).enumerate() {
        let half = usize::from(i % SHOWN[0] as usize >= SHOWN[0] as usize / 2);
        sums[half] += (0..3).map(|c| f64::from(a[c].abs_diff(b[c]))).sum::<f64>() / 3.0;
    }
    sums.map(|s| s / f64::from(SHOWN[0] * SHOWN[1] / 2))
}

fn save(name: &str, texels: &[[u8; 4]]) {
    let Some(folder) = std::env::var_os("LARP_TEST_OUT") else { return };
    let mut raw = Vec::new();
    for row in texels.chunks_exact(SHOWN[0] as usize) {
        raw.push(0);
        raw.extend(row.iter().flat_map(|t| [t[0], t[1], t[2]]));
    }
    std::fs::write(std::path::Path::new(&folder).join(name), crate::capture::png(SHOWN[0], SHOWN[1], &raw)).unwrap();
}

/// The run with vectors of `kind`: for each frame of the title from the
/// second and each generated picture, how wrong its halves are.
fn flown(bench: &mut Bench, kind: Kind) -> Vec<[[f64; 2]; 3]> {
    const COUNT: u32 = 3;
    let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let made = (SHOWN[0], SHOWN[1], format.0);
    let feature = make_ngx(&bench.list, made, RENDER, true).expect("NGX makes the feature");
    let pictures = Pictures {
        kept: bench.texture(SHOWN, format, read),
        generated: (0..COUNT).map(|_| bench.texture(SHOWN, format, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)).collect(),
        over: Vec::new(),
        made_for: made,
        over_for: Vec::new(),
    };
    let key = |format: DXGI_FORMAT| (u64::from(RENDER[0]), RENDER[1], format.0);
    let copies = Arc::new(InputCopies {
        depth: bench.texture(RENDER, DXGI_FORMAT_R32_FLOAT, read),
        vectors: bench.texture(RENDER, DXGI_FORMAT_R16G16_FLOAT, read),
        made_for: [key(DXGI_FORMAT_R32_FLOAT), key(DXGI_FORMAT_R16G16_FLOAT)],
    });
    let inputs = inputs(&copies);
    let mut out = Vec::new();
    let mut earlier: Option<View> = None;
    let mut pass = (kind == Kind::Repaired).then(|| vectors::Pass::make(&bench.device, vectors::Mode::Fix).expect("the pass"));
    for frame in 0..FRAMES {
        let t = frame as f64;
        let view = View::of(&camera(t), &inputs).expect("a camera");
        let before = earlier.replace(view).unwrap_or(view);
        let _keep = [
            bench.fill(&pictures.kept, SHOWN, &drawn(t), read),
            bench.fill(&copies.depth, RENDER, &depths(t).iter().map(|d| d.to_le_bytes()).collect::<Vec<_>>(), read),
            bench.fill(&copies.vectors, RENDER, &bytes_of(&vectors(t, kind)), read),
        ];
        let e = Evaluation {
            feature: &feature,
            pictures: &pictures,
            inputs: &inputs,
            view: &view,
            clip_to_earlier: single(&view.clip_to_clip_of(&before)),
            earlier_to_clip: single(&before.clip_to_clip_of(&view)),
            reset: frame == 0,
            count: COUNT,
            hudless: None,
        };
        if let Some(pass) = pass.as_mut().filter(|_| frame != 0) {
            let seen = vectors::Frame::of(&inputs, &view, &before);
            pass.record(&bench.list, &seen, read, frame as u64, &pictures.kept).expect("recorded");
        }
        for index in 1..=COUNT {
            let result = evaluate(&bench.list, &e, index);
            assert!(succeeded(result), "{}", result_text(result));
        }
        bench.run();
        if frame == 0 {
            continue;
        }
        if let Some(pass) = &mut pass {
            println!("frame {frame}: {:?}", pass.land(frame as u64));
        }
        let mut row = [[0.0; 2]; 3];
        for (i, to) in row.iter_mut().enumerate() {
            let texels = bench.read(&pictures.generated[i], SHOWN, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            let truth = drawn(t - 1.0 + (i + 1) as f64 / 4.0);
            *to = wrong(&texels, &truth);
            save(&format!("{kind:?}-{frame}-{}.png", i + 1), &texels);
            if kind == Kind::Title {
                save(&format!("truth-{frame}-{}.png", i + 1), &truth);
            }
        }
        out.push(row);
    }
    let ngx = crate::dlss::ngx().unwrap();
    // SAFETY: a feature whose lists have run.
    unsafe { (ngx.release)(feature.handle as *mut c_void) };
    out
}

/// Prints the table of every kind, for a look by eye and by number.
#[test]
#[ignore = "an NVIDIA card with DLSS-G: LARP_DLSS_PATH=<folder of nvngx_dlssg.dll>, LARP_TEST_OUT=<folder for the pictures>; run by name"]
fn what_dlss_g_makes_of_vectors_from_behind_the_camera() {
    let host = crate::host::host().expect("the host device");
    println!("{}", crate::dlss::prepare().expect("DLSS"));
    let mut bench = Bench::new(&host.device);
    for kind in [Kind::Title, Kind::Zero, Kind::Camera, Kind::Away(0.5), Kind::Away(1.0), Kind::Away(3.0), Kind::Infinite, Kind::Repaired] {
        let rows = flown(&mut bench, kind);
        for (i, row) in rows.iter().enumerate() {
            let side = |half: usize| row.iter().map(|p| format!("{:6.2}", p[half])).collect::<String>();
            println!("{:<14} frame {} front {:5.2} m  left {}  right {}", format!("{kind:?}"), i + 1, front((i + 1) as f64), side(0), side(1));
        }
    }
}

/// The tear, and that the pass takes it away: the half of the picture the car
/// never comes into is wrong with the title's vectors, and with the repaired
/// ones no more so than before the car came.
#[test]
#[ignore = "an NVIDIA card with DLSS-G: LARP_DLSS_PATH=<folder of nvngx_dlssg.dll>, LARP_TEST_OUT=<folder for the pictures>; run by name"]
fn the_repaired_vectors_do_not_tear_what_dlss_g_makes() {
    let host = crate::host::host().expect("the host device");
    println!("{}", crate::dlss::prepare().expect("DLSS"));
    let mut bench = Bench::new(&host.device);
    let worst = |rows: &[[[f64; 2]; 3]], half: usize| rows.iter().flatten().map(|p| p[half]).fold(0.0, f64::max);
    let (title, repaired) = (flown(&mut bench, Kind::Title), flown(&mut bench, Kind::Repaired));
    let quiet = worst(&title[1..3], 1);
    println!("far half, at worst: before the car {quiet:.2}, the title's {:.2}, repaired {:.2}", worst(&title[3..], 1), worst(&repaired[3..], 1));
    println!("the car's half, at worst: the title's {:.2}, repaired {:.2}", worst(&title[3..], 0), worst(&repaired[3..], 0));
    assert!(worst(&title[3..], 1) > 5.0, "the title's vectors did not tear it: the test shows nothing");
    assert!(worst(&repaired[3..], 1) < quiet + 0.2, "torn");
    assert!(worst(&repaired[3..], 0) <= worst(&title[3..], 0) + 0.2, "worse on the car's side");
}
