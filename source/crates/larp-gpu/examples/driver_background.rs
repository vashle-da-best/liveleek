//! A bounded run on the real card that gives the driver reason to recompile
//! (many pipelines, constants that stay as they are, indirect draws and
//! dispatches) while several threads bind the same pipelines all the time,
//! with the runtime's "D3D Background Thread N" set up as one arm says. For
//! `crate::driverbg`: does the driver crash, how much do those threads run,
//! and how long does one that is ready stand without a processor.
//!
//! `driver_background <arm> <seconds> <busy threads> <list threads> <provoke 0|1> <pipelines> [<library file>]`
//!
//! With a file the pipelines come out of an `ID3D12PipelineLibrary`, as most
//! of a run's do, instead of being compiled: the arm `store` makes the file
//! (in a process of its own), any other loads from it.
//!
//! Arms: `idle1` one processor, idle priority (the default until 1.3.58);
//! `free`; `normal1`, `low1` one processor at a normal / lowest priority;
//! `idle2` two processors; `own` one processor each, idle; `ownnormal` the
//! same at normal priority; `park` stopped while they wait for work, and
//! never at any other place; `stopped` Microsoft's own switch (Developer
//! Mode); `discard` tells the driver every 50 ms to forget what it measured
//! (allowed without it). `provoke`: asks for the driver's intrusive measurements and for
//! their results every 2 s (Developer Mode).
//!
//! One line of figures at the end; a crash is the parent's to see by the exit
//! code. Nothing here is raised above normal priority.

#![allow(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::Win32::System::Threading::*;
use windows::core::{Interface, PCSTR, s};

static STOP: AtomicBool = AtomicBool::new(false);
static FRAMES: AtomicU64 = AtomicU64::new(0);
static BINDS: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU32 = AtomicU32::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);

fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Vec<u8> {
    let (mut code, mut errors) = (None, None);
    let done = unsafe {
        D3DCompile(source.as_ptr().cast(), source.len(), None, None, None, entry, target, 0, 0, &mut code, Some(&mut errors))
    };
    if done.is_err() {
        let e: ID3DBlob = errors.unwrap();
        panic!("{}", unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(e.GetBufferPointer().cast(), e.GetBufferSize()))
        });
    }
    let code: ID3DBlob = code.unwrap();
    unsafe { std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize()) }.to_vec()
}

/// Branches and loops on constants that are the same in every draw.
fn body(n: u32) -> String {
    format!(
        "cbuffer C : register(b0) {{ uint4 k[8]; }}; cbuffer R : register(b1) {{ uint4 r; }}; \
         ByteAddressBuffer t : register(t0); \
         float work(uint x) {{ float a = x * 0.001 + {n}; uint s = r.y + {n}u; \
         for (uint i = 0; i < k[0].x; i++) {{ uint v = t.Load(4 * ((x + i * {m}u) & 1023)); \
           if (k[1].x == 0) a += sin(a + v); else if (k[1].x == 1) a = sqrt(abs(a)) + (v & 7); else a = exp(-a) * v; \
           if (k[2].y) a = a * k[3].z + k[4].w; if (k[5].x > 3) {{ a += cos(a * k[2].x); s ^= v; }} \
           if (r.z & 1) a = pow(abs(a), 0.7) + k[6].y; }} return a + (s & 3); }} ",
        m = 1 + n % 61
    )
}

struct World {
    device: ID3D12Device,
    root: ID3D12RootSignature,
    draw: ID3D12CommandSignature,
    run: ID3D12CommandSignature,
    queue: ID3D12CommandQueue,
    data: ID3D12Resource,
    args: ID3D12Resource,
    stamp: u32,
    library: Option<ID3D12PipelineLibrary>,
}

/// Pipeline `n`'s name in the library.
fn name(n: u32) -> windows::core::HSTRING {
    windows::core::HSTRING::from(format!("p{n}"))
}

impl World {
    fn new() -> World {
        let mut device: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.unwrap();
        let device = device.unwrap();
        let view = |kind, register| D3D12_ROOT_PARAMETER {
            ParameterType: kind,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params = [
            view(D3D12_ROOT_PARAMETER_TYPE_CBV, 0),
            view(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
            view(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 1, RegisterSpace: 0, Num32BitValues: 4 },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 4, pParameters: params.as_ptr(), ..Default::default() };
        let mut blob = None;
        unsafe { D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None) }.unwrap();
        let blob = blob.unwrap();
        let root: ID3D12RootSignature = unsafe {
            device.CreateRootSignature(0, std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()))
        }
        .unwrap();
        let signature = |kind, stride| {
            let one = D3D12_INDIRECT_ARGUMENT_DESC { Type: kind, ..Default::default() };
            let desc = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: stride, NumArgumentDescs: 1, pArgumentDescs: &one, NodeMask: 0 };
            let mut made: Option<ID3D12CommandSignature> = None;
            unsafe { device.CreateCommandSignature(&desc, None, &mut made) }.unwrap();
            made.unwrap()
        };
        let (draw, run) = (
            signature(D3D12_INDIRECT_ARGUMENT_TYPE_DRAW, 16),
            signature(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, 12),
        );
        let buffer = |size: u64, kind, flags, state| {
            let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
            made.unwrap()
        };
        let data =
            buffer(1 << 20, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let args = buffer(1 << 16, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        let mut at = std::ptr::null_mut();
        unsafe { args.Map(0, None, Some(&mut at)) }.unwrap();
        let words = unsafe { std::slice::from_raw_parts_mut(at.cast::<u32>(), 1 << 14) };
        for (i, w) in words.iter_mut().enumerate() {
            *w = i as u32 * 7;
        }
        words[0..4].copy_from_slice(&[3, 1, 0, 0]);
        words[8..11].copy_from_slice(&[2, 1, 1]);
        // The constants, at 256.
        for (i, v) in [6u32, 0, 0, 0, 1, 0, 0, 0, 2, 1, 0, 0, 1, 1, 1, 1, 0, 0, 0, 1, 4, 0, 0, 0, 1, 1, 1, 1].iter().enumerate() {
            words[64 + i] = *v;
        }
        let queue = unsafe {
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
        }
        .unwrap();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u32 & 0xff_ffff;
        World { device, root, draw, run, queue, data, args, stamp, library: None }
    }

    /// Makes `count` pipelines and writes the library that holds them.
    fn store(&self, count: u32, file: &str) {
        let one: ID3D12Device1 = self.device.cast().unwrap();
        let library: ID3D12PipelineLibrary = unsafe { one.CreatePipelineLibrary(&[]) }.unwrap();
        let next = AtomicU32::new(0);
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| {
                    loop {
                        let n = next.fetch_add(1, Relaxed);
                        if n >= count {
                            return;
                        }
                        unsafe { library.StorePipeline(&name(n), &self.make(n, false).1) }.unwrap();
                    }
                });
            }
        });
        let mut bytes = vec![0u8; unsafe { library.GetSerializedSize() }];
        unsafe { library.Serialize(&mut bytes) }.unwrap();
        bytes.extend(self.stamp.to_le_bytes());
        std::fs::write(file, bytes).unwrap();
    }

    /// Takes the pipelines out of `file` from now on.
    fn open(&mut self, file: &str) {
        // (Not copied by the runtime: kept for the run.)
        let bytes: &'static [u8] = std::fs::read(file).unwrap().leak();
        let (bytes, stamp) = bytes.split_at(bytes.len() - 4);
        self.stamp = u32::from_le_bytes(stamp.try_into().unwrap());
        let one: ID3D12Device1 = self.device.cast().unwrap();
        self.library = Some(unsafe { one.CreatePipelineLibrary(bytes) }.unwrap());
    }

    /// Pipeline `n`: every third a compute one; new to the driver's cache.
    /// `twin`: the same shaders in another state, as a title's variants are.
    fn make(&self, n: u32, twin: bool) -> (bool, ID3D12PipelineState) {
        let body = body(self.stamp.wrapping_add(n * 131));
        MADE.fetch_add(1, Relaxed);
        if n.is_multiple_of(3) {
            let code = compile(
                &(body + "RWByteAddressBuffer o : register(u0); [numthreads(64,1,1)] void main(uint3 i : SV_DispatchThreadID) \
                          { o.Store(4096 + 4 * (i.x & 1023), asuint(work(i.x))); }"),
                s!("main"),
                s!("cs_5_1"),
            );
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(self.root.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let made = match &self.library {
                Some(library) if !twin => unsafe { library.LoadComputePipeline(&name(n), &desc) },
                _ => unsafe { self.device.CreateComputePipelineState(&desc) },
            }
            .unwrap();
            drop(ManuallyDrop::into_inner(desc.pRootSignature));
            return (true, made);
        }
        let source = body
            + "void vs(uint v : SV_VertexID, out float4 p : SV_Position, out float u : U) { u = work(v) * 0.0001; \
               p = float4(v == 1 ? 3 : -1, v == 2 ? 3 : -1, 0.5, 1) + float4(u * 1e-6, 0, 0, 0); } \
               float4 ps(float4 p : SV_Position, float u : U) : SV_Target { return work((uint)p.x + (uint)p.y * 64) + u; }";
        let (vs, ps) = (compile(&source, s!("vs"), s!("vs_5_1")), compile(&source, s!("ps"), s!("ps_5_1")));
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(self.root.clone())),
            VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.as_ptr().cast(), BytecodeLength: vs.len() },
            PS: D3D12_SHADER_BYTECODE { pShaderBytecode: ps.as_ptr().cast(), BytecodeLength: ps.len() },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        desc.RasterizerState.DepthClipEnable = twin.into();
        desc.RTVFormats[0] = DXGI_FORMAT_R16G16B16A16_FLOAT;
        desc.BlendState.RenderTarget[0].RenderTargetWriteMask = 15;
        let made = match &self.library {
            Some(library) if !twin => unsafe { library.LoadGraphicsPipeline(&name(n), &desc) },
            _ => unsafe { self.device.CreateGraphicsPipelineState(&desc) },
        }
        .unwrap();
        drop(ManuallyDrop::into_inner(desc.pRootSignature));
        (false, made)
    }

    /// Records and sends lists that bind every pipeline, until told to stop.
    fn record(&self, me: u32, pipelines: &[OnceLock<(bool, ID3D12PipelineState)>]) {
        const RING: usize = 3;
        let device = &self.device;
        unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    ..Default::default()
                })
                .unwrap();
            let rtv = heap.GetCPUDescriptorHandleForHeapStart();
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 64,
                Height: 64,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ..Default::default()
            };
            let mut target: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    None,
                    &mut target,
                )
                .unwrap();
            let target = target.unwrap();
            device.CreateRenderTargetView(&target, None, rtv);
            let allocators: Vec<ID3D12CommandAllocator> =
                (0..RING).map(|_| device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap()).collect();
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocators[0], None).unwrap();
            list.Close().unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let (data, args) = (self.data.GetGPUVirtualAddress(), self.args.GetGPUVirtualAddress());
            let mut frame = 0u64;
            while !STOP.load(Relaxed) {
                if frame >= RING as u64 && fence.GetCompletedValue() < frame + 1 - RING as u64 {
                    // (No event: waits in the call.)
                    fence.SetEventOnCompletion(frame + 1 - RING as u64, HANDLE::default()).unwrap();
                }
                let allocator = &allocators[frame as usize % RING];
                allocator.Reset().unwrap();
                list.Reset(allocator, None).unwrap();
                list.SetGraphicsRootSignature(&self.root);
                list.SetComputeRootSignature(&self.root);
                list.OMSetRenderTargets(1, Some(&rtv), false, None);
                list.RSSetViewports(&[D3D12_VIEWPORT { Width: 64., Height: 64., MaxDepth: 1., ..Default::default() }]);
                list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: 64, bottom: 64 }]);
                list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                list.SetGraphicsRootConstantBufferView(0, args + 256);
                list.SetComputeRootConstantBufferView(0, args + 256);
                list.SetGraphicsRootShaderResourceView(1, args + 4096);
                list.SetComputeRootShaderResourceView(1, args + 4096);
                list.SetComputeRootUnorderedAccessView(2, data);
                let same = [1u32, 0, 1, 0];
                list.SetGraphicsRoot32BitConstants(3, 4, same.as_ptr().cast(), 0);
                list.SetComputeRoot32BitConstants(3, 4, same.as_ptr().cast(), 0);
                for i in 0..pipelines.len() {
                    let at = (i * 37 + me as usize * 11) % pipelines.len();
                    let Some((compute, pipeline)) = pipelines[at].get() else { continue };
                    BINDS.fetch_add(1, Relaxed);
                    list.SetPipelineState(pipeline);
                    if *compute {
                        list.ExecuteIndirect(&self.run, 1, &self.args, 32, None, 0);
                    } else {
                        list.ExecuteIndirect(&self.draw, 1, &self.args, 0, None, 0);
                    }
                }
                list.Close().unwrap();
                self.queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                frame += 1;
                self.queue.Signal(&fence, frame).unwrap();
                FRAMES.fetch_add(1, Relaxed);
            }
            fence.SetEventOnCompletion(frame, HANDLE::default()).unwrap();
        }
    }
}

// ------------------------------------------------- the runtime's threads

type Query = unsafe extern "system" fn(u32, *mut u8, u32, *mut u32) -> i32;

fn ntdll<T: Copy>(name: PCSTR) -> T {
    unsafe {
        let f = GetProcAddress(GetModuleHandleA(s!("ntdll.dll")).unwrap(), name).unwrap();
        std::mem::transmute_copy(&f)
    }
}

/// `SYSTEM_THREAD_INFORMATION`, as in winternl.h and Microsoft's notes.
#[repr(C)]
#[derive(Clone, Copy)]
struct Info {
    kernel: i64,
    user: i64,
    made: i64,
    wait: u32,
    start: usize,
    process: usize,
    id: usize,
    priority: i32,
    base: i32,
    switches: u32,
    state: u32,
    reason: u32,
}

/// The state of each thread of this process.
fn threads(query: Query, room: &mut Vec<u64>, mut f: impl FnMut(&Info)) {
    let me = std::process::id() as usize;
    let mut need = 0;
    while unsafe { query(5, room.as_mut_ptr().cast(), (room.len() * 8) as u32, &mut need) } < 0 {
        room.resize(need as usize / 8 + 8192, 0);
    }
    let base = room.as_ptr().cast::<u8>();
    let mut at = 0usize;
    unsafe {
        loop {
            let p = base.add(at);
            let next = p.cast::<u32>().read_unaligned();
            if p.add(80).cast::<usize>().read_unaligned() == me {
                let n = p.add(4).cast::<u32>().read_unaligned() as usize;
                for i in 0..n {
                    f(&p.add(256 + i * size_of::<Info>()).cast::<Info>().read_unaligned());
                }
                return;
            }
            if next == 0 {
                return;
            }
            at += next as usize;
        }
    }
}

fn is_background(thread: HANDLE) -> bool {
    unsafe {
        GetThreadDescription(thread).is_ok_and(|d| {
            let name = d.to_string().unwrap_or_default();
            windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(d.0.cast())));
            name.starts_with("D3D Background Thread ")
        })
    }
}

#[derive(Default)]
struct Seen {
    handle: Option<usize>,
    /// Ready since, with this many switches.
    ready: Option<(Instant, u32)>,
    /// Longest and all stands, ms; how many past 1, 33, 100 and 1000 ms.
    stands: Vec<f64>,
    ran: f64,
    switches: u32,
    parked: bool,
    parks: u32,
}

static LINE: Mutex<String> = Mutex::new(String::new());

/// Sets the runtime's threads up as `arm` says, as they come, and watches them.
fn watch(arm: &str, processors: u32) {
    let query: Query = ntdll(s!("NtQuerySystemInformation"));
    let mut room = vec![0u64; 1 << 18];
    let mut seen: HashMap<u32, Option<Seen>> = HashMap::new();
    let (mut looks, start, mut n) = (0u64, Instant::now(), 0);
    let mut last = Instant::now();
    let mut gap = 0f64;
    let all = if processors == 64 { usize::MAX } else { (1usize << processors) - 1 };
    while !STOP.load(Relaxed) {
        let mut now = Vec::new();
        threads(query, &mut room, |t| now.push(*t));
        let when = Instant::now();
        gap = gap.max((when - last).as_secs_f64() * 1e3);
        last = when;
        looks += 1;
        for t in now {
            let entry = seen.entry(t.id as u32).or_insert_with(|| {
                let access = THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_INFORMATION | THREAD_SUSPEND_RESUME;
                let h = unsafe { OpenThread(access, false, t.id as u32) }.ok()?;
                Some(Seen { handle: Some(h.0 as usize), ..Default::default() })
            });
            let Some(one) = entry else { continue };
            // (Named after its start: asked again for its first second.)
            if one.switches == 0 {
                let h = HANDLE(one.handle.unwrap() as *mut _);
                if !is_background(h) {
                    if (unsafe { GetCurrentThreadId() }) == t.id as u32 || looks > 1 && start.elapsed().as_secs() > 20 {
                        unsafe { _ = CloseHandle(h) };
                        *entry = None;
                    }
                    continue;
                }
                let set = |mask: usize, priority| unsafe {
                    assert_ne!(SetThreadAffinityMask(h, mask & all), 0);
                    SetThreadPriority(h, priority).unwrap();
                };
                let last = 1usize << (processors - 1);
                match arm {
                    "idle1" => set(last, THREAD_PRIORITY_IDLE),
                    "normal1" => set(last, THREAD_PRIORITY_NORMAL),
                    "low1" => set(last, THREAD_PRIORITY_LOWEST),
                    "idle2" => set(last | last >> 1, THREAD_PRIORITY_IDLE),
                    "own" => set(last >> (n % processors), THREAD_PRIORITY_IDLE),
                    "ownnormal" => set(last >> (n % processors), THREAD_PRIORITY_NORMAL),
                    _ => {}
                }
                n += 1;
            }
            // Waiting (5) for something other than a stop: at rest since its
            // last switch. Stopped there, and only there: looked at again
            // once stopped, and let go of if it was not.
            if arm == "park" && !one.parked && t.state == 5 && t.switches == one.switches && one.switches != 0 {
                let h = HANDLE(one.handle.unwrap() as *mut _);
                unsafe { SuspendThread(h) };
                let mut same = false;
                threads(query, &mut room, |u| same |= u.id == t.id && u.switches == t.switches);
                if same {
                    one.parked = true;
                    one.parks += 1;
                } else {
                    unsafe { ResumeThread(h) };
                }
            }
            match (t.state, one.ready) {
                (1 | 3 | 7, Some((_, switches))) if switches == t.switches => {}
                (1 | 3 | 7, before) => {
                    if let Some((since, _)) = before {
                        one.stands.push((when - since).as_secs_f64() * 1e3);
                    }
                    one.ready = Some((when, t.switches));
                }
                (_, Some((since, _))) => {
                    one.stands.push((when - since).as_secs_f64() * 1e3);
                    one.ready = None;
                }
                _ => {}
            }
            one.ran = (t.kernel + t.user) as f64 / 1e4;
            one.switches = t.switches.max(1);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut stands = Vec::new();
    let (mut ran, mut switches, mut threads, mut parks) = (0., 0, 0, 0);
    for one in seen.values_mut().flatten().filter(|s| s.switches != 0) {
        if let Some((since, _)) = one.ready {
            one.stands.push(since.elapsed().as_secs_f64() * 1e3);
        }
        stands.append(&mut one.stands);
        ran += one.ran;
        switches += one.switches;
        threads += 1;
        parks += one.parks;
        if one.parked {
            unsafe { ResumeThread(HANDLE(one.handle.unwrap() as *mut _)) };
        }
    }
    stands.sort_by(f64::total_cmp);
    let past = |ms: f64| stands.iter().filter(|&&s| s >= ms).count();
    let sum: f64 = stands.iter().sum();
    *LINE.lock().unwrap() = format!(
        "threads {threads} ran_s {:.1} switches {switches} stands {} past10 {} past33 {} past100 {} past1000 {} sum_s {:.1} \
         worst_ms {:.0} parks {parks} looks {looks} blind_ms {gap:.0}",
        ran / 1e3,
        stands.len(),
        past(10.),
        past(33.),
        past(100.),
        past(1000.),
        sum / 1e3,
        stands.last().unwrap_or(&0.),
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let number = |i: usize, or: u32| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(or);
    let arm = args.get(1).map_or("idle1", String::as_str).to_owned();
    let (seconds, busy, lists, provoke) = (number(2, 40), number(3, 16), number(4, 8), number(5, 0) == 1);
    let processors = std::thread::available_parallelism().unwrap().get() as u32;
    let mut world = World::new();
    if let Some(file) = args.get(7) {
        if arm == "store" {
            world.store(number(6, 3000), file);
            println!("stored {} in {file}", number(6, 3000));
            return;
        }
        world.open(file);
    }
    let world = world;
    let six: ID3D12Device6 = world.device.cast().unwrap();
    if arm == "stopped" {
        unsafe {
            six.SetBackgroundProcessingMode(
                D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_BACKGROUND_WORK,
                D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
                None,
                None,
            )
        }
        .unwrap();
    }
    let count = number(6, 3000);
    let pipelines: Vec<OnceLock<(bool, ID3D12PipelineState)>> = (0..count).map(|_| OnceLock::new()).collect();
    let next = AtomicU32::new(0);
    std::thread::scope(|s| {
        s.spawn(|| watch(&arm, processors));
        // Made all through the run, and bound by every list from then on:
        // the driver starts on a pipeline again soon after it is made.
        for _ in 0..3 {
            s.spawn(|| {
                while !STOP.load(Relaxed) {
                    let n = next.fetch_add(1, Relaxed);
                    let Some(place) = pipelines.get(n as usize) else { return };
                    _ = place.set(world.make(n, false));
                }
            });
        }
        for _ in 0..busy {
            s.spawn(|| {
                while !STOP.load(Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        for me in 0..lists {
            let (world, pipelines) = (&world, &pipelines);
            s.spawn(move || world.record(me, pipelines));
        }
        // Pipelines that come and go beside the others, as in a run.
        s.spawn(|| {
            let mut n = 0;
            let mut held = std::collections::VecDeque::new();
            while !STOP.load(Relaxed) {
                // Twins of pipelines just made, released while the driver may
                // be at the shaders they share with the one that stays.
                let newest = next.load(Relaxed).min(count);
                held.push_back(world.make(newest.saturating_sub(4 + n % 40), true));
                if held.len() > 12 {
                    drop(held.pop_front());
                    DROPPED.fetch_add(1, Relaxed);
                }
                n += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let end = Instant::now() + Duration::from_secs(seconds.into());
        while Instant::now() < end {
            if provoke {
                let mut more = windows::core::BOOL(0);
                let set = |action, more| unsafe {
                    six.SetBackgroundProcessingMode(D3D12_BACKGROUND_PROCESSING_MODE_ALLOW_INTRUSIVE_MEASUREMENTS, action, None, more)
                };
                set(D3D12_MEASUREMENTS_ACTION_COMMIT_RESULTS, Some(&mut more)).unwrap();
            }
            if arm == "discard" {
                unsafe {
                    six.SetBackgroundProcessingMode(
                        D3D12_BACKGROUND_PROCESSING_MODE_ALLOWED,
                        D3D12_MEASUREMENTS_ACTION_DISCARD_PREVIOUS,
                        None,
                        None,
                    )
                }
                .unwrap();
            }
            let pause = Duration::from_millis(if arm == "discard" { 50 } else { 2000 });
            std::thread::sleep(pause.min(end.saturating_duration_since(Instant::now())));
        }
        STOP.store(true, Relaxed);
    });
    let gone = unsafe { world.device.GetDeviceRemovedReason() };
    println!(
        "arm {arm} busy {busy} lists {lists} provoke {} s {seconds} made {} frames {} binds {} dropped {} device {} {}",
        u8::from(provoke),
        MADE.load(Relaxed),
        FRAMES.load(Relaxed),
        BINDS.load(Relaxed),
        DROPPED.load(Relaxed),
        if gone.is_ok() { "ok" } else { "LOST" },
        LINE.lock().unwrap()
    );
    // As a run of the title does: the process ends, the device is not
    // released (that waits for the runtime's threads).
    unsafe { TerminateProcess(GetCurrentProcess(), 0).unwrap() };
}
