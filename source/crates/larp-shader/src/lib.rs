//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

pub mod bvh;
pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod identity;
pub mod io;
pub mod ir;
pub mod native;
pub mod resource;
pub mod spill;
pub mod structure;

pub use dxbc::{Container, FourCC, Part};
pub use identity::sources_digest;
pub use dxil::{DxilProgram, ShaderKind, XboxExtras};
pub use native::{
    HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource, native_programs,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShaderError {
    #[error("not a DXBC container")]
    NotDxbc,
    #[error("malformed shader: {0}")]
    Malformed(&'static str),
    #[error("GFX10 code at {offset:#x}: {reason}")]
    Isa { offset: usize, reason: &'static str },
    /// Valid code the translator cannot handle yet: an opcode name or a construct.
    #[error("GFX10 code at {offset:#x}: {what} is not supported")]
    Unsupported { offset: usize, what: &'static str },
}

/// Subsystem sources included per-program via [`emit::rules_for`] rather than
/// hashing them into every shader's global key (`emit/rayquery.rs` and
/// `emit/sites/plan.rs` for inline ray-query sites, `emit/alike.rs` for
/// `by_hash::ALIKE`, `emit/own_bits.rs` for wave64 CS > 32 threads on wave32
/// hosts, `emit/bitcode/pairs.rs` for `Rule::LanePairs`, `emit/intersect.rs`
/// for BVH ray-intersection opcodes, `emit/lower/perm.rs` for `v_perm_b32` /
/// `v_movrel*`, and `emit/counted.rs` for shaders with backward branches).
pub(crate) const SCOPED_ALIKE: &str = include_str!("emit/alike.rs");
pub(crate) const SCOPED_OWN_BITS: &str = include_str!("emit/own_bits.rs");
pub(crate) const SCOPED_RAYQUERY: &str = include_str!("emit/rayquery.rs");
pub(crate) const SCOPED_SITES_PLAN: &str = include_str!("emit/sites/plan.rs");
pub(crate) const SCOPED_PAIRS: &str = include_str!("emit/bitcode/pairs.rs");
pub(crate) const SCOPED_INTERSECT: &str = include_str!("emit/intersect.rs");
pub(crate) const SCOPED_PERM: &str = include_str!("emit/lower/perm.rs");
pub(crate) const SCOPED_COUNTED: &str = include_str!("emit/counted.rs");
/// `emit/postfx.rs`: the picture switches' patches, keyed only for programs they change.
pub(crate) const SCOPED_POSTFX: &str = include_str!("emit/postfx.rs");

/// The translator's own sources, by name, by which translations kept on
/// disk tell whether this translator made them (`larp-gpu` `shader_cache`,
/// through [`sources_digest`], which reads them [`identity::normalized`]:
/// without comments, tests or layout): a rebuild that changed no code here
/// keeps them (the fork larp-amd, 4436f8f1). Every source file of the crate
/// but the data files of the rules by hash (`emit/by_hash/*.rs` and
/// `emit/sites/table.rs`, the tables read by the code of `emit::by_hash` and
/// `emit::sites`): each translation is kept by what of them applies to its
/// program instead ([`emit::rules_for`]); and but the test modules of their
/// own files (`emit/buffer_tests.rs`), which a build that translates does
/// not hold; and but the scoped subsystems ([`scoped_sources`], keyed per
/// program that uses them in [`emit::rules_for`]) and the files translation
/// never runs ([`aux_sources`]) (#3683). `identity::tests` checks that no
/// other file is left out.
pub fn sources() -> &'static [(&'static str, &'static str)] {
    macro_rules! sources {
        ($($file:literal,)*) => {
            &[$(($file, include_str!($file))),*]
        };
    }
    sources![
        "bvh.rs",
        "dxbc.rs",
        "dxil.rs",
        "emit/bitcode.rs",
        "emit/bitcode/d2.rs",
        "emit/bitcode/opt.rs",
        "emit/bitcode/uniform_analysis.rs",
        "emit/by_hash.rs",
        "emit/container.rs",
        "emit/halves.rs",
        "emit/lower.rs",
        "emit/lower/bit_native.rs",
        "emit/lower/div_f32.rs",
        "emit/lower/fp16.rs",
        "emit/lower/lds_batch.rs",
        "emit/made.rs",
        "emit/mesh_link.rs",
        "emit/mod.rs",
        "emit/sampler.rs",
        "emit/shader.rs",
        "emit/sites.rs",
        "emit/threading.rs",
        "emit/wave.rs",
        "gfx10/fields.rs",
        "gfx10/mod.rs",
        "gfx10/opcodes.rs",
        "gfx10/sp3.rs",
        "identity.rs",
        "io.rs",
        "ir.rs",
        "lib.rs",
        "native.rs",
        "resource.rs",
        "spill.rs",
        "structure.rs",
    ]
}

/// Optional translation subsystems hashed per-program in [`emit::rules_for`]
/// rather than globally in [`sources`] (#3683, #3875), by name.
pub fn scoped_sources() -> &'static [(&'static str, &'static str)] {
    &[
        ("emit/alike.rs", SCOPED_ALIKE),
        ("emit/own_bits.rs", SCOPED_OWN_BITS),
        ("emit/rayquery.rs", SCOPED_RAYQUERY),
        ("emit/sites/plan.rs", SCOPED_SITES_PLAN),
        ("emit/bitcode/pairs.rs", SCOPED_PAIRS),
        ("emit/intersect.rs", SCOPED_INTERSECT),
        ("emit/lower/perm.rs", SCOPED_PERM),
        ("emit/counted.rs", SCOPED_COUNTED),
        ("emit/postfx.rs", SCOPED_POSTFX),
    ]
}

/// Rules covered by a single stamp for the whole translation pack.
pub fn pack_rule_sources() -> impl Iterator<Item = &'static str> {
    [
        include_str!("emit/by_hash/alike.rs"),
        include_str!("emit/by_hash/batched_lane_reads.rs"),
        include_str!("emit/by_hash/chosen_samplers.rs"),
        include_str!("emit/by_hash/code.rs"),
        include_str!("emit/by_hash/counted_views.rs"),
        include_str!("emit/by_hash/defrag_scan.rs"),
        include_str!("emit/by_hash/exchanged_adds.rs"),
        include_str!("emit/by_hash/fog_tile_bounds.rs"),
        include_str!("emit/by_hash/half_wave_lds.rs"),
        include_str!("emit/by_hash/idle_lds_reads.rs"),
        include_str!("emit/by_hash/no_screen_gradient_dm.rs"),
        include_str!("emit/by_hash/no_vignette.rs"),
        include_str!("emit/by_hash/ordered_views.rs"),
        include_str!("emit/by_hash/own_barriers.rs"),
        include_str!("emit/by_hash/rules.rs"),
        include_str!("emit/by_hash/sound_legacy_muls.rs"),
        include_str!("emit/by_hash/stripped_gone.rs"),
        include_str!("emit/by_hash/whole.rs"),
        include_str!("emit/sites/table.rs"),
    ]
    .into_iter()
    .chain(scoped_sources().iter().map(|(_, source)| *source))
}

/// Crate source files outside shader translation (`emit::translate` /
/// `emit::translate_quad_masked`): the host D3D12 test runner, the DXIL
/// validator wrapper, and the synthetic geometry shader `rect_list_gs`
/// (#3683; the buffer tests are a test module, left out as such).
pub fn aux_sources() -> &'static [(&'static str, &'static str)] {
    &[
        ("emit/fp16_probe.rs", include_str!("emit/fp16_probe.rs")),
        ("emit/host.rs", include_str!("emit/host.rs")),
        ("emit/omm.rs", include_str!("emit/omm.rs")),
        ("emit/omm_bake.rs", include_str!("emit/omm_bake.rs")),
        ("emit/rect.rs", include_str!("emit/rect.rs")),
        ("emit/validator.rs", include_str!("emit/validator.rs")),
    ]
}

/// The switches the translation of a shader reads (`LARP_...`): part of
/// what a kept translation was made with.
pub const SWITCHES: &[&str] = &[
    "LARP_CSE_LOCAL",
    "LARP_EARLY_DEPTH_RECOVER",
    "LARP_EXEC_LOAD_SKIPS",
    "LARP_FAST_MED3",
    "LARP_HOST_NATIVE16",
    "LARP_HW_F16_RTZ",
    "LARP_LDS_BATCH",
    "LARP_LEGACY_MUL",
    "LARP_LIST_ADDR",
    "LARP_LIST_HOIST",
    "LARP_LIST_LOOPS",
    "LARP_LOOP_REPORT",
    "LARP_MESH_EDGE_FLAGS",
    "LARP_NATIVE_BIT_OPS",
    "LARP_ONE_BOUND",
    "LARP_RT_OMM",
    "LARP_RT_OMM_REPLACE",
    "LARP_SHADER_D2",
    "LARP_SHADER_LOOP_LIMIT",
    "LARP_SHADER_OPT",
    "LARP_TRIM_NAN_HALVES",
];
