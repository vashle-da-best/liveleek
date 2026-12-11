# Liveleek 1.2.85.koala — source

**Release:** [Download Liveleek 1.2.85.koala](https://github.com/vashle-da-best/liveleek/releases/tag/release)

<p align="center">
  <img src="Liveleek-logo.png" alt="Liveleek" width="672">
</p>

Liveleek is a community-maintained Windows build of the `larp` Xbox Series compatibility layer. This archive contains source code and project documentation only. It does not contain the game, game files, a compiled launcher, SDK runtime binaries, or a ready-to-run game package.

## What this fork is based on

Liveleek is built from **LarpCity's [`larp`](https://github.com/larpcity/larp)** repository. LarpCity is a fork of **[VIctory](https://github.com/Marvisak/VIctory)**; its initial source import records CNF's original `larp` commit `1c2a608` (`85b5b41a` in the LarpCity history). These names describe the source lineage: Liveleek is not the original CNF project, VIctory, or a binary repack of another fork.

The project has also incorporated or adapted individual fixes and ideas from community work. The upstream README and source comments credit **[Darner](https://github.com/tyr0nsur/Darner)**, DropItLikeItsHot's `larp-dilih`, GIMZZY's Larp v3.0.0 work, **[XCL](https://github.com/ivall/xcl)** as a behavioral reference, and other contributors. Those are specific ports or references, not additional runtime dependencies or wholesale merges. Check the relevant source comments, `README-LarpCity.md`, `SOURCE-COMMIT.txt`, and `LICENSE` for attribution and license details. The ZIP is a source snapshot and does not include the `.git` commit history.

### Source snapshot identity

- Product/build label: `1.2.85.koala`
- Source branch in the working checkout: `koala-85`
- Source commit: `98f8f263018235055c3fe61227f0ec9d282911b7`
- LarpCity common ancestor: `7c24b49b3ecb252393a9cce9dc21b18e5b36b869`
- License: GPL-3.0-or-later; retain the license and existing copyright/attribution notices when redistributing modified source.

The `.koala` suffix is Liveleek's build label. Cargo's internal crate version remains `0.1.0`; it is not the product version. This is a versioned branch snapshot, not a mirror of the current LarpCity `main`; use the source commit above to reproduce this build.

## What is included in this build

The compatibility layer translates the title's console-facing APIs and GPU work for a Windows PC runtime. The source includes the LarpCity codebase and Liveleek's tracked changes. Notable work in this build includes bounded, lower-memory serialization of driver pipeline libraries, stable shader-cache identity when optional performance tracing is enabled, and opt-in timing traces for slow presents, DirectStorage status calls, and texture waits. The complete changes are in the git history and source; these notes do not claim a measured frame-rate gain on every PC.

The source also includes the existing command-line tool, settings UI, Series S and Series X launch profiles, shader translation and replacement pipeline, storage/audio/input support, and diagnostics documented by LarpCity. Refer to the linked project guides instead of copying undocumented settings from another fork.

## Settings and cache locations

For ordinary use, prefer the included Liveleek launcher and its settings controls. The compatibility layer also supports its command files and `settings.ini` configuration. The full and version-specific setting lists are in [`docs/environment-variables.md`](docs/environment-variables.md), with setup and path details in [`docs/setup-and-quickstart.md`](docs/setup-and-quickstart.md).

- **Console profile:** `series-s.cmd` and `series-x.cmd` select the corresponding compatibility profile. They are different runtime configurations, not graphics-quality presets that automatically fit every GPU.
- **Per-title settings:** persistent layer settings live under `data\\<title id>\\settings.ini`; title graphics options are in `options.ini`. The in-game settings menu can change supported settings live.
- **Cache:** `LARP_CACHE_DIR` selects the root for derived data such as translated shaders and images. This can be deleted to rebuild derived data, though doing so may trigger shader/pipeline work again.
- **Pipeline cache:** `LARP_PIPELINE_CACHE_DIR` moves only the compiled pipeline cache. If you move its directory, copy its contents too or the game may rebuild them.
- **Saved data:** `LARP_DATA_DIR` selects persistent data such as saves and settings. Keep this separate from disposable cache data and back it up before changing paths.
- **Overrides:** `LARP_*` environment variables override defaults; for settings with an equivalent `settings.ini` value, the docs say which takes precedence. Changes marked restart-required need a restart.
- **Diagnostics:** optional flags are described in the same reference. Enable only the particular diagnostic you need; tracing can affect timing and disk use.

## Why `1.2.85.koala` Should Be Tested (Evidence & Findings)

### 1. It Solves `1.2.84`'s Biggest Shutdown Failure — and Already Survived a 52-Minute Series X + RT Soak
* **What was found in `1.2.84.koala`:** In [liveleek-20261211-202836-755.log](file:///F:/GTA%206/Whiplash/Larp/update-v1.2.3.panda/Liveleek/logs/liveleek-20261211-202836-755.log), the shutdown pipeline-library save failed with `memory allocation of 4876507040 bytes failed` (`4.54 GiB`). The old writer allocated an entire second `4.54 GiB` `Vec` on top of D3D12’s serialization buffer right when Windows commit was nearly full (`68,835 / 70,584 MB`).
* **What was fixed in `1.2.85.koala` (`0fb51405` + `98f8f263`):** Replaced double-buffering with streaming writes, added a system-commit headroom check (`256 MiB` reserve), and added a memory-mapped **temporary-file serialization fallback** (`WritableBlob`) that keeps the previous cache intact if anything fails.
* **What the logs showed:**
  * In a 17-minute isolated pre-fallback run ([series-x-defer-on-held.log](file:///F:/GTA%206/Whiplash/Larp/update-v1.2.85.koala/playtest/logs/series-x-defer-on-held.log)), the new guard caught D3D12 asking for **`4,870,370,550` bytes (`4.54 GiB`)** against **`1,875,283,968` bytes (`1.75 GiB`)** of free Windows commit, prevented the OOM, preserved the prior cache, and exited cleanly.
  * In the subsequent **52-minute live `1.2.85.koala` run** ([liveleek-20261211-224922-830.log](file:///F:/GTA%206/Whiplash/Larp/update-v1.2.3.panda/Liveleek/logs/liveleek-20261211-224922-830.log) — Series X, RT On, `3440x1440`, DLSS Performance, 4× FG), it flushed the **`4.54 GiB`** graphics pipeline cache **twice cleanly** (`4,876,434,146` B post-warmup and `4,876,765,180` B at shutdown) with **0 fatal errors, 0 OOM failures, 0 `DEVICE_REMOVED` hangs, and 0 queue memory-wait misses** (down from **16** warnings in `1.2.84`).

### 2. Broad Testing Is Needed to Exercise 4 Specific Things we Left Flagged
1. **Triggering the new file-backed `4.54 GiB` cache writer in real play:**
   In the 52-minute run, Windows commit headroom recovered just enough (`64,890 / 69,552 MB` right before exit, freeing slightly more as the game suspended) for the streaming in-RAM buffer to succeed—meaning the **file-backed fallback path (`98f8f263`) has passed native D3D12 unit tests (`library.rs`), not yet a real `4.54 GiB` low-commit shutdown in gameplay**. Testers on tighter commit budgets (16–32 GB RAM or smaller pagefiles) will validate this path under real pressure.
2. **Isolating what actually causes the remaining 100–1,140 ms hitches (`5a3f1bd8`):**
   `1.2.85.koala` introduces opt-in **`LARP_PERF_TRACE=1`**, and it already paid off immediately in a 17-minute trace run:
   * A **`704.5 ms` stall** had **`queue_events=0`**, proving it wasn't a queue sync wait—instead, the log pinpointed **`683 ms` blocked waiting on a non-retained graphics pipeline** alongside **`431` textures waiting up to `691.6 ms` for host copies**.
   * By contrast, the 52-minute run had `LARP_PERF_TRACE=0` by default, so its **`1.14 s` (`1,138.8 ms`) world-entry stall** and late-session **`388–588 ms` over-budget VRAM reclaim + FG recreate spikes** (after minute 41, when VRAM peaked at **`10,835 MB`** and heavy-scene median FPS dropped from **`33–39` base FPS** down to **`15.6–21` FPS**) didn't capture per-event blame. Having testers run `LARP_PERF_TRACE=1` (and `LARP_CARD_TIMES=1`) directly feeds us the data needed for `1.2.86`.
3. **Validating `LARP_KEEP_WORLD_LOAD` and `LARP_DEFER_LISTS` A/B comparisons:**
   we explicitly noted two untested levers from `1.2.85`: checking whether **`LARP_KEEP_WORLD_LOAD`** eliminates that `1.14 s` post-warmup world-entry hitch, and running the **matched `LARP_DEFER_LISTS=0` vs `1` A/B test** recorded as pending in [comparison.json](file:///F:/GTA%206/Whiplash/Larp/update-v1.2.85.koala/playtest/comparison.json).
4. **Locking in the one-time shader cache migration (`0fb51405` + `9bf773dc`):**
   `1.2.84` invalidated `87,349` warm pipeline keys on launch even though all `269` replacement shaders were identical to `1.2.83`. `1.2.85` fixes cache identity by hashing shader-translation inputs instead of the whole `larp.exe` binary (and excludes `LARP_PERF_TRACE` from the warm manifest). Testing `1.2.85` now completes that **one-time migration** on top of existing caches (`321,993` graphics / `15,401` compute stored) while keeping all **269 shader replacements** identical to `1.2.84`, so future test builds avoid unnecessary warmup resets.

### 3. Low Risk to Testers
* All **`269` shader replacements match `1.2.84.koala` byte-for-byte**, `Liveleek.exe` updater preserves `liveleek.json`, saves, and caches with automatic backup (`liveleek-update-backup-*`), and rolling back to `1.2.84` is one click in **Updates**.

**Why test Liveleek `1.2.85.koala`?**

`1.2.84` hit a sneaky shutdown bug: saving the **`4.54 GiB` D3D12 graphics pipeline cache** double-allocated the buffer and failed on `~4.8 GB` OOM when Windows system commit was tight, and runtime tweaks forced **`87,349` warm pipeline keys** to re-index even when zero shaders changed.

**`1.2.85.koala` fixes both and gives us real hitch telemetry:**
 - **Crash-free `4.54 GiB` cache saves:** Replaced double-allocation with a streaming writer + commit headroom guard + mapped temporary-file fallback (`98f8f263`). Already tested across a **52-minute Series X + RT On + 3440×1440 + DLSS Performance + 4× FG** session with **0 crashes, 0 OOM failures, 0 queue sync warnings**, and clean `4.54 GiB` cache flushes post-warmup and on exit.
 - **No more wasted warmups going forward:** Pipeline cache keys now track actual translation inputs instead of the whole binary, and toggling `LARP_PERF_TRACE` won't wipe warm keys. *(Does one final cache-key migration on first launch; all 269 shader replacements are unchanged from `1.2.84`.)*
**Built-in hitch X-ray (`LARP_PERF_TRACE=1`):** Already proved our worst **`704.5 ms` spike** in testing wasn't a queue wait at all—it was **`683 ms` spent waiting on a non-retained graphics pipeline** plus texture copy waits (`691.6 ms` max).

**What we specifically need tested in this build:**
1. **Low-commit / 16–32 GB RAM shutdowns** — confirm the new file-backed `4.54 GiB` cache fallback triggers cleanly on exit without losing your cache.
2. **Logs with `LARP_PERF_TRACE=1`** (plus optional `LARP_CARD_TIMES=1`) — especially around **world entry** (tracking a `1.14 s` post-warmup stall) and **30+ min open-world driving** where late-session VRAM over-budget reclaims triggered `388–588 ms` FG stalls on a 12 GB card.
3. **A/B logs** with `LARP_DEFER_LISTS` (`0` vs `1`) and `LARP_KEEP_WORLD_LOAD=1` on your hardware.

Safe to try on existing installs: `UPDATE.zip` keeps saves, config, and caches intact, backs up replaced files automatically, and can roll back cleanly to `1.2.84.koala`.

## Build from source on Windows

This checkout pins Rust `1.98.1` in `rust-toolchain.toml`. Use Windows 10/11 x64, Visual Studio 2022 C++ Build Tools, the Windows SDK, and `dxc.exe` as described in the upstream README's build section and [`CONTRIBUTING.md`](CONTRIBUTING.md). Some runtime SDK files and upscaler components are distributed separately and are not included in this source archive. Do not add proprietary SDK DLLs, game files, caches, or compiled output to the source repository.

From the repository root in PowerShell:

```powershell
cargo test --workspace
cargo check --workspace --features diagnostics
cargo build --release -p larp
```

The executable is emitted under `target\\release\\larp.exe`; shader replacements and runtime files must be available as documented in the upstream README's **Building from Source** section and the setup guide. A successful compile is not the same as an in-game compatibility test. Record the exact GPU, driver, operating system, profile, settings, and whether the game was actually tested when publishing a build.

## Attribution and legal notes

This is an unofficial community project. It is not affiliated with or endorsed by the game publisher, Microsoft, NVIDIA, AMD, or the upstream projects. Users must supply their own legally obtained game files. Preserve `LICENSE`, third-party notices, and source attribution. Review the licenses of any third-party runtime files separately; this source archive intentionally does not bundle them.

For upstream usage and contribution guidance see [`README-LarpCity.md`](README-LarpCity.md) and [`CONTRIBUTING.md`](CONTRIBUTING.md).


gary
