//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`. Only a Windows target has D3D12.

use std::fs;
use std::path::{Path, PathBuf};

fn fingerprint_inputs(hash: &mut blake3::Hasher, root: &Path, path: &Path) {
    // Icon resources and documentation do not enter pipeline construction.
    if path.extension().is_some_and(|ext| matches!(ext.to_str(), Some("ico" | "md"))) {
        return;
    }
    println!("cargo:rerun-if-changed={}", path.display());
    if path.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(path).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort_unstable();
        for entry in entries {
            fingerprint_inputs(hash, root, &entry);
        }
        return;
    }
    let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
    add_input(hash, relative.as_bytes());
    add_input(hash, &fs::read(path).unwrap());
}

fn add_input(hash: &mut blake3::Hasher, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn pipeline_fingerprint() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let mut hash = blake3::Hasher::new();
    add_input(&mut hash, b"liveleek-pipeline-inputs-v1");
    for part in ["Cargo.toml", "Cargo.lock", ".cargo", "rust-toolchain.toml", "apps", "crates", "shaders"] {
        fingerprint_inputs(&mut hash, &root, &root.join(part));
    }
    for name in ["TARGET", "HOST", "PROFILE", "OPT_LEVEL", "DEBUG", "CARGO_ENCODED_RUSTFLAGS",
        "CFLAGS", "CXXFLAGS", "CC", "CXX", "CARGO_FEATURE_DIAGNOSTICS", "CARGO_FEATURE_AFTERMATH",
        "CARGO_CFG_TARGET_FEATURE"] {
        println!("cargo:rerun-if-env-changed={name}");
        add_input(&mut hash, name.as_bytes());
        add_input(&mut hash, std::env::var_os(name).as_deref().unwrap_or_default().as_encoded_bytes());
    }
    let rustc = std::process::Command::new(std::env::var_os("RUSTC").unwrap())
        .arg("-vV").output().expect("query rustc for the pipeline fingerprint");
    assert!(rustc.status.success(), "rustc -vV failed");
    add_input(&mut hash, &rustc.stdout);
    println!("cargo:rustc-env=LARP_PIPELINE_SOURCE_HASH={}", hash.finalize().to_hex());
}

fn main() {
    pipeline_fingerprint();
    println!("cargo:rerun-if-changed=d3d12ma");
    // The directory line covers files added or removed; these name the files
    // compiled below and the header both of them include, so an edit of one
    // reruns the build even where a directory timestamp would not.
    println!("cargo:rerun-if-changed=d3d12ma/D3D12MemAlloc.cpp");
    println!("cargo:rerun-if-changed=d3d12ma/D3D12MemAlloc.h");
    println!("cargo:rerun-if-changed=d3d12ma/shim.cpp");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut build = cc::Build::new();
    // MSVC: C++ exceptions with unwinding (destructors run as one passes), and C functions assumed
    // not to throw. Without it a lock held when `shim.cpp` catches an exception stays held (#4113).
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        build.flag("/EHsc");
    }
    build
        .cpp(true)
        .std("c++17")
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .warnings(false)
        .compile("larp_d3d12ma");
}
