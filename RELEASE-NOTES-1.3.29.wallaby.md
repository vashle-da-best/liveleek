# Liveleek 1.3.29.wallaby

Windows x64. This is the latest release. It carries forward the launcher update path from 1.3.28 and extends the NVIDIA VRAM-management work. The gameplay changes have not yet had a long-session soak test; see **Verification** and **Known limitations** below.

## Why

In long sessions, GPU memory use could rise above the layer's target and remain high. 1.3.29 adds more explicit accounting for the alias pool and streamed geometry, reclaims empty geometry heaps, and leaves a larger adaptive margin below the Windows-reported budget. The aim is to reduce pressure while retaining the existing rendering path and shader/cache identity.

## Main changes

- **Fresh profiles use Report only for mip eviction.** `LARP_KEPT_ORDER` defaults to `report`, so title-guided eviction is not selected by default. The launcher offers Report only, Title-guided, and Least recently used. This default affects newly created profiles; an update preserves an existing saved profile, including a saved Title-guided selection.
- **`LARP_ALIAS_TILES` (default on when supported).** Maps the shared alias pool tile by tile on discrete NVIDIA Windows systems with tiled-resources tier 2. This avoids reserving whole side-by-side copies for tiled resources. Depth/stencil targets and resources without a supported tiled layout retain whole-resource placement. Set `0` to use the whole-resource layout.
- **`LARP_ALIAS_SHARE_BY_NEED` (default on when eligible).** Shares render-target and pass-buffer alias storage on discrete NVIDIA cards below 16 GB when independent copies would exceed a quarter of the DXGI budget. Set `0` to disable; `LARP_ALIAS_SHARE` and `LARP_ALIAS_SHARE_12GB=0` can override it.
- **`LARP_GEOMETRY_MOVES` (default on).** Moves 1 MiB streamed-geometry chunks from emptier heaps into fuller heaps, then releases heaps that become empty. Set `0` to leave chunks in their original heaps.
- **`LARP_VRAM_MARGIN_MB` (adaptive by default).** Keeps 1,536 MiB below the reported budget on cards under 14 GB. Otherwise the margin is one sixteenth of the budget, at least 256 MiB and at most half the budget. Set a value from 0 to 8,192 to override the margin.
- **`LARP_KEEP_WORLD_LOAD` (default on).** Keeps pipelines created during world loading, up to a limit based on Windows commit headroom (256 by default, up to 1,024). Set `0` to disable.
- **`LARP_COMMITTED_RT_PLACED_TEST` (automatic by default).** Measures the driver and uses placed render-target heaps only when the measured committed-resource cost is at least 1.5 times the target size. `1` forces placed targets; `0` forces committed targets. The RTX 5070 measurement showed no saving, so the automatic path leaves them committed there.
- **Memory census detail.** The census now separates Windows-accounted memory, committed targets, alias-pool use, and geometry chunks to make pressure easier to diagnose.

The switches and eligibility rules are also listed in [docs/environment-variables.md](source/docs/environment-variables.md) and the launcher's **Advanced** page. 1.3.29 keeps the 1.3.28 idle-copy reclaim and tight-copy placement changes. Shader replacements and cache keys are unchanged.

## Verification

- The 1.3.29 update was applied to the local install and its 992 packaged files were checked against the ZIP; existing settings and controls were preserved.
- The archive SHA-256 is published beside the update ZIP. The launcher's updater requires the published hash and GitHub asset digest to match before applying it.
- The source includes the 1.3.29 runtime snapshot and documents the exposed switches.

## Known limitations and not yet tested

- No long-session gameplay soak has yet verified that VRAM returns toward its starting level or that late-session frame pacing improves. The changes target the observed pressure mechanisms, but that result remains unverified.
- No matched gameplay comparison has established an FPS gain on the RTX 5070 or RTX 3060/3060 Ti. Driver-dependent placed-target selection is measured at runtime; the RTX 5070 path does not enable that placement.
- `LARP_ALIAS_TILES` and the geometry compaction path are gated to supported NVIDIA Windows resource layouts. Unsupported resource shapes retain the whole-resource path.
- If a regression appears, the new memory paths can be isolated with `LARP_ALIAS_TILES=0`, `LARP_ALIAS_SHARE_BY_NEED=0`, or `LARP_GEOMETRY_MOVES=0`; restore the adaptive margin with `LARP_VRAM_MARGIN_MB` unset. Existing saved settings are preserved by the update.
