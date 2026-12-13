# DLSS Ray Reconstruction: status and the title's G-buffer

This document records the early reverse-engineering work. The optional NGX path was enabled in 1.3.7, and 1.3.8 added the larger G-buffer selection. In 1.3.10, use RT, DLSS, a compatible production `nvngx_dlssd.dll`, and the launcher toggle to try it. The feature defaults to off.

## What NVIDIA's documentation asks for

Sources: NVIDIA Streamline `docs/ProgrammingGuideDLSS_RR.md` (v2.14.16),
DLSS SDK headers `nvsdk_ngx_defs_dlssd.h`, `nvsdk_ngx_helpers_dlssd_d3d.h`
(github.com/NVIDIA/DLSS), read 2026-12-13.

- NGX feature `NVSDK_NGX_Feature_RayReconstruction`, model `nvngx_dlssd.dll`
  (DLSS SDK `lib/Windows_x86_64/rel/`, 310.9.16, NVIDIA-signed; installed
  beside `nvngx_dlss.dll` in `bin\dlss`).
- RR "completely overrides" Super Resolution: it is the upscaler, in the
  same quality modes. No dynamic resolution (a size change re-creates it).
- Create: `Width/Height/OutWidth/OutHeight`, `PerfQualityValue`,
  `DLSS_Feature_Create_Flags`, `DLSS_Denoise_Mode = DLUnified (1)`,
  `DLSS_Roughness_Mode` (0 unpacked, 1 packed in normals.w),
  `Use_HW_Depth` (0 linear, 1 hardware).
- Evaluate, at render size: `Color` (HDR only), `Depth`, `MotionVectors`,
  `DiffuseAlbedo`, `SpecularAlbedo` (both linear, not sRGB), `GBuffer_Normals`
  (normalised shading normals, world or view space, RGB16F/RGB32F),
  `GBuffer_Roughness` (linear), and either `GBuffer_SpecularMvec` or
  `DLSSD_SpecularHitDistance` with `DLSS_WORLD_TO_VIEW_MATRIX` /
  `DLSS_VIEW_TO_CLIP_MATRIX`. Jitter in render pixels, `MV_Scale_X/Y`,
  `Reset`, `DLSS_Pre_Exposure`.
- Presets: `RayReconstruction.Hint.Render.Preset.<mode>`: D (4), E (5),
  F (6, "RR2"); G..O revert to the default.
- Capability: `SuperSamplingDenoising.Available`, `.NeedsUpdatedDriver`,
  `.MinDriverVersionMajor/Minor`, `.FeatureInitResult` (logged at start).

Known hurdles reported on NVIDIA's and Unreal's developer forums (none
were found on Stack Overflow): `nvngx_dlssd.dll` missing (feature reported
unsupported); RR smoothing normal-map detail as noise (feed true shading
normals); ghosting tied to motion vectors and low light; NGX core load
failures (DLL paths).

## The title's G-buffer (found offline, 2026-12-13)

From the pipeline cache's `created-pipelines.bin` (render-target formats of
every pipeline the title created) and `larp shader-info --disasm` on the
pixel shaders (`created-shaders.bin`, keyed by the first 16 hex digits of
the container's BLAKE3):

- The main layout: 6 targets + `D32_FLOAT_S8X24`:
  `RGBA8_SRGB, RGBA8, RGBA8, RGBA8, RG16F, RGBA8` (5,450 pipelines;
  1,501 more with target 4 as RGBA8, 127 with three targets).
- Pixel shaders `0ce887704e52e51d`, `4454eab1bf64eca9` (both the main
  layout), exports:
  - mrt0: albedo RGB (sRGB target), A = a material id byte.
  - mrt1: R = gloss (roughness = 1 - R, see the lighting pass below);
    G, B, A = the shading normal, octahedral, 12 + 12 bits
    (`* 2047.5 + 2047.5`, packed `(y << 12) | x`, G the low byte).
  - mrt2: RGB = one scalar repeated (candidate: reflectance/specular
    level), A = coverage.
  - mrt3: material parameters (constants from the draw's data).
  - mrt4 (RG16F): screen-space motion (`uv - previous uv`).
  - mrt5: a tangent frame (largest-component-dropped quaternion,
    `* sqrt 2`, the dropped index and signs in bits) and a second
    octahedral vector.
  The 12-bit octahedral packing is also in `397891dd39597b0b` (the
  RGBA8-target-4 layout).

## The lighting passes' reads (decoded offline, 2026-12-13)

4,407 compute and HDR full-screen pixel shaders from the cache were
disassembled (`larp shader-info --disasm` on a folder); 731 decode the
12-bit octahedral normal and use 1/pi.

- Normal decode (`78002af174ef11fc`, a tile classification pass):
  `image_load ... dmask:0xe` (G, B, A only) of target 1, bytes
  `G | B << 8 | A << 16`, `x = bits 0-11`, `y = bits 12-23`,
  `* (1/2047.5) - 1`, octahedral unfold, normalise. So in memory the
  normal is G, B, A and R is the scalar, as the G-buffer shader's export
  order says. (Some passes decode a 3-channel copy of the normal instead:
  `9a33a94e28209a2f`.)
- Roughness (`1407289e381df336`, a lighting pass): target 1's R is read,
  `1 - R`, plus a constant and a per-frame remap (`s12..s14` from its
  constants), then `alpha = max(r * r, 0.001)` and `alpha * alpha` in the
  GGX term. So **R is gloss and perceptual (linear) roughness is `1 - R`**
  (before the title's per-frame remap): what RR's `GBuffer_Roughness`
  takes, with `DLSS_Roughness_Mode = packed` after the unpack pass writes
  it to the normal's `.w`.
- Target 0's alpha: the low 5 bits are a material class (`& 31`, a
  32-way switch in `78002af174ef11fc`).
- `09a73f5bcb3ee2e8` fills holes in target 1 from the neighbour of the
  nearest depth, keeping R with its normal (they are one surface's data).

Still to settle:
- World or view space for the normal (RR takes either; the unpack pass
  must say which). [WET CLAY] RAGE titles have stored world-space normals,
  but this build is not yet checked.
- Specular albedo: mrt2/mrt3 hold reflectance and material parameters;
  no metalness channel is confirmed yet. A first version can use
  `EnvBRDFApprox(F0 = 0.04, roughness, N.V)` (dielectric) and leave metals
  less exact.
- The title's per-frame roughness remap constants (`s12..s14`), if RR
  should see the remapped value.
- Which host resources the title binds as these targets in a frame.

## The guides (1.3.6, `crates/larp-gpu/src/rrguide.rs`)

Only with `LARP_RAY_RECONSTRUCTION=1` and NGX saying RR is usable:

- Every bind of render targets (`draw.rs` `targets_viewed`) is offered to
  `rrguide::note_targets`. A bind whose view formats are exactly the
  six-target signature notes its targets 0 and 1 for the frame. Nothing is
  noted with RR off (one relaxed atomic load per bind).
- A later bind (same frame) that draws into target 0 or 1 is noted with its
  formats and logged once: decals drawing into the G-buffer are harmless;
  a pass reusing the targets for something else would make the guides
  wrong. Which it is is not yet known.
- At the upscaler's dispatch, `rrguide::prepare` records a compute pass
  (`rrguide.hlsl`, fxc `cs_5_1`) on the same host list. It writes three
  RGBA16F textures at the render size: normals (unit, as decoded, roughness
  `1 - gloss` in .w for `DLSS.Roughness.Mode` = packed), linear diffuse
  albedo (an sRGB view, or the curve undone when the resource is UNORM), and
  specular albedo (`EnvBRDFApprox`, F0 = 0.04, N.V = 0.5).
- 1.3.7: `crate::dlss` makes `NVSDK_NGX_Feature_RayReconstruction` (13) in
  place of Super Resolution once guides exist (create: `DLSS.Denoise.Mode` 1,
  `DLSS.Roughness.Mode` 1, `DLSS.Use.HW.Depth` 1, no preset hint: NGX's
  default RR model), and evaluates it with `GBuffer.Normals`,
  `DLSS.Input.DiffuseAlbedo`, `DLSS.Input.SpecularAlbedo` and, when the
  title's camera reads as one, `WorldToViewMatrix` / `ViewToClipMatrix`
  (`dlssfg::ray_reconstruction_matrices`, the layout larp gives NGX's frame
  generation). A frame whose G-buffer was not found evaluates with the last
  guides at its size. If NGX refuses the feature, `rrguide::disable` and
  Super Resolution from the next frame. Launcher: "DLSS Ray Reconstruction",
  under the DLSS rows (1.3.7 launcher), off by default.

Log lines to look for in a run with RR on: "the G-buffer unpacking pass is
compiled", "guides made", "the G-buffer was found and unpacked", or "no
guides this frame: <why>"; and "a later bind drew into the G-buffer's
targets".

NGX's exact parameter names (from `nvsdk_ngx_defs.h` /
`nvsdk_ngx_helpers_dlssd_d3d.h`): feature 13; `DLSS.Denoise.Mode` = 1;
`DLSS.Roughness.Mode` = 1; `DLSS.Use.HW.Depth` = 1; `GBuffer.Normals`;
`DLSS.Input.DiffuseAlbedo`; `DLSS.Input.SpecularAlbedo`;
`GBuffer.SpecularMvec` or `DLSSD.SpecularHitDistance`;
`WorldToViewMatrix` / `ViewToClipMatrix` (pointers to float[16]).

## Next steps

1. Done: lighting-pass decode.
2. Done (1.3.6): noting the G-buffer and unpacking it.
3. Done (1.3.7, unverified in game): the RR feature in place of Super
   Resolution, with guides and camera.
4. From the first run's log and picture: whether the G-buffer is found,
   whether a later pass draws into it, whether NGX makes the feature, and
   whether the normals' space is right (world as decoded; if lighting looks
   wrong when the camera turns, they may be view space).
5. Optional inputs not given yet: specular hit distance or specular motion
   vectors (reflections' ghosting), an RR preset choice (D/E/F).
