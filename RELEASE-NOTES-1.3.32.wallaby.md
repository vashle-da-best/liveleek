# Liveleek 1.3.32.wallaby

Windows x64. This is the latest release. It carries forward the 1.3.31 launcher and VRAM-management work and adds a CPU-side heap-upload improvement ported from Vodka. Treat it as a VRAM-focused preview: it has been exercised in a gameplay session but has not had a long soak test or a matched Windows FPS comparison. See **Verification** and **Known limitations** below.

## Why

When the layer stages GPU heap uploads it coalesces many small copies into fewer, larger ones. Vodka (#669) reported that this coalescing rescans the whole owned-range list for every gap, which is wasteful once many earlier ranges have already been consumed. 1.3.32 ports the upstream fix: while coalescing, GPU-owned ranges that ended before the current gap are skipped instead of rescanning the list. The change is purely CPU-side and the bridging rule is unchanged — a gap bridges only when no GPU-owned range intersects it.

## Main changes

- **Heap-upload coalescing skips expired ranges.** Ported from Vodka #669. The upstream microbenchmark cut 5,000 reorder-and-coalesce calls from 149.54 ms to 91.89 ms at 2,000 ranges (Apple M5 Pro). Vodka's earlier bundled build regressed gameplay FPS, so this revision isolates the upload-coalescing change and leaves the rest of the 1.3.31 memory work untouched.
- **Everything from 1.3.31 is kept.** MVFG retirement and depth-pass sizing (#6863), alias-pool tile mapping, streamed-geometry chunk moves, the wider adaptive VRAM margin, `LARP_KEPT_ORDER`, and the reworked alias share-by-need savings gate. Shader replacements and cache keys are unchanged.

## Verification

- The `larp-gpu` crate test suite passes: 1,144 passed, 0 failed, 65 ignored. One pre-existing `draw.rs` concurrency stress test failed once under load and passed on five isolated reruns; it is unrelated to this change.
- The runtime and launcher are stamped `1.3.32.wallaby`, and the packaged binaries contain no private Windows username paths.
- The package was verified in a throwaway install root: all payload hashes matched, a wrong checksum was rejected, the rollback backup and protected files were preserved, and re-applying the update is idempotent.
- A ~29-minute ray-tracing-on session at 3440x1440 ran clean: no errors or crashes, VRAM management healthy (kept-order store holding ~339–348 MB, no starved or under-pressure frames), and ~24 fps at session end, in line with 1.3.29.

## Known limitations and not yet tested

- No long-session gameplay soak has yet verified that VRAM returns toward its starting level across a full session.
- No matched gameplay comparison has established an FPS effect on Windows hardware; the upstream result is a CPU-side microbenchmark, not a gameplay measurement.
- The runtime and launcher are the 1.3.32 workspace builds. The source snapshot shipped with this release contains the committed vodka #669 heap-upload port; the build tree additionally carried in-progress VRAM working-tree changes (card-memory, host-memory, mip and kept-order rework) that are not part of the committed snapshot.
- Two benign log observations from the test session: a one-off pair of present-queue warnings about six seconds into startup under heavy load (they do not recur), and an exit-time "insufficient system commit" while serializing the pipeline library that recovered and completed.
- If a regression appears, the 1.3.31 memory paths can still be isolated with `LARP_ALIAS_TILES=0`, `LARP_ALIAS_SHARE_BY_NEED=0`, or `LARP_GEOMETRY_MOVES=0`; restore the adaptive margin with `LARP_VRAM_MARGIN_MB` unset. Existing saved settings are preserved by the update.