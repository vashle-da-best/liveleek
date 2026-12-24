use std::fs;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    CloseHandle as WinCloseHandle, D3D12_ERROR_ADAPTER_NOT_FOUND,
    D3D12_ERROR_DRIVER_VERSION_MISMATCH, D3D12_ERROR_INVALID_REDIST, E_ABORT, E_INVALIDARG,
    WAIT_OBJECT_0,
};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter3, IDXGIFactory6,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, s};

use super::*;
use crate::host;
use crate::pipeline::blobs::{
    self, Found, LibraryLoad, Scope, Store, WindowsIdentity, cached_blob, name as blob_name,
    parse_hex_key_16, path_of, pipeline_in, write_with_index,
};

#[path = "keeping.rs"]
mod keeping;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NONCE: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = NONCE.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "larp-plib-{tag}-{}-{stamp}-{seq}",
                std::process::id()
            ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn header_and_index_encode_decode_roundtrip() {
    let d3d_blob = b"synthetic serialized D3D12 pipeline library payload";
    let k1 = [0x11; 16];
    let k2 = [0x02; 16];
    let w1 = [0xAA; 16];
    let w2 = [0x55; 16];
    let stamp = [0x7C; 32];

    // Unsorted with duplicates: encoder must sort and deduplicate deterministically.
    let encoded = encode_library(d3d_blob, &[k1, k2, k1], &[w1, w2, w1], Some(stamp));
    assert_eq!(&encoded[..8], b"VICPLIB1");
    assert_eq!(
        u64::from_le_bytes(encoded[8..16].try_into().unwrap()),
        d3d_blob.len() as u64
    );
    assert_eq!(u32::from_le_bytes(encoded[32..36].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(encoded[36..40].try_into().unwrap()), 2);
    assert_eq!(&encoded[40..72], &stamp);
    assert!(
        encoded[88..128].iter().all(|&b| b == 0),
        "40 reserved header bytes must be zero"
    );
    assert_eq!(encoded.len(), HEADER_SIZE + d3d_blob.len() + 4 * 16);

    let decoded = decode_library(&encoded).expect("valid VICPLIB1 must decode");
    assert_eq!(decoded.header.d3d_blob_len, d3d_blob.len() as u64);
    assert_eq!(decoded.header.stored_count, 2);
    assert_eq!(decoded.header.warm_count, 2);
    assert_eq!(decoded.header.warm_stamp, stamp);
    assert_eq!(decoded.d3d_blob, d3d_blob);
    assert_eq!(decoded.stored_names, vec![k2, k1]);
    assert_eq!(decoded.warm_keys, vec![w2, w1]);

    // When warm_stamp is None (e.g. translator_stamp unavailable), warm_keys are omitted.
    let no_stamp = encode_library(d3d_blob, &[k1], &[w1, w2], None);
    let decoded_none = decode_library(&no_stamp).expect("valid VICPLIB1 without warm_stamp");
    assert_eq!(decoded_none.header.warm_stamp, [0u8; 32]);
    assert_eq!(decoded_none.header.warm_count, 0);
    assert!(decoded_none.warm_keys.is_empty());
    assert_eq!(decoded_none.stored_names, vec![k1]);

    // Verify UTF-16 hex conversion and switch/error helpers.
    let id = parse_hex_key_16("0123456789abcdefdeadbeefcafef00d").unwrap();
    let utf16 = hex_utf16(&id);
    assert_eq!(utf16[32], 0);
    assert_eq!(
        String::from_utf16(&utf16[..32]).unwrap(),
        "0123456789abcdefdeadbeefcafef00d"
    );

    assert!(library_switch(None));
    assert!(library_switch(Some("1")));
    assert!(library_switch(Some("")));
    assert!(!library_switch(Some("0")));
    assert!(!library_switch(Some(" 0 ")));
    assert!(!library_switch(Some("off")));
    assert!(!library_switch(Some("OFF")));

    assert_eq!(
        describe_open_error(D3D12_ERROR_DRIVER_VERSION_MISMATCH),
        "D3D12_ERROR_DRIVER_VERSION_MISMATCH"
    );
    assert_eq!(
        describe_open_error(D3D12_ERROR_ADAPTER_NOT_FOUND),
        "D3D12_ERROR_ADAPTER_NOT_FOUND"
    );
    assert_eq!(
        describe_open_error(D3D12_ERROR_INVALID_REDIST),
        "D3D12_ERROR_INVALID_REDIST"
    );
    assert_eq!(describe_open_error(E_INVALIDARG), "E_INVALIDARG");
}

#[test]
fn corruption_and_truncation_fail_open() {
    let valid = encode_library(
        b"d3d12 serialized bytes",
        &[[0x10; 16], [0x20; 16]],
        &[[0x30; 16]],
        Some([0x44; 32]),
    );

    // Shorter than 128-byte header.
    assert!(decode_library(&[]).is_err());
    assert!(decode_library(&valid[..HEADER_SIZE - 1]).is_err());

    // Magic mismatch.
    let mut bad_magic = valid.clone();
    bad_magic[7] = b'2';
    assert_eq!(decode_library(&bad_magic).err(), Some("magic mismatch"));

    // Non-zero reserved byte.
    let mut bad_reserved = valid.clone();
    bad_reserved[100] = 1;
    assert_eq!(
        decode_library(&bad_reserved).err(),
        Some("non-zero reserved header bytes")
    );

    // Truncated payload and trailing bytes.
    assert_eq!(
        decode_library(&valid[..valid.len() - 1]).err(),
        Some("truncated pipeline library payload")
    );
    let mut trailing = valid.clone();
    trailing.push(0);
    assert_eq!(
        decode_library(&trailing).err(),
        Some("unexpected trailing bytes in pipeline library")
    );

    // Huge d3d_blob_len overflow / truncation.
    let mut huge_len = valid.clone();
    huge_len[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(decode_library(&huge_len).is_err());

    // Bit-flip in d3d_blob triggers BLAKE3-128 mismatch.
    let mut bad_blob = valid.clone();
    bad_blob[HEADER_SIZE] ^= 0x01;
    assert_eq!(
        decode_library(&bad_blob).err(),
        Some("d3d_blob BLAKE3-128 checksum mismatch")
    );

    // Bit-flip in stored_names or warm_keys triggers index BLAKE3-128 mismatch.
    let mut bad_index = valid.clone();
    *bad_index.last_mut().unwrap() ^= 0x80;
    assert_eq!(
        decode_library(&bad_index).err(),
        Some("index BLAKE3-128 checksum mismatch")
    );

    // On-disk corrupt / truncated graphics.plib must fail open without panicking.
    let scratch = Scratch::new("corrupt");
    let scoped = scratch.0.join("scoped");
    fs::create_dir_all(&scoped).unwrap();
    fs::write(scoped.join(GRAPHICS_FILE), &bad_blob).unwrap();

    let backend = LibraryBackend::new(Some(scoped.clone()), Some(Some([0x44; 32])));
    assert!(!backend.warm_graphics_on_disk(&[0x30; 16]));
    assert!(!backend.graphics.has_stored(&[0x10; 16]));
    drop(backend);

    // Truncated 10-byte file (< 128-byte header) also fails open cleanly.
    fs::write(scoped.join(GRAPHICS_FILE), b"short").unwrap();
    let backend_short = LibraryBackend::new(Some(scoped), Some(Some([0x44; 32])));
    assert!(!backend_short.warm_graphics_on_disk(&[0x30; 16]));
}

#[test]
fn warm_stamp_invalidation_clears_warm_keys_and_preserves_stored_names() {
    let base_host = HostStamp {
        mesh_shaders: true,
        depth_bounds: true,
        is_amd: false,
    };
    let tr_a = [0x11; 32];
    let tr_b = [0x22; 32];
    let rep_a = [0x33; 32];
    let rep_b = [0x44; 32];

    // translator_stamp() == None disables warm_stamp completely.
    assert_eq!(
        compute_warm_stamp(None, rep_a, base_host, "", false, ""),
        None
    );

    let s_base = compute_warm_stamp(Some(tr_a), rep_a, base_host, "", false, "").unwrap();

    // Every input component must alter warm_stamp.
    assert_ne!(
        s_base,
        compute_warm_stamp(Some(tr_b), rep_a, base_host, "", false, "").unwrap()
    );
    assert_ne!(
        s_base,
        compute_warm_stamp(Some(tr_a), rep_b, base_host, "", false, "").unwrap()
    );
    assert_ne!(
        s_base,
        compute_warm_stamp(
            Some(tr_a),
            rep_a,
            HostStamp {
                mesh_shaders: false,
                ..base_host
            },
            "",
            false,
            "",
        )
        .unwrap()
    );
    assert_ne!(
        s_base,
        compute_warm_stamp(
            Some(tr_a),
            rep_a,
            HostStamp {
                depth_bounds: false,
                ..base_host
            },
            "",
            false,
            "",
        )
        .unwrap()
    );
    assert_ne!(
        s_base,
        compute_warm_stamp(
            Some(tr_a),
            rep_a,
            HostStamp {
                is_amd: true,
                ..base_host
            },
            "",
            false,
            "",
        )
        .unwrap()
    );
    assert_ne!(
        s_base,
        compute_warm_stamp(Some(tr_a), rep_a, base_host, "0123456789abcdef", false, "").unwrap()
    );
    assert_ne!(
        s_base,
        compute_warm_stamp(Some(tr_a), rep_a, base_host, "", true, "").unwrap()
    );
    assert_ne!(
        s_base,
        compute_warm_stamp(Some(tr_a), rep_a, base_host, "", false, "fedcba9876543210").unwrap()
    );
    // What gives pipelines blobs of other names, each its own stamp; the defaults leave it as it was.
    let mut seen = vec![tr_a];
    for (name, _) in NAMED_BY {
        assert_eq!(stamp_with(name, tr_a, false), tr_a);
        let changed = stamp_with(name, tr_a, true);
        assert!(!seen.contains(&changed), "{name}");
        assert_ne!(s_base, compute_warm_stamp(Some(changed), rep_a, base_host, "", false, "").unwrap());
        seen.push(changed);
    }
    // Normalization makes hash lists case- and order-insensitive.
    assert_eq!(
        compute_warm_stamp(
            Some(tr_a),
            rep_a,
            base_host,
            "FEDCBA9876543210, 0123456789abcdef",
            false,
            "",
        ),
        compute_warm_stamp(
            Some(tr_a),
            rep_a,
            base_host,
            "0123456789abcdef,fedcba9876543210",
            false,
            "",
        )
    );

    // Persist a graphics.plib with s_base, stored_names, and warm_keys.
    let scratch = Scratch::new("warm-stamp");
    let scoped = scratch.0.join("scoped");
    fs::create_dir_all(&scoped).unwrap();
    let stored_a = [0xA1; 16];
    let stored_b = [0xB2; 16];
    let warm_a = [0xC3; 16];
    let warm_b = [0xD4; 16];
    let bytes = encode_library(
        b"mock d3d library payload",
        &[stored_a, stored_b],
        &[warm_a, warm_b],
        Some(s_base),
    );
    fs::write(scoped.join(GRAPHICS_FILE), &bytes).unwrap();

    // Matching warm_stamp: both warm_keys and stored_names are populated.
    let matching = LibraryBackend::new(Some(scoped.clone()), Some(Some(s_base)));
    assert!(matching.warm_graphics_on_disk(&warm_a));
    assert!(matching.warm_graphics_on_disk(&warm_b));
    assert!(!matching.warm_graphics_on_disk(&[0xEE; 16]));
    assert!(matching.graphics.has_stored(&stored_a));
    assert!(matching.graphics.has_stored(&stored_b));
    drop(matching);

    // Changed warm_stamp: warm_keys starts empty while stored_names stays active!
    let s_changed = compute_warm_stamp(Some(tr_b), rep_a, base_host, "", false, "").unwrap();
    let mismatched = LibraryBackend::new(Some(scoped.clone()), Some(Some(s_changed)));
    assert!(!mismatched.warm_graphics_on_disk(&warm_a));
    assert!(!mismatched.warm_graphics_on_disk(&warm_b));
    assert!(
        mismatched.graphics.has_stored(&stored_a),
        "stored_names must survive warm_stamp invalidation"
    );
    assert!(mismatched.graphics.has_stored(&stored_b));
    drop(mismatched);

    // Disabled warm_stamp (None): warm_keys starts empty while stored_names stays active.
    let disabled_stamp = LibraryBackend::new(Some(scoped), Some(None));
    assert!(!disabled_stamp.warm_graphics_on_disk(&warm_a));
    assert!(disabled_stamp.graphics.has_stored(&stored_a));
}

#[test]
fn atomic_swap_preserves_mapped_views_and_cleans_up() {
    let scratch = Scratch::new("atomic-swap");
    let scoped = scratch.0.join("scoped");
    let domain = Domain::new("graphics", GRAPHICS_FILE, Some(scoped.clone()), true, None);

    let v1 = encode_library(b"version-1-payload", &[[0x01; 16]], &[], Some([0x11; 32]));
    let v2 = encode_library(
        b"version-2-longer-payload",
        &[[0x01; 16], [0x02; 16]],
        &[[0xAA; 16]],
        Some([0x11; 32]),
    );
    let v3 = encode_library(
        b"version-3-final-payload-bytes",
        &[[0x01; 16], [0x02; 16], [0x03; 16]],
        &[[0xAA; 16], [0xBB; 16]],
        Some([0x11; 32]),
    );

    domain.write_atomic(&scoped, |file| file.write_all(&v1)).unwrap();
    let plib_path = scoped.join(GRAPHICS_FILE);
    assert!(plib_path.is_file());
    let failed: io::Result<()> = domain.write_atomic(&scoped, |file| {
        let mut mapped = WritableBlob::new(file.get_ref(), 1024)?;
        mapped.bytes_mut().fill(7);
        Err(io::Error::other("injected write failure"))
    });
    assert_eq!(failed.unwrap_err().to_string(), "injected write failure");
    assert_eq!(fs::read(&plib_path).unwrap(), v1);

    // Map v1 with FILE_SHARE_DELETE + CreateFileMappingW + MapViewOfFile, then
    // perform TWO consecutive atomic swaps while v1 remains mapped!
    let mapped_v1 = MappedFile::open(&plib_path).unwrap();
    assert_eq!(mapped_v1.as_slice(), v1.as_slice());
    assert_eq!(
        (mapped_v1.as_slice().as_ptr() as usize + HEADER_SIZE) % 128,
        0,
        "d3d_blob at offset 128 inside MapViewOfFile must be 128-byte aligned"
    );

    domain.write_atomic(&scoped, |file| file.write_all(&v2)).unwrap();
    domain.write_atomic(&scoped, |file| file.write_all(&v3)).unwrap();

    // Old mapping still sees intact v1 bytes; new mapping sees intact v3 bytes.
    assert_eq!(mapped_v1.as_slice(), v1.as_slice());
    let mapped_v3 = MappedFile::open(&plib_path).unwrap();
    assert_eq!(mapped_v3.as_slice(), v3.as_slice());
    drop(mapped_v3);
    drop(mapped_v1);
    drop(domain);

    // After mappings and domain drop, only `graphics.plib` remains (no .tmp or .old).
    let remaining: Vec<String> = fs::read_dir(&scoped)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(remaining, vec![GRAPHICS_FILE.to_owned()]);
}

#[test]
fn windows_identity_none_never_touches_disk_and_store_index_skips_unindexed_io() {
    let scratch = Scratch::new("no-identity");
    let untouched = scratch.0.join("must-not-be-created");

    // Scope::NativeWindows(None) + LibraryBackend::new(None, ...) must never touch disk.
    let store_none = Store::new(&untouched, Scope::NativeWindows(None), 0);
    let lib_none = LibraryBackend::new(None, Some(Some([0x99; 32])));
    assert!(!lib_none.warm_graphics_on_disk(&[0x11; 16]));
    lib_none.flush();
    assert!(!store_none.on_disk("0123456789abcdef0123456789abcdef"));
    assert!(
        !untouched.exists(),
        "WindowsIdentity=None must never create directories or files"
    );

    // Store::new on a non-existent scoped directory must NOT create directories either.
    let identity = WindowsIdentity {
        adapter: [0x5A; 32],
        driver: 0x0001_0002_0003_0004,
        pix: false,
    };
    let cold_root = scratch.0.join("cold-root");
    let cold_store = Store::new(&cold_root, Scope::NativeWindows(Some(identity)), 0);
    assert!(
        !cold_root.exists(),
        "Store::new scan must not create missing cache directories"
    );
    let key_a = "0a112233445566778899aabbccddeeff";
    let key_b = "fb112233445566778899aabbccddeeff";
    assert!(!cold_store.on_disk(key_a));
    assert!(matches!(blobs::read(&cold_store, key_a), Found::Absent));

    // Write key_a updating known_on_disk, and create an unindexed file after Store::new
    // plus noise files/dirs (`zz`, short file) to verify Store::new & known_on_disk behavior.
    let entries_dir = cold_store.entries.as_ref().unwrap().clone();
    write_with_index(
        &entries_dir,
        key_a,
        b"driver blob payload A",
        false,
        None,
    );
    // `cold_store` still has empty `known_on_disk`, so it skips fs::metadata / fs::read!
    assert!(
        !cold_store.on_disk(key_a),
        "empty known_on_disk must short-circuit without hitting fs::metadata"
    );
    assert!(matches!(blobs::read(&cold_store, key_a), Found::Absent));

    // Add noise: invalid hex dir `zz`, uppercase dir, and a truncated <= HEADER file for key_b.
    fs::create_dir_all(entries_dir.join("zz")).unwrap();
    fs::write(entries_dir.join("zz").join(&key_b[2..]), vec![0u8; 64]).unwrap();
    let b_path = path_of(&entries_dir, key_b);
    fs::create_dir_all(b_path.parent().unwrap()).unwrap();
    fs::write(&b_path, vec![0u8; 32]).unwrap(); // == HEADER (not > HEADER)

    // Fresh Store::new scans 00..ff and indexes only key_a (len > HEADER).
    let scanned = Store::new(&cold_root, Scope::NativeWindows(Some(identity)), 0);
    assert!(scanned.on_disk(key_a));
    assert!(
        matches!(blobs::read(&scanned, key_a), Found::Blob(ref b) if &**b == b"driver blob payload A")
    );
    assert!(!scanned.on_disk(key_b));
}

const CS_SOURCE: &str = "
RWByteAddressBuffer output : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    output.Store(4 * id.x, 5 * id.x + 7);
}
";

const VS_SOURCE: &str = "
float4 main(uint vid : SV_VertexID) : SV_Position {
    float x = (vid & 1) ? 1.0 : -1.0;
    float y = (vid & 2) ? 1.0 : -1.0;
    return float4(x, y, 0.0, 1.0);
}
";

const PS_SOURCE: &str = "
float4 main() : SV_Target0 {
    return float4(0.25, 0.5, 0.75, 1.0);
}
";

const WORDS: usize = 64;
const BYTES: u64 = size_of::<[u32; WORDS]>() as u64;

fn select_high_perf_hardware_device() -> (ID3D12Device, WindowsIdentity) {
    assert!(!host::on_wine(), "this test requires native Windows");
    // SAFETY: enumerates adapters by HIGH_PERFORMANCE preference and creates a D3D12 device.
    unsafe {
        let factory: IDXGIFactory6 =
            CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("CreateDXGIFactory2");
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapterByGpuPreference::<IDXGIAdapter3>(
            idx,
            DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
        ) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).is_ok()
                && let Some(device) = device
                && let Some(identity) = host::windows_pipeline_identity(&adapter, false)
            {
                let name = String::from_utf16_lossy(&desc.Description);
                eprintln!(
                    "Selected HIGH_PERFORMANCE D3D12 adapter: {} (driver {:016x})",
                    name.trim_end_matches('\0'),
                    identity.driver
                );
                return (device, identity);
            }
        }
    }
    panic!("no native Windows D3D12 hardware adapter with persistent identity found");
}

fn make_buffer(
    device: &ID3D12Device,
    heap_type: D3D12_HEAP_TYPE,
    flags: D3D12_RESOURCE_FLAGS,
    initial_state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: BYTES,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: heap_type,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let mut resource = None;
    // SAFETY: valid buffer description and out-pointer.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                initial_state,
                None,
                &mut resource,
            )
            .unwrap();
    }
    resource.unwrap()
}

fn dispatch_and_readback(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    pso: &ID3D12PipelineState,
) -> [u32; WORDS] {
    let output = make_buffer(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    );
    let readback = make_buffer(
        device,
        D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let list_type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    // SAFETY: resources, queue, list, and PSO outlive fence completion.
    unsafe {
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: list_type,
                ..Default::default()
            })
            .unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(list_type).unwrap();
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, list_type, &allocator, pso)
            .unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        list.SetComputeRootSignature(root);
        list.SetComputeRootUnorderedAccessView(0, output.GetGPUVirtualAddress());
        list.Dispatch(1, 1, 1);
        list.ResourceBarrier(&[host::transition(
            &output,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.CopyBufferRegion(&readback, 0, &output, 0, BYTES);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        let waited = WaitForSingleObject(event, 10_000);
        WinCloseHandle(event).unwrap();
        assert_eq!(waited, WAIT_OBJECT_0);
        device.GetDeviceRemovedReason().unwrap();

        let mut mapped = std::ptr::null_mut();
        readback
            .Map(
                0,
                Some(&D3D12_RANGE {
                    Begin: 0,
                    End: BYTES as usize,
                }),
                Some(&mut mapped),
            )
            .unwrap();
        let words = mapped.cast::<[u32; WORDS]>().read_unaligned();
        readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        words
    }
}

fn default_graphics_desc(
    root: &ID3D12RootSignature,
    vs: &[u8],
    ps: &[u8],
) -> D3D12_GRAPHICS_PIPELINE_STATE_DESC {
    let mut rtv_formats = [DXGI_FORMAT_UNKNOWN; 8];
    rtv_formats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
        SrcBlend: D3D12_BLEND_ONE,
        DestBlend: D3D12_BLEND_ZERO,
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: D3D12_BLEND_ONE,
        DestBlendAlpha: D3D12_BLEND_ZERO,
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        LogicOp: D3D12_LOGIC_OP_NOOP,
        RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        ..Default::default()
    };
    D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: borrowed raw COM interface pointer; `ManuallyDrop` never releases it.
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        VS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: vs.as_ptr().cast(),
            BytecodeLength: vs.len(),
        },
        PS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: ps.as_ptr().cast(),
            BytecodeLength: ps.len(),
        },
        BlendState: blend,
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        },
        DepthStencilState: D3D12_DEPTH_STENCIL_DESC::default(),
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        RTVFormats: rtv_formats,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    }
}

#[repr(C, align(8))]
struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);

#[repr(C)]
struct GraphicsStream {
    root: Sub<*mut core::ffi::c_void>,
    vs: Sub<D3D12_SHADER_BYTECODE>,
    ps: Sub<D3D12_SHADER_BYTECODE>,
    blend: Sub<D3D12_BLEND_DESC>,
    mask: Sub<u32>,
    raster: Sub<D3D12_RASTERIZER_DESC>,
    targets: Sub<D3D12_RT_FORMAT_ARRAY>,
    samples: Sub<DXGI_SAMPLE_DESC>,
    topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
}

fn make_graphics_stream(root: &ID3D12RootSignature, vs: &[u8], ps: &[u8]) -> GraphicsStream {
    let gfx = default_graphics_desc(root, vs, ps);
    GraphicsStream {
        root: Sub(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
            root.as_raw(),
        ),
        vs: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, gfx.VS),
        ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, gfx.PS),
        blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, gfx.BlendState),
        mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, u32::MAX),
        raster: Sub(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER,
            gfx.RasterizerState,
        ),
        targets: Sub(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS,
            D3D12_RT_FORMAT_ARRAY {
                RTFormats: gfx.RTVFormats,
                NumRenderTargets: 1,
            },
        ),
        samples: Sub(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC,
            gfx.SampleDesc,
        ),
        topology: Sub(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
            D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        ),
    }
}

#[test]
#[ignore = "requires a native Windows D3D12 hardware adapter with persistent identity"]
fn native_windows_pipeline_library_roundtrip_migration_and_concurrency() {
    let (device, identity) = select_high_perf_hardware_device();
    let device2: ID3D12Device2 = device.cast().expect("ID3D12Device2 required for stream PSO");

    let compute_root = host::root_signature_from_params(
        &device,
        &[host::root_param_descriptor(
            D3D12_ROOT_PARAMETER_TYPE_UAV,
            0,
        )],
    )
    .unwrap();
    let graphics_root = host::root_signature_from_params(&device, &[]).unwrap();

    let cs_code = host::compile(CS_SOURCE, s!("main"), s!("cs_5_1")).unwrap();
    let vs_code = host::compile(VS_SOURCE, s!("main"), s!("vs_5_1")).unwrap();
    let ps_code = host::compile(PS_SOURCE, s!("main"), s!("ps_5_1")).unwrap();
    let expected_words: [u32; WORDS] = std::array::from_fn(|i| 5 * i as u32 + 7);

    let compute_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        // SAFETY: `compute_root` outlives `compute_desc`; `ManuallyDrop` never releases it.
        pRootSignature: unsafe { std::mem::transmute_copy(&compute_root) },
        CS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: cs_code.as_ptr().cast(),
            BytecodeLength: cs_code.len(),
        },
        ..Default::default()
    };
    let gfx_desc = default_graphics_desc(&graphics_root, &vs_code, &ps_code);

    let cs_name = blob_name("compute", b"u0", &[&cs_code], "");
    let cs_id = parse_hex_key_16(&cs_name).unwrap();
    let gfx_name = blob_name("graphics", b"empty", &[&vs_code, &ps_code], "rtv0=r8g8b8a8");
    let gfx_id = parse_hex_key_16(&gfx_name).unwrap();
    let stream_name = blob_name("stream", b"empty", &[&vs_code, &ps_code], "stream-rtv0");
    let stream_id = parse_hex_key_16(&stream_name).unwrap();
    let warm_gfx_key = [0xAA; 16];
    let warm_stream_key = [0xBB; 16];
    let stamp = [0x5E; 32];

    // -------------------------------------------------------------------------
    // 1. Cold StorePipeline + Serialize + mmap reload for Compute, Graphics, Stream
    // -------------------------------------------------------------------------
    let scratch = Scratch::new("hw-roundtrip");
    let scoped = blobs::native_windows_dir(&scratch.0, identity);

    {
        let backend = LibraryBackend::new(Some(scoped.clone()), Some(Some(stamp)));

        let cs_out = execute_with_library(
            &backend,
            cs_id,
            &cs_name,
            "compute",
            &LibraryLoad::Compute(&device, &compute_desc),
            false,
            None,
            || Found::Absent,
            |cached| {
                assert!(cached.is_none());
                // SAFETY: `compute_desc` references live root sig and bytecode.
                unsafe { device.CreateComputePipelineState(&compute_desc) }
            },
        )
        .unwrap();
        let cs_pso = match cs_out {
            LibraryOutcome::Compiled { pso, .. } => pso,
            _ => panic!("expected cold compute compile"),
        };
        assert_eq!(
            dispatch_and_readback(&device, &compute_root, &cs_pso),
            expected_words
        );

        let gfx_out = execute_with_library(
            &backend,
            gfx_id,
            &gfx_name,
            "graphics",
            &LibraryLoad::Graphics(&device, &gfx_desc),
            false,
            Some(warm_gfx_key),
            || Found::Absent,
            |cached| {
                assert!(cached.is_none());
                // SAFETY: `gfx_desc` references live root sig and bytecode.
                unsafe { device.CreateGraphicsPipelineState(&gfx_desc) }
            },
        )
        .unwrap();
        assert!(matches!(gfx_out, LibraryOutcome::Compiled { .. }));

        let mut stream = make_graphics_stream(&graphics_root, &vs_code, &ps_code);
        let stream_desc = D3D12_PIPELINE_STATE_STREAM_DESC {
            SizeInBytes: size_of::<GraphicsStream>(),
            pPipelineStateSubobjectStream: std::ptr::from_mut(&mut stream).cast(),
        };
        let stream_out = execute_with_library(
            &backend,
            stream_id,
            &stream_name,
            "mesh",
            &LibraryLoad::Stream(&device, stream_desc),
            false,
            Some(warm_stream_key),
            || Found::Absent,
            |cached| {
                assert!(cached.is_none());
                // SAFETY: `stream` holds valid subobjects for the duration of the call.
                unsafe { device2.CreatePipelineState(&stream_desc) }
            },
        )
        .unwrap();
        assert!(matches!(stream_out, LibraryOutcome::Compiled { .. }));

        assert!(backend.any_dirty());
        backend.compute.flush();
        // Force the file-backed fallback before reopening the library and
        // validating its bytes, warm keys, and native cached PSO reads.
        backend.graphics.flush_with_headroom(|| Some(0));
        assert!(!backend.any_dirty());
    }

    let compute_plib = scoped.join(COMPUTE_FILE);
    let graphics_plib = scoped.join(GRAPHICS_FILE);
    assert!(compute_plib.is_file() && graphics_plib.is_file());
    let bytes_c = fs::read(&compute_plib).unwrap();
    let bytes_g = fs::read(&graphics_plib).unwrap();
    let dec_c = decode_library(&bytes_c).unwrap();
    let dec_g = decode_library(&bytes_g).unwrap();
    assert_eq!(dec_c.header.stored_count, 1);
    assert_eq!(dec_g.header.stored_count, 2);
    assert_eq!(dec_g.header.warm_count, 2);

    // Reload from memory-mapped `.plib`: create closures must NOT be invoked!
    {
        let warm_backend = LibraryBackend::new(Some(scoped.clone()), Some(Some(stamp)));
        assert!(warm_backend.warm_graphics_on_disk(&warm_gfx_key));
        assert!(warm_backend.warm_graphics_on_disk(&warm_stream_key));

        // Warming pass skips already-stored graphics PSO without touching D3D12 create.
        let skipped = execute_with_library(
            &warm_backend,
            gfx_id,
            &gfx_name,
            "graphics",
            &LibraryLoad::Graphics(&device, &gfx_desc),
            true,
            Some(warm_gfx_key),
            || Found::Absent,
            |_| panic!("warming hit must skip creation"),
        )
        .unwrap();
        assert!(matches!(skipped, LibraryOutcome::PassedOver));

        let cs_reloaded = execute_with_library(
            &warm_backend,
            cs_id,
            &cs_name,
            "compute",
            &LibraryLoad::Compute(&device, &compute_desc),
            false,
            None,
            || Found::Absent,
            |_| panic!("compute PSO must load from compute.plib without compiling"),
        )
        .unwrap();
        let cs_pso = match cs_reloaded {
            LibraryOutcome::LoadedFromLibrary { pso, .. } => pso,
            _ => panic!("expected LoadedFromLibrary for compute"),
        };
        assert_eq!(
            dispatch_and_readback(&device, &compute_root, &cs_pso),
            expected_words
        );

        let gfx_reloaded = execute_with_library(
            &warm_backend,
            gfx_id,
            &gfx_name,
            "graphics",
            &LibraryLoad::Graphics(&device, &gfx_desc),
            false,
            Some(warm_gfx_key),
            || Found::Absent,
            |_| panic!("graphics PSO must load from graphics.plib without compiling"),
        )
        .unwrap();
        assert!(matches!(
            gfx_reloaded,
            LibraryOutcome::LoadedFromLibrary { .. }
        ));

        let mut stream = make_graphics_stream(&graphics_root, &vs_code, &ps_code);
        let stream_desc = D3D12_PIPELINE_STATE_STREAM_DESC {
            SizeInBytes: size_of::<GraphicsStream>(),
            pPipelineStateSubobjectStream: std::ptr::from_mut(&mut stream).cast(),
        };
        let stream_reloaded = execute_with_library(
            &warm_backend,
            stream_id,
            &stream_name,
            "mesh",
            &LibraryLoad::Stream(&device, stream_desc),
            false,
            Some(warm_stream_key),
            || Found::Absent,
            |_| panic!("stream PSO must load via ID3D12PipelineLibrary1::LoadPipeline"),
        )
        .unwrap();
        assert!(matches!(
            stream_reloaded,
            LibraryOutcome::LoadedFromLibrary { .. }
        ));
    }

    // -------------------------------------------------------------------------
    // 2. D3D12_ERROR_DRIVER_VERSION_MISMATCH / E_INVALIDARG & BLAKE3 corrupt rebuild
    // -------------------------------------------------------------------------
    {
        // Tamper the D3D12 driver/version header inside d3d_blob while keeping a
        // valid VICPLIB1 BLAKE3-128 header so D3D12's CreatePipelineLibrary rejects it.
        let orig = fs::read(&compute_plib).unwrap();
        let dec = decode_library(&orig).unwrap();
        let mut tampered_d3d = dec.d3d_blob.to_vec();
        for b in tampered_d3d.iter_mut().take(64) {
            *b ^= 0xFF;
        }
        let reencoded = encode_library(
            &tampered_d3d,
            &dec.stored_names,
            &dec.warm_keys,
            Some(stamp),
        );
        fs::write(&compute_plib, reencoded).unwrap();

        // Also corrupt graphics.plib's raw payload so BLAKE3-128 fails pre-D3D12.
        let mut corrupt_gfx = fs::read(&graphics_plib).unwrap();
        corrupt_gfx[HEADER_SIZE] ^= 0x55;
        fs::write(&graphics_plib, corrupt_gfx).unwrap();

        let rebuilt = LibraryBackend::new(Some(scoped.clone()), Some(Some(stamp)));
        assert!(!rebuilt.warm_graphics_on_disk(&warm_gfx_key));

        let cs_rebuilt = execute_with_library(
            &rebuilt,
            cs_id,
            &cs_name,
            "compute",
            &LibraryLoad::Compute(&device, &compute_desc),
            false,
            None,
            || Found::Absent,
            |_| unsafe { device.CreateComputePipelineState(&compute_desc) },
        )
        .unwrap();
        assert!(matches!(cs_rebuilt, LibraryOutcome::Compiled { .. }));

        let gfx_rebuilt = execute_with_library(
            &rebuilt,
            gfx_id,
            &gfx_name,
            "graphics",
            &LibraryLoad::Graphics(&device, &gfx_desc),
            false,
            Some(warm_gfx_key),
            || Found::Absent,
            |_| unsafe { device.CreateGraphicsPipelineState(&gfx_desc) },
        )
        .unwrap();
        assert!(matches!(gfx_rebuilt, LibraryOutcome::Compiled { .. }));
        rebuilt.flush();
    }
    {
        // Verify the rebuilt libraries reload cleanly.
        let verify_rebuilt = LibraryBackend::new(Some(scoped.clone()), Some(Some(stamp)));
        let cs_loaded = execute_with_library(
            &verify_rebuilt,
            cs_id,
            &cs_name,
            "compute",
            &LibraryLoad::Compute(&device, &compute_desc),
            false,
            None,
            || Found::Absent,
            |_| panic!("rebuilt compute.plib must hit"),
        )
        .unwrap();
        assert!(matches!(
            cs_loaded,
            LibraryOutcome::LoadedFromLibrary { .. }
        ));
    }

    // -------------------------------------------------------------------------
    // 3. VICBLOB1 -> .plib migration without recompiling
    // -------------------------------------------------------------------------
    let mig_scratch = Scratch::new("hw-migrate");
    {
        let legacy_store = Store::new(&mig_scratch.0, Scope::NativeWindows(Some(identity)), 0);
        let _pso = pipeline_in(
            Some(&legacy_store),
            &cs_name,
            "compute",
            |cached| {
                assert!(cached.is_none());
                // SAFETY: `compute_desc` references live root sig and bytecode.
                unsafe { device.CreateComputePipelineState(&compute_desc) }
            },
            cached_blob,
        )
        .unwrap();
        blobs::end();
        let legacy_entry = path_of(legacy_store.entries.as_ref().unwrap(), &cs_name);
        assert!(legacy_entry.is_file(), "legacy VICBLOB1 file written");
    }
    let mig_scoped = blobs::native_windows_dir(&mig_scratch.0, identity);
    {
        let legacy_store = Store::new(&mig_scratch.0, Scope::NativeWindows(Some(identity)), 0);
        assert!(legacy_store.on_disk(&cs_name));
        let mig_backend = LibraryBackend::new(Some(mig_scoped.clone()), Some(Some(stamp)));
        let migrated = execute_with_library(
            &mig_backend,
            cs_id,
            &cs_name,
            "compute",
            &LibraryLoad::Compute(&device, &compute_desc),
            false,
            None,
            || blobs::read(&legacy_store, &cs_name),
            |cached| {
                let bytes = cached.expect("migration must supply the existing VICBLOB1 bytes");
                let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: ManuallyDrop::new(Some(compute_root.clone())),
                    CS: compute_desc.CS,
                    CachedPSO: D3D12_CACHED_PIPELINE_STATE {
                        pCachedBlob: bytes.as_ptr().cast(),
                        CachedBlobSizeInBytes: bytes.len(),
                    },
                    ..Default::default()
                };
                // SAFETY: root sig, shader, and cached blob stay live through creation.
                let res = unsafe { device.CreateComputePipelineState(&desc) };
                unsafe { ManuallyDrop::drop(&mut desc.pRootSignature) };
                res
            },
        )
        .unwrap();
        assert!(matches!(migrated, LibraryOutcome::MigratedFromBlob { .. }));
        mig_backend.flush();
    }
    {
        // Now reload from migrated compute.plib with no VICBLOB1 fallback.
        let post_mig = LibraryBackend::new(Some(mig_scoped), Some(Some(stamp)));
        let loaded = execute_with_library(
            &post_mig,
            cs_id,
            &cs_name,
            "compute",
            &LibraryLoad::Compute(&device, &compute_desc),
            false,
            None,
            || Found::Absent,
            |_| panic!("migrated PSO must load directly from compute.plib"),
        )
        .unwrap();
        assert!(matches!(loaded, LibraryOutcome::LoadedFromLibrary { .. }));
    }

    // -------------------------------------------------------------------------
    // 4. Concurrent multi-thread StorePipeline + Serialize
    // -------------------------------------------------------------------------
    let conc_scratch = Scratch::new("hw-concurrent");
    let conc_scoped = blobs::native_windows_dir(&conc_scratch.0, identity);
    const N_SHADERS: usize = 16;
    let variants: Vec<(String, [u8; 16], Vec<u8>)> = (0..N_SHADERS)
        .map(|k| {
            let hlsl = format!(
                "RWByteAddressBuffer output : register(u0);
                 [numthreads(64, 1, 1)]
                 void main(uint3 id : SV_DispatchThreadID) {{
                     output.Store(4 * id.x, {} * id.x + {});
                 }}",
                k + 1,
                k * 3 + 1
            );
            let dxbc = host::compile(&hlsl, s!("main"), s!("cs_5_1")).unwrap();
            let nm = blob_name("compute", b"u0", &[&dxbc], &format!("v{k}"));
            let mut id = parse_hex_key_16(&nm).unwrap();
            // Force pairs of distinct shaders onto the same stripe bucket (id[0]) as well!
            id[0] = (k / 2) as u8;
            let forced_name: String = id.iter().map(|b| format!("{b:02x}")).collect();
            (forced_name, id, dxbc)
        })
        .collect();

    {
        let conc_backend = Arc::new(LibraryBackend::new(
            Some(conc_scoped.clone()),
            Some(Some(stamp)),
        ));
        let completed = Arc::new(AtomicUsize::new(0));

        std::thread::scope(|s| {
            // Flusher thread concurrently serializing and atomically swapping compute.plib.
            let flush_backend = Arc::clone(&conc_backend);
            let flush_done = Arc::clone(&completed);
            s.spawn(move || {
                while flush_done.load(Ordering::Acquire) < 8 {
                    flush_backend.flush();
                    std::thread::yield_now();
                }
            });

            for t in 0..8usize {
                let worker_backend = Arc::clone(&conc_backend);
                let worker_done = Arc::clone(&completed);
                let dev = device.clone();
                let root = compute_root.clone();
                let items = &variants;
                s.spawn(move || {
                    for step in 0..N_SHADERS {
                        let idx = (t * 3 + step) % N_SHADERS;
                        let (ref nm, id, ref dxbc) = items[idx];
                        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                            // SAFETY: `root` outlives `desc`.
                            pRootSignature: unsafe { std::mem::transmute_copy(&root) },
                            CS: D3D12_SHADER_BYTECODE {
                                pShaderBytecode: dxbc.as_ptr().cast(),
                                BytecodeLength: dxbc.len(),
                            },
                            ..Default::default()
                        };
                        let out = execute_with_library(
                            &worker_backend,
                            id,
                            nm,
                            "compute",
                            &LibraryLoad::Compute(&dev, &desc),
                            false,
                            None,
                            || Found::Absent,
                            |_| unsafe { dev.CreateComputePipelineState(&desc) },
                        )
                        .unwrap();
                        assert!(matches!(
                            out,
                            LibraryOutcome::Compiled { .. }
                                | LibraryOutcome::LoadedFromLibrary { .. }
                        ));
                    }
                    worker_done.fetch_add(1, Ordering::Release);
                });
            }
        });
        conc_backend.flush();
    }

    // Reload after concurrent StorePipeline + Serialize: all 16 must hit compute.plib.
    {
        let verify_conc = LibraryBackend::new(Some(conc_scoped), Some(Some(stamp)));
        for (nm, id, dxbc) in &variants {
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                // SAFETY: `compute_root` outlives `desc`.
                pRootSignature: unsafe { std::mem::transmute_copy(&compute_root) },
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: dxbc.as_ptr().cast(),
                    BytecodeLength: dxbc.len(),
                },
                ..Default::default()
            };
            let out = execute_with_library(
                &verify_conc,
                *id,
                nm,
                "compute",
                &LibraryLoad::Compute(&device, &desc),
                false,
                None,
                || Found::Absent,
                |_| panic!("all 16 concurrent compute PSOs must reload from compute.plib"),
            )
            .unwrap();
            assert!(matches!(out, LibraryOutcome::LoadedFromLibrary { .. }));
        }
    }
    let _ = E_ABORT;
    let _ = D3D12_ERROR_ADAPTER_NOT_FOUND;
    let _ = D3D12_ERROR_INVALID_REDIST;
}

#[test]
fn serialization_respects_commit_headroom_and_capacity() {
    let size = 4096;
    assert!(reserve_serialization(size, Some(size as u64)).is_err());
    assert_eq!(
        reserve_serialization(size, Some(512 * 1024 * 1024)).unwrap(),
        vec![0; size]
    );
    assert!(
        reserve_serialization(MAX_RAM_SERIALIZE + 1, Some(64 * 1024 * 1024 * 1024)).is_err(),
        "multi-GB libraries must use the file-backed view instead of double-committing RAM"
    );
    assert!(reserve_serialization(usize::MAX, None).is_err());
}

/// Probe, not a pass or fail test: what a pipeline library keeps alive in
/// the process, and what a library opened from its own serialized bytes
/// costs. `PROBE_N` pipelines (1000 by default), each with a pixel shader of
/// its own.
#[test]
#[ignore = "probe: needs a native Windows D3D12 hardware adapter"]
fn probe_what_a_library_keeps_alive() {
    let (device, _identity) = select_high_perf_hardware_device();
    let device1: ID3D12Device1 = device.cast().unwrap();
    let root = host::root_signature_from_params(&device, &[]).unwrap();
    let vs = host::compile(VS_SOURCE, s!("main"), s!("vs_5_1")).unwrap();
    let n: usize = std::env::var("PROBE_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let mb = |b: u64| b as f64 / 1_048_576.0;
    let settle = || std::thread::sleep(std::time::Duration::from_millis(1500));
    let pixel: Vec<Vec<u8>> = (0..n)
        .map(|i| {
            let mut body = String::new();
            for k in 0..24 {
                body.push_str(&format!(
                    "c = c * float4({}.5, {}.25, {}.125, 1.0) + sin(c.yzxw * {}.0) + sqrt(abs(c.zxyw + {}.0));\n",
                    i + k, i * 3 + k, i * 7 + k, k + 1, i + 2 * k
                ));
            }
            let src = format!(
                "float4 main(float4 p : SV_Position) : SV_Target0 {{\nfloat4 c = p * {}.0;\n{}return c;\n}}\n",
                i + 1,
                body
            );
            host::compile(&src, s!("main"), s!("ps_5_1")).unwrap()
        })
        .collect();
    let make = |i: usize| -> ID3D12PipelineState {
        let desc = default_graphics_desc(&root, &vs, &pixel[i]);
        // SAFETY: the description names a live root signature and bytecode.
        unsafe { device.CreateGraphicsPipelineState(&desc) }.unwrap()
    };
    let name_of = |i: usize| hex_utf16(&(i as u128 + 1).to_le_bytes());

    settle();
    let c0 = host::private_bytes();
    let began = Instant::now();
    for i in 0..n {
        drop(make(i));
    }
    let first_make = began.elapsed();
    settle();
    let c1 = host::private_bytes();
    let began = Instant::now();
    let kept: Vec<ID3D12PipelineState> = (0..n).map(&make).collect();
    let second_make = began.elapsed();
    settle();
    let c2 = host::private_bytes();
    drop(kept);
    settle();
    let c3 = host::private_bytes();

    // SAFETY: an empty slice makes an empty library.
    let lib: ID3D12PipelineLibrary = unsafe { device1.CreatePipelineLibrary(&[]) }.unwrap();
    for i in 0..n {
        let pso = make(i);
        let name = name_of(i);
        // SAFETY: a NUL-terminated name and a live pipeline.
        unsafe { lib.StorePipeline(PCWSTR(name.as_ptr()), &pso) }.unwrap();
    }
    settle();
    let c4 = host::private_bytes();
    // SAFETY: nothing else uses the library.
    let size = unsafe { lib.GetSerializedSize() };
    let mut bytes = vec![0u8; size];
    // SAFETY: the buffer has GetSerializedSize bytes.
    unsafe { lib.Serialize(&mut bytes) }.unwrap();
    settle();
    let c5 = host::private_bytes();
    drop(lib);
    settle();
    let c6 = host::private_bytes();

    let began = Instant::now();
    // SAFETY: `bytes` outlives `lib2`.
    let lib2: ID3D12PipelineLibrary = unsafe { device1.CreatePipelineLibrary(&bytes) }.unwrap();
    let open = began.elapsed();
    settle();
    let c7 = host::private_bytes();
    let began = Instant::now();
    for i in 0..n {
        let desc = default_graphics_desc(&root, &vs, &pixel[i]);
        let name = name_of(i);
        // SAFETY: the name is stored and the description is the one it was made from.
        let pso = unsafe {
            lib2.LoadGraphicsPipeline::<_, ID3D12PipelineState>(PCWSTR(name.as_ptr()), &desc)
        }
        .unwrap();
        drop(pso);
    }
    let load = began.elapsed();
    settle();
    let c8 = host::private_bytes();
    // Loaded from one library and stored in another: the rebuild's cost.
    // SAFETY: an empty slice makes an empty library.
    let lib3: ID3D12PipelineLibrary = unsafe { device1.CreatePipelineLibrary(&[]) }.unwrap();
    let began = Instant::now();
    for i in 0..n {
        let desc = default_graphics_desc(&root, &vs, &pixel[i]);
        let name = name_of(i);
        // SAFETY: as above.
        let pso = unsafe {
            lib2.LoadGraphicsPipeline::<_, ID3D12PipelineState>(PCWSTR(name.as_ptr()), &desc)
        }
        .unwrap();
        // SAFETY: a NUL-terminated name and a live pipeline.
        unsafe { lib3.StorePipeline(PCWSTR(name.as_ptr()), &pso) }.unwrap();
    }
    let moved = began.elapsed();
    settle();
    let c9 = host::private_bytes();
    // SAFETY: nothing else uses the library.
    let size3 = unsafe { lib3.GetSerializedSize() };
    drop(lib3);
    drop(lib2);
    settle();
    let c10 = host::private_bytes();
    eprintln!(
        "PROBE n={n} serialized={:.1} MB ({} bytes each) rebuilt={:.1} MB\n\
         commit MB: start {:.1}; made and dropped {:+.1}; made and kept {:+.1}; kept dropped {:+.1};\n\
         stored in a library, ours dropped {:+.1}; after Serialize (buffer {:.1} MB) {:+.1}; library dropped {:+.1};\n\
         library opened from bytes {:+.1}; every pipeline loaded and dropped {:+.1}; loaded and stored in a new library {:+.1}; both dropped {:+.1}\n\
         times: first make {:?}, second make {:?}, open {:?}, load all {:?} ({:.0} us each), load+store all {:?} ({:.0} us each)",
        mb(size as u64), size / n.max(1), mb(size3 as u64),
        mb(c0), mb(c1) - mb(c0), mb(c2) - mb(c1), mb(c3) - mb(c2),
        mb(c4) - mb(c3), mb(size as u64), mb(c5) - mb(c4), mb(c6) - mb(c5),
        mb(c7) - mb(c6), mb(c8) - mb(c7), mb(c9) - mb(c8), mb(c10) - mb(c9),
        first_make, second_make, open, load, load.as_micros() as f64 / n as f64,
        moved, moved.as_micros() as f64 / n as f64,
    );
}

#[test]
fn rebuild_is_due_only_for_a_file_far_larger_than_what_a_run_names() {
    // 1.3.55's graphics file: 524,486 stored, 87,545 named.
    assert!(rebuild_due(524_486, 87_545));
    // A translator change that made every pipeline once more: not yet.
    assert!(!rebuild_due(2 * 87_545, 87_545));
    assert!(rebuild_due(2 * 87_545 + COMPACT_SLACK + 1, 87_545));
    // A small file is left alone whatever its share.
    assert!(!rebuild_due(COMPACT_MIN - 1, 0));
    assert!(rebuild_due(COMPACT_MIN.max(COMPACT_SLACK + 1), 0));
    assert!(!rebuild_due(usize::MAX, usize::MAX));
}

/// A library file with more pipelines than a run names is rebuilt from the
/// named ones, only once the warm-up is over, and a flush after many stores
/// opens the library again from the file it wrote.
#[test]
#[ignore = "requires a native Windows D3D12 hardware adapter with persistent identity"]
fn native_windows_library_rebuild_and_reopen() {
    let _starts = one_start_at_a_time();
    let (device, identity) = select_high_perf_hardware_device();
    let root = host::root_signature_from_params(&device, &[]).unwrap();
    let vs = host::compile(VS_SOURCE, s!("main"), s!("vs_5_1")).unwrap();
    let count = COMPACT_MIN + 4;
    let kept = 3usize;
    let pixel: Vec<Vec<u8>> = (0..count)
        .map(|i| {
            let src = format!(
                "float4 main() : SV_Target0 {{ return float4({}.0 / 64.0, 0.5, 0.25, 1.0); }}",
                i
            );
            host::compile(&src, s!("main"), s!("ps_5_1")).unwrap()
        })
        .collect();
    let names: Vec<String> = pixel
        .iter()
        .map(|ps| blob_name("graphics", b"empty", &[&vs, ps], "rtv0=r8g8b8a8"))
        .collect();
    let ids: Vec<[u8; 16]> = names.iter().map(|n| parse_hex_key_16(n).unwrap()).collect();
    let stamp = [0x7C; 32];
    let scratch = Scratch::new("hw-rebuild");
    let scoped = blobs::native_windows_dir(&scratch.0, identity);
    let file = scoped.join(GRAPHICS_FILE);
    let marker = scoped.join(format!("{GRAPHICS_FILE}.compact"));
    let stored_in_file = |path: &Path| {
        let bytes = fs::read(path).unwrap();
        let mut stored = decode_library(&bytes).unwrap().stored_names;
        stored.sort_unstable();
        stored
    };
    let ask = |backend: &LibraryBackend, i: usize, may_make: bool| {
        let desc = default_graphics_desc(&root, &vs, &pixel[i]);
        execute_with_library(
            backend,
            ids[i],
            &names[i],
            "graphics",
            &LibraryLoad::Graphics(&device, &desc),
            false,
            None,
            || Found::Absent,
            |_| {
                assert!(may_make, "pipeline {i} was made where it had to be loaded");
                // SAFETY: `desc` names a live root signature and bytecode.
                unsafe { device.CreateGraphicsPipelineState(&desc) }
            },
        )
        .unwrap()
    };

    // 1. A file of `count` pipelines; the flush after them opens the library
    // again, and a pipeline then loads from the library opened again.
    {
        let backend = LibraryBackend::new(Some(scoped.clone()), Some(Some(stamp)));
        for i in 0..count {
            assert!(matches!(ask(&backend, i, true), LibraryOutcome::Compiled { .. }));
        }
        assert!(backend.graphics.stored_since_open.load(Ordering::Relaxed) >= REOPEN_MIN);
        backend.graphics.flush_with_headroom(|| None);
        assert_eq!(backend.graphics.stored_since_open.load(Ordering::Relaxed), 0, "the library was opened again");
        assert!(backend.graphics.mapped_len.load(Ordering::Relaxed) > 0);
        assert!(matches!(ask(&backend, 1, false), LibraryOutcome::LoadedFromLibrary { .. }));
        assert_eq!(stored_in_file(&file).len(), count);
        // The warm-up over, this run named all of them: no mark.
        backend.graphics.mark_if_stale();
        assert!(!marker.exists());
        backend.close();
    }

    // 2. A run that names 3 of them marks the file.
    {
        let backend = LibraryBackend::new(Some(scoped.clone()), Some(Some(stamp)));
        for i in 0..kept {
            assert!(matches!(ask(&backend, i, false), LibraryOutcome::LoadedFromLibrary { .. }));
        }
        backend.graphics.mark_if_stale();
        assert!(marker.exists(), "the file holds far more than the run named");
        backend.flush();
        assert_eq!(stored_in_file(&file).len(), count, "a mark changes nothing in the file");
        backend.close();
    }

    // 3. The next run rebuilds: the named pipelines come from the old file,
    // and until the warm-up is over the old file stays beside the new one.
    {
        let backend = LibraryBackend::new(Some(scoped.clone()), Some(Some(stamp)));
        for i in 0..kept {
            assert!(matches!(ask(&backend, i, false), LibraryOutcome::LoadedFromLibrary { .. }));
        }
        assert!(backend.graphics.rebuilding.load(Ordering::Acquire));
        // Named again: from the run's own library now.
        assert!(matches!(ask(&backend, 0, false), LibraryOutcome::LoadedFromLibrary { .. }));
        backend.flush();
        let source = file.with_extension("plib.source");
        assert_eq!(stored_in_file(&source).len(), count, "before the warm-up is over the old file stays");
        assert_eq!(stored_in_file(&file).len(), kept);
        assert!(marker.exists());

        WARM_OVER.store(true, Ordering::Release);
        backend.graphics.all_named();
        backend.flush();
        let mut expected: Vec<[u8; 16]> = ids[..kept].to_vec();
        expected.sort_unstable();
        assert_eq!(stored_in_file(&file), expected, "the rebuilt file holds the named pipelines only");
        assert!(!marker.exists());
        // One the warm-up did not name still comes from the old file.
        assert!(matches!(ask(&backend, kept, false), LibraryOutcome::LoadedFromLibrary { .. }));
        backend.flush();
        assert_eq!(stored_in_file(&file).len(), kept + 1);
        backend.close();
    }
    let left: Vec<String> = fs::read_dir(&scoped)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".old") || n.ends_with(".tmp") || n.ends_with(".compact") || n.ends_with(".source"))
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");

    // 4. The rebuilt file opens as any other; a pipeline left behind is made again.
    {
        let backend = LibraryBackend::new(Some(scoped.clone()), Some(Some(stamp)));
        assert!(matches!(ask(&backend, 2, false), LibraryOutcome::LoadedFromLibrary { .. }));
        assert!(!backend.graphics.rebuilding.load(Ordering::Acquire));
        assert!(matches!(ask(&backend, count - 1, true), LibraryOutcome::Compiled { .. }));
        backend.close();
    }
}

/// The tests that play whole starts share [`WARM_OVER`] and [`DEFERRED_LEFT`].
fn one_start_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static STARTS: Mutex<()> = Mutex::new(());
    let held = STARTS.lock().unwrap_or_else(|e| e.into_inner());
    WARM_OVER.store(false, Ordering::SeqCst);
    deferred(0);
    held
}

/// Made-up starts of the graphics library on WARP, Windows' own software device.
struct Starts {
    device: ID3D12Device,
    root: ID3D12RootSignature,
    vs: Vec<u8>,
    pixel: Vec<Vec<u8>>,
    names: Vec<String>,
    ids: Vec<[u8; 16]>,
    dir: Scratch,
}

impl Starts {
    fn new(tag: &str, count: usize) -> Self {
        // SAFETY: plain calls on live objects.
        let device = unsafe {
            let factory: windows::Win32::Graphics::Dxgi::IDXGIFactory4 =
                CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
            let adapter: windows::Win32::Graphics::Dxgi::IDXGIAdapter = factory.EnumWarpAdapter().unwrap();
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
            device.unwrap()
        };
        let root = host::root_signature_from_params(&device, &[]).unwrap();
        let vs = host::compile(VS_SOURCE, s!("main"), s!("vs_5_1")).unwrap();
        let pixel: Vec<Vec<u8>> = (0..count)
            .map(|i| {
                let src = format!("float4 main() : SV_Target0 {{ return float4({i}.0 / 64.0, 0.5, 0.25, 1.0); }}");
                host::compile(&src, s!("main"), s!("ps_5_1")).unwrap()
            })
            .collect();
        let names: Vec<String> =
            pixel.iter().map(|ps| blob_name("graphics", b"empty", &[&vs, ps], "rtv0=r8g8b8a8")).collect();
        let ids = names.iter().map(|n| parse_hex_key_16(n).unwrap()).collect();
        Self { device, root, vs, pixel, names, ids, dir: Scratch::new(tag) }
    }

    fn path(&self, ending: &str) -> PathBuf {
        self.dir.0.join(format!("{GRAPHICS_FILE}{ending}"))
    }

    /// A start with this stamp, its warm-up not over; `selective`: one pipeline
    /// at least is left for later (`LARP_WARM=used`).
    fn start(&self, stamp: [u8; 32], selective: bool) -> LibraryBackend {
        self.start_with(stamp, u64::from(selective))
    }

    /// The same with `left` pipelines left for later.
    fn start_with(&self, stamp: [u8; 32], left: u64) -> LibraryBackend {
        WARM_OVER.store(false, Ordering::SeqCst);
        deferred(left);
        LibraryBackend::new(Some(self.dir.0.clone()), Some(Some(stamp)))
    }

    /// Pipeline `i` named by its warm-up; whether it had to be compiled.
    fn name(&self, backend: &LibraryBackend, i: usize) -> bool {
        let desc = default_graphics_desc(&self.root, &self.vs, &self.pixel[i]);
        let made = execute_with_library(
            backend,
            self.ids[i],
            &self.names[i],
            "graphics",
            &LibraryLoad::Graphics(&self.device, &desc),
            false,
            Some([i as u8 + 1; 16]),
            || Found::Absent,
            // SAFETY: `desc` names a live root signature and bytecode.
            |_| unsafe { self.device.CreateGraphicsPipelineState(&desc) },
        )
        .unwrap();
        matches!(made, LibraryOutcome::Compiled { .. })
    }

    fn compiled(&self, backend: &LibraryBackend, which: std::ops::Range<usize>) -> usize {
        which.filter(|&i| self.name(backend, i)).count()
    }

    /// The hold's end and what it writes.
    fn hold_over(&self, backend: &LibraryBackend) {
        WARM_OVER.store(true, Ordering::SeqCst);
        backend.warm_up_over();
        backend.flush();
    }

    /// As `super::deferred_over` for the run's own library.
    fn all_made(&self, backend: &LibraryBackend) {
        deferred(0);
        backend.graphics.all_named();
        backend.flush();
    }

    fn stored(&self, ending: &str) -> usize {
        decode_library(&fs::read(self.path(ending)).unwrap()).unwrap().stored_names.len()
    }
}

/// `LARP_WARM=used`, the launcher's default: after a change of the stamp the
/// hold names the drawn pipelines only, and the rest of the file is still
/// wanted. Two such starts must leave every pipeline in it.
#[test]
fn selective_starts_after_a_stamp_change_keep_what_is_left_for_later() {
    let _starts = one_start_at_a_time();
    // More than twice the drawn ones, and drawn ones enough for the file's own
    // counts to ask for a rebuild too, as they did.
    const DRAWN: usize = COMPACT_MIN;
    const ALL: usize = 2 * COMPACT_MIN + COMPACT_SLACK + 4;
    assert!(rebuild_due(ALL, DRAWN));
    let s = Starts::new("selective", ALL);
    let backend = s.start([1; 32], false);
    assert_eq!(s.compiled(&backend, 0..ALL), ALL);
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    assert_eq!(s.stored(""), ALL);

    for start in 1..=2 {
        let backend = s.start_with([2; 32], (ALL - DRAWN) as u64);
        assert_eq!(s.compiled(&backend, 0..DRAWN), 0, "start {start}");
        assert!(!backend.graphics.rebuilding.load(Ordering::Acquire), "start {start} rebuilds from the drawn ones");
        s.hold_over(&backend);
        assert!(!s.path(".compact").exists(), "start {start} marks the file with pipelines left for later");
        // A few made in a menu, and the run ends.
        assert_eq!(s.compiled(&backend, DRAWN..DRAWN + start), 0);
        backend.flush();
        backend.close();
        drop(backend);
        assert_eq!(s.stored(""), ALL, "start {start} lost pipelines");
    }

    // All of them named at last: nothing to compact.
    let backend = s.start_with([2; 32], ALL as u64);
    s.hold_over(&backend);
    assert_eq!(s.compiled(&backend, 0..ALL), 0);
    s.all_made(&backend);
    assert!(!s.path(".compact").exists());
    backend.close();
    drop(backend);
    // And with nothing left for later a file no one names is still marked.
    let backend = s.start([3; 32], true);
    assert_eq!(s.compiled(&backend, 0..3), 0);
    s.hold_over(&backend);
    s.all_made(&backend);
    assert!(s.path(".compact").exists());
    backend.close();
}

/// A rebuild in such starts goes on from one run to the next, and loses
/// neither what it has not moved nor what was compiled meanwhile.
#[test]
fn a_rebuild_keeps_its_source_until_everything_left_for_later_has_moved() {
    let _starts = one_start_at_a_time();
    const ALL: usize = COMPACT_MIN + 8;
    let s = Starts::new("rebuild-later", ALL + 1);
    let backend = s.start([1; 32], false);
    assert_eq!(s.compiled(&backend, 0..ALL), ALL);
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    fs::write(s.path(".compact"), b"").unwrap();

    // The hold names 3 and compiles a new one; then the run ends.
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..3), 0);
    assert!(backend.graphics.rebuilding.load(Ordering::Acquire));
    assert!(s.name(&backend, ALL));
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    assert_eq!((s.stored(""), s.stored(".source")), (4, ALL), "the old file is lost with pipelines not moved");
    assert!(s.path(".compact").exists());

    // The next one goes on with both: nothing is compiled again.
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..10), 0);
    assert!(!s.name(&backend, ALL));
    s.hold_over(&backend);
    backend.close();
    drop(backend);
    assert_eq!((s.stored(""), s.stored(".source")), (11, ALL));

    // Ended between the two renames of a first flush: the old file comes back.
    let (whole, so_far) = (fs::read(s.path(".source")).unwrap(), fs::read(s.path("")).unwrap());
    fs::remove_file(s.path("")).unwrap();
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..ALL), 0);
    backend.close();
    drop(backend);
    assert_eq!(s.stored(""), ALL);
    // The library so far damaged: the same.
    let mut torn = so_far.clone();
    torn.truncate(so_far.len() - 5);
    fs::write(s.path(""), &torn).unwrap();
    fs::write(s.path(".source"), &whole).unwrap();
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..ALL), 0);
    backend.close();
    drop(backend);

    // Everything left for later made: the source and the mark go.
    fs::write(s.path(""), &so_far).unwrap();
    fs::write(s.path(".source"), &whole).unwrap();
    fs::write(s.path(".compact"), b"").unwrap();
    let backend = s.start([1; 32], true);
    s.hold_over(&backend);
    assert_eq!(s.compiled(&backend, 0..15), 0);
    s.all_made(&backend);
    backend.close();
    drop(backend);
    assert_eq!(s.stored(""), 16);
    assert!(!s.path(".source").exists() && !s.path(".compact").exists());
    let backend = s.start([1; 32], true);
    assert_eq!(s.compiled(&backend, 0..15), 0);
    assert!(!backend.graphics.rebuilding.load(Ordering::Acquire));
    backend.close();
}

/// Every `LARP_` name `host.rs` and `make.rs` read is in the stamp or does not
/// change what a pipeline is made of. (`LARP_TRIM_OUTPUTS`, `LARP_ROOT_STATIC_CBV`
/// and `LARP_ROOT_DENY_FLAGS` were in neither: the start that switched one passed
/// over every warm pipeline, and compiled each at its first draw.)
#[test]
fn every_switch_of_the_makers_is_in_the_stamp_or_has_no_say_in_a_name() {
    // Read by `current_warm_stamp` itself.
    const BY_VALUE: [&str; 3] = ["LARP_LEAVE_OUT", "LARP_AMD_GLASS_PREPASS", "LARP_SKIP_PIPELINES"];
    const NO_SAY: [(&str, &str); 16] = [
        ("LARP_RT_OMM_ALL", "a capture's hook sees more micromaps; no pipeline differs"),
        ("LARP_ASYNC_PIPELINES", "whether a draw waits"),
        ("LARP_PIPELINE_WAIT_MS", "how long a draw waits"),
        ("LARP_QUAD_VARIANT_WAIT", "whether a draw waits"),
        ("LARP_PIPELINE_STARTUP_WAIT", "whether the menu waits"),
        ("LARP_KEEP_DRAWN_PIPELINES", "what stays in memory"),
        ("LARP_KEEP_WORLD_LOAD", "what stays in memory"),
        ("LARP_MAX_LIVE_PSOS", "what stays in memory"),
        ("LARP_PSO_EVICT_SECS", "what stays in memory"),
        ("LARP_QUAD_PREWARM", "which are made before a draw asks; a variant has a key of its own"),
        ("LARP_PRELOAD", "the run leaves after the warm-up"),
        ("LARP_PRELOAD_FLUSH_S", "how long that run waits for its writes"),
        ("LARP_PRELOAD_THREADS", "how many threads make them"),
        ("LARP_PRELOAD_CPU", "how many threads make them"),
        ("LARP_PIPELINE_HOLD_PRIORITY", "at what priority they are made"),
        ("LARP_WORKER_STACK_MB", "the makers' stacks"),
    ];
    let mut read = std::collections::BTreeSet::new();
    for source in [include_str!("../host.rs"), include_str!("../make.rs")] {
        let source = larp_shader::identity::normalized(source);
        for piece in source.split('"') {
            let name = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
            if piece.starts_with("LARP_") && piece.chars().all(name) {
                read.insert(piece.to_owned());
            }
        }
    }
    assert!(read.contains("LARP_TRIM_OUTPUTS"), "the scan finds nothing");
    let in_stamp = |name: &str| {
        BY_VALUE.contains(&name)
            || NAMED_BY.iter().any(|(by, _)| *by == name)
            || larp_shader::SWITCHES.contains(&name)
    };
    for name in &read {
        let no_say = NO_SAY.iter().any(|(by, _)| by == name);
        assert!(
            in_stamp(name) || no_say,
            "{name} is not in the warm keys' stamp (`NAMED_BY` in library.rs): put it there if it changes a root \
             signature, a shader or a state, else here with the reason"
        );
        assert!(!(in_stamp(name) && no_say), "{name} is on both lists");
    }
    for (name, _) in NO_SAY {
        assert!(read.contains(name), "{name} is read by neither file any more: take it off the list");
    }
}
