# DLSS Ray Reconstruction: status and the title's G-buffer

Started in 1.3.5.kangaroo, working since 1.3.7. **Off by default.** With
`LARP_RAY_RECONSTRUCTION=1` (the launcher's "DLSS Ray Reconstruction") RR
answers the title's upscaler in place of DLSS Super Resolution, on guides
unpacked from the title's G-buffer each frame. Super Resolution still
answers where NGX says RR is not usable or refuses the feature, and until a
G-buffer was found.

What it costs and does today (22 December 2026):

- 4.3 to 5.7 ms of card time a frame on an RTX 5070 in one flight (mean 4.5;
  `LARP_CARD_TIMES=1`), against an estimated 3 ms less for Super Resolution
  with preset K. The latter is not measured yet.
- `LARP_DLSS_PRESET` is Super Resolution's. RR's feature is made without a
  preset hint, so NGX's own default runs, and the line the start prints says so.
- The title's own denoisers all still run before RR, so its reflections
  arrive already averaged over space and time ("The title's own denoisers").
- Unless `LARP_RR_GUIDES=1` is set, every surface is described to RR as
  plastic ("The corrected guides"). That switch is new in 1.3.58, tested
  offline on known surfaces, and **not yet compared in the title**.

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
  - mrt2: RGB = the specular reflectance F0 in colour, encoded: the
    lighting (`1cd9bc634417a981`) decodes each channel as
    `F0 = x*x * (2 - x*x)`, and the vehicle shader writes the inverse,
    `x = sqrt(1 - sqrt(1 - F0))`, separately for R, G and B. (The two
    shaders above write one scalar repeated: neither is a metal.) There is
    no metalness channel: a metal is a coloured F0. A = coverage.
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

Settled since (22 December 2026, read in the disassembly):
- **The normals do not turn with the camera.** The reflections' temporal
  pass (`71883e40620a567a`) compares this frame's normal with the last
  frame's by a plain dot product and wants 0.99 or better; in view space
  every turn of the camera would fail it. It rebuilds positions with a shift
  of the camera only. So they are in the world's axes, as RR asks where it
  works out the reflections' motion itself. [WET CLAY] That the title's
  camera record uses the same axes is inferred.
- The specular reflectance is target 2 (above).

Still to settle:
- The title's per-frame roughness remap constants (`s12..s14`), if RR
  should see the remapped value.

## The guides (1.3.6, `crates/larp-gpu/src/rrguide.rs`)

Only with `LARP_RAY_RECONSTRUCTION=1` and NGX saying RR is usable:

- Every bind of render targets (`draw.rs` `targets_viewed`) is offered to
  `rrguide::note_targets`. A bind whose view formats are exactly the
  six-target signature notes its targets 0 to 2 for the frame. Nothing is
  noted with RR off (one relaxed atomic load per bind).
- A later bind (same frame) that draws into one of the three is noted with
  its formats, and a later program that has one in an unordered access view
  by its name (1.3.58; before, only draws into targets 0 and 1). Each is
  logged once for each target. Decals drawing into the G-buffer are
  harmless, and some compute passes are named for writing it
  (`1c8165626a581de4`); a pass reusing a target for something else would
  make the guides wrong. Look the named program up to tell which. "Later"
  is by the order of recording, on whatever thread. Copies and clears are
  not watched.
- At the upscaler's dispatch, `rrguide::prepare` records a compute pass
  (`rrguide.hlsl`, fxc `cs_5_1`) on the same host list. It writes three
  RGBA16F textures at the render size: normals (unit, as decoded, roughness
  `1 - gloss` in .w for `DLSS.Roughness.Mode` = packed), linear diffuse
  albedo (an sRGB view, or the curve undone when the resource is UNORM), and
  specular albedo (`EnvBRDFApprox`, F0 = 0.04, N.V = 0.5, unless the next
  section's switch is on).
- 1.3.7: `crate::dlss` makes `NVSDK_NGX_Feature_RayReconstruction` (13) in
  place of Super Resolution once guides exist (create: `DLSS.Denoise.Mode` 1,
  `DLSS.Roughness.Mode` 1, `DLSS.Use.HW.Depth` 1, no preset hint: NGX's
  default RR model), and evaluates it with `GBuffer.Normals`,
  `DLSS.Input.DiffuseAlbedo`, `DLSS.Input.SpecularAlbedo` and, when the
  title's camera reads as one, `WorldToViewMatrix` / `ViewToClipMatrix`
  (`dlssfg::ray_reconstruction_matrices`, the layout larp gives NGX's frame
  generation). A frame whose G-buffer was not found evaluates with the last
  guides at its size (counted since 1.3.58). If NGX refuses the feature, `rrguide::disable` and
  Super Resolution from the next frame. Launcher: "DLSS Ray Reconstruction",
  under the DLSS rows (1.3.7 launcher), off by default.

## The corrected guides (`LARP_RR_GUIDES=1`, 1.3.58)

A run-time switch, off by default and read once at the start; it changes
this one pass of the layer's and no shader or pipeline of the title's. NVIDIA's
DLSS-RR Integration Guide (3.4.1 to 3.4.4 and its appendix) is the source.

- **Specular albedo**: `EnvBRDFApprox2(F0, roughness * roughness, N.V)`, the
  guide's own approximation, with F0 decoded from target 2 for each channel
  and N.V from the normal and the direction to the camera at the pixel. The
  camera is the one whose matrices NGX is given
  (`dlssfg::ray_reconstruction_matrices`), read once for both.
- **Sky**, where the upscaler's depth is at the far plane (0 when inverted):
  normal 0, roughness 0, diffuse albedo 0.5, specular albedo 0. By depth and
  not by an empty G-buffer, since old contents may remain there.
- Target 2, a readable depth or the camera missing: that frame takes the
  guides as without the switch, and the first one for each reason is logged.
- **Layouts** (`rrlayout.rs`; targets 0 and 1 too, with the switch or
  without). The title may leave a target as a render target, in unordered
  access or with its contents given up. Where the layout is known and holds
  no shader read, the pass has a barrier there and one back. Where it is not
  known, no barrier is guessed: the frame takes the guides as without the
  switch. It is known if the upscaler's own list states it, or if every
  list recorded and not yet submitted leaves the target as the submitted
  ones do (or all of them readable). The title records up to a frame ahead,
  so "not known" may turn out common. Contents of target 0 or 1 given up:
  the last guides made serve. With `LARP_DEFER_LISTS` on, only what the
  upscaler's own list states counts as known.
- Each answer is compared with the layout at the list's submission. The
  count is in the `LARP_CARD_TIMES` line, and the first "not known" is logged
  with the layout it then had.
- In two flights on 22 Dec 2026 no answer was known at the recording (the
  title sends the barrier in a list of its own, ahead), and all 18,460 were
  readable at the submission. So a target found readable 64 times running is
  read where its layout is not known, without a barrier and still compared.
  The first time it is not readable ends that for the run.

| Surface | Without the switch | With it |
|---|---|---|
| Chrome, F0 0.9, roughness 0.1, N.V 0.8 | 0.077 | 0.928 |
| Plastic, F0 0.04, roughness 0.5, N.V 0.7 | 0.050 | 0.040 |
| The same at a grazing angle, N.V 0.05 | 0.050 | 0.178 |

The pass is tested on WARP, Windows' software device, against the formula
worked out separately (`rrguide.rs` `pass_tests`: chrome, plastic, gold,
grazing angles, sky over an old surface, both depth directions).
To check in the title: that target 2 still holds the G-buffer at the
upscaler (nothing read it there before), and whether car paint, chrome and
wet road look better, in motion too.

With `LARP_CARD_TIMES=1` the pass has a mark of its own, `layer: RR guides`
(before 1.3.58 its time went to the work before it), and the report counts
the frames by their guides: corrected, as without the switch, older ones
used again, none; then the reasons, then how the layouts held.

### Pictures of the guides (`LARP_RR_GUIDES_SAVE=<seconds,...>`)

For a check flight only (`rrsave.rs`; `docs/environment-variables.md`). What
to look for:

- `specular`: with corrected guides, target 2 by eye. Car paint and glass
  dark, chrome bright, gold and copper coloured, edges seen at a grazing
  angle brighter, the sky black, and the outlines those of `colour`. Another
  picture's shapes, stripes or noise: target 2 no longer holds the G-buffer
  there. A `not-corrected` file says nothing of target 2.
- `normals`: red, green and blue are the world's x, y and z, 0 at the middle
  grey. The same wall must keep its colour while the camera turns.
- `roughness`: black is smooth, white rough. `diffuse`: the plain colours.
- `colour`: what the upscaler is given, brought to a middle brightness; not
  the title's exposure.

## The title's own denoisers

They all run as they are, whether RR is on or not, and RR gets their output.
NVIDIA advises against such correlated input. Switching them off is not a
simple gain: the reflections' shaders support tracing at half width and half
height (whether a run does is not yet seen), and their temporal pass then
also rebuilds the full-size picture; the lighting reads their output, so a
skipped pass leaves an old picture there. The global
light's filters work on probes and must stay in any case.

`LARP_CARD_TIMES=1` prints these eight by name, however small:
`63381c3250b287fa` CS_SpatialFilter_Std, `ff6fdf23ce0b9048` CS_SpatialFilter,
`71883e40620a567a` CS_TemporalResolve2_Opaque_FrameStatistics,
`dce085c07b9414b6` CS_BilateralBlur, `6fad2980c2774c90` CS_UpdateHistory
(reflections); `0ea6fac38d096770` CS_DenoiseShadowMaskLDSPacked,
`5cf00dc39042edaf` CS_GenerateShadowMasks_Checkerboard_NoHair (shadows);
`559fb027c6d5b1db` CS_AlphaTransmissionDenoise (glass). What the
reflections' and shadows' take together is the most RR could save by taking
those over.

## In the log

Log lines to look for in a run with RR on: "the G-buffer unpacking pass is
compiled", "guides made", "the G-buffer was found and unpacked", or "no
guides this frame: <why>"; "a later bind drew into the G-buffer's target N"
and "a later program had the G-buffer's target N in an unordered access
view"; "the title leaves the G-buffer's target N in a layout no shader
reads" (the pass brackets it); "was in another layout when the upscaler's
list was submitted" (a warning: a layout gone by was wrong); and with
`LARP_RR_GUIDES=1` "corrected guides" or "a frame without the corrected
guides", with the reason.

NGX's exact parameter names (from `nvsdk_ngx_defs.h` /
`nvsdk_ngx_helpers_dlssd_d3d.h`): feature 13; `DLSS.Denoise.Mode` = 1;
`DLSS.Roughness.Mode` = 1; `DLSS.Use.HW.Depth` = 1; `GBuffer.Normals`;
`DLSS.Input.DiffuseAlbedo`; `DLSS.Input.SpecularAlbedo`;
`GBuffer.SpecularMvec` or `DLSSD.SpecularHitDistance`;
`WorldToViewMatrix` / `ViewToClipMatrix` (pointers to float[16]).

## Raw reflections for RR (experiment, `crates/larp-gpu/src/rrrays.rs`)

`LARP_RR_RAW_REFLECTIONS=1`, off by default. Not verified in the title.

The title traces one reflection ray for each 2x2 pixels, spreads the rays
over their neighbours, averages them over time, blurs them, and lights the
picture with the result. NVIDIA asks for the opposite: RR in place of such
filters, on their input. Changing the title's chain would show the raw rays
to everything else that reads the picture (glass, screen-space hits,
exposure, bloom), so only RR's own copy of the picture is changed:

    weight = strength * specular albedo
    kept   = min(1, colour / (weight * finished)), the smallest channel's
    colour for RR = max(0, colour + kept * weight * (ray - finished))

`kept` is for where the title dims its reflection by more than the albedo says
(a factor of its lighting shader's own, seemingly occlusion; fog drawn on
top). Without it the pixels that lose their reflection stop at black while the
one with the ray gets all of it, and dark metal or paint got up to three times
as bright. With it a block of even dimming keeps its mean in one picture, and
any pixel keeps its mean over pictures, as the ray goes to each of a block's
pixels in turn.

- Behind the first of a picture's two `CS_SpatialFilter` dispatches (told by
  list and program, not by the frame's number, which can change between them;
  `63381c3250b287fa` or `ff6fdf23ce0b9048`): the ray's light (t387), its record (t330: bits 24
  and 25 say which pixel of the block it was traced for, bit 29 that it was
  cancelled) and the pixels that reflect (t242: green not 0, its bit 2
  clear). Sizes from the textures of that dispatch: the grid is t387's, the
  picture u31's, from which the title fills its constants (b17: 0x00 and
  0x30). The pass compares them with b17 on the card and refuses the picture
  if they differ. b17 lies in a buffer the GPU owns, so the title's memory
  does not have it: builds before this read it there, and no picture of the
  first flight got its rays.
- Behind `CS_UpdateHistory` (`6fad2980c2774c90`): the finished reflection
  (u36, R9G9B9E5 in 32-bit integers).
- Before NGX's evaluation: the swap. A block's ray stands for all its
  reflecting pixels, so its own pixel shows its light times their number
  and the others none.
- The title's colour stays, bit for bit: in blocks without a live ray, on
  pixels that do not reflect, on the sky, under 0.05 roughness, and for the
  whole picture where a capture is missing, old or of another size. The card
  marks the captures fresh as it runs them and the swap unmarks them.
- After 120 pictures and every 300 the log has one line, `raw reflections for
  Ray Reconstruction:`, with how many pictures got the rays, how many did not
  and why (a warning while none did). Read it first: without the rays, the
  run is one of the title's own reflections.
- A weighted ray's brightest channel is held to 256 (`CAP`). The first flight's
  frames: the title's exposure puts daylight reflections at 8 and more, where
  the first value, 32, took up to 62% of the rays' light; 256 takes 2% at most.

Open until a frame is saved (`LARP_RR_RAW_SAVE`) and looked at:

- The log's "whether the lighting's t40 is the reflection taken (u36)" should
  say `same=true`. It compares the title's objects and, where those differ,
  their memory. `same=not seen` alone does not prove a wrong picture.
- `python tools/measure/rr_raw_figures.py <folder>` (sizes from the pictures'
  headers; it says whether the saved b17 agrees; `used-rays.bin` and
  `used-clean.bin` are what the swap read, for the title can record a picture's
  upscaler before its reflections, and the colour, the guides and
  `swapped.bin` are then a picture later than `rays.bin`): the exposure pair's
  product must be 1. Ray and finished reflection must agree within about 5%
  on ordinary surfaces (the title's filter holds bright sparks down, so rays
  are somewhat brighter on highlights).
- The share of blocks with a live ray (also in the log, `reflection rays:`).
  A block without one keeps the title's filtered reflection, so under about
  nine in ten RR is given a mix, in a regular pattern. Look at the blocks that
  reflect in every pixel (the tool's second figure): the title picks a pixel
  first and traces from it only if it reflects, so blocks at edges are
  without a ray in some pictures whatever is set. `LARP_REFL_KEEP_RAYS=1`
  stops the title's angle rule from cancelling; it changes the stock picture
  too, so it belongs in both runs of a comparison.
- How many pixels show less of the reflection than the guide says, and what
  the rays then count for.
- `swapped.png`: the dots must sit on their own surfaces.

With `LARP_CARD_TIMES=1` the report also sums the dispatches of programs that
are variants of one (all `CS_RaytracingResolve`, which light what rays hit).

## Next steps

1. Done: lighting-pass decode.
2. Done (1.3.6): noting the G-buffer and unpacking it.
3. Done (1.3.7): the RR feature in place of Super Resolution, with guides
   and camera. It runs in the title.
4. Done offline (1.3.58), to be compared in the title: the corrected guides.
5. Compare RR with the corrected guides against Super Resolution with preset
   K, in picture and card time. If K wins, stop there: it needs the title's
   denoisers, and they are then the only cleanup.
6. Only if RR wins: the specular hit distance (reflections' ghosting; it is
   written for a list of tiles only, so the rest must be masked), an RR
   preset choice (D/E/F).
