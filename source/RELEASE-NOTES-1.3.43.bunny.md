# Liveleek 1.3.43.bunny

Windows x64. This release is a major performance, stability, ray-tracing, and user-experience milestone on top of **1.3.32.wallaby**, incorporating eleven iterations (`1.3.33`–`1.3.43.bunny`) of NVIDIA-focused D3D12/DXR/DXIL engineering, LLVM Profile-Guided Optimization, an expanded warmup & developer stats overlay, and a brand-new **Hardware Auto-Detect & Optimization Wizard** in both the Launcher and **Setup 2.1**.

> **Note:** Because this release introduces the **D2 DXIL shader optimizer**, **Hardware Early-Z recovery**, and **4 new/updated compute replacement shaders**, expect a one-time shader cache re-warm on your first launch. All debug and diagnostic switches (`LARP_D3D12_DRED`, `LARP_D3D12_DEBUG`, `LARP_HITCH_LOG`, `LARP_PERF_TRACE`, `LARP_PREP_ZONES`, `LARP_AFTERMATH`) are **off by default**.

---

## Highlights — What's New Since 1.3.32.wallaby

### 1. Hardware Auto-Detect & Optimization Wizard (Launcher & Setup 2.1)
- **Automatic Hardware Detection:** Detects GPU vendor/architecture (RTX 50/40/30/20, GTX 16/10/legacy, AMD RX 9000/7000/6000/legacy, Intel Arc), dedicated VRAM, Resizable BAR / GPU Upload Heaps (via `larp.exe gpu-caps` + registry fallback), CPU model/cores/X3D tier, system RAM, primary display resolution & refresh rate, and Windows Developer Mode status.
- **Tiered Optimizations & Legacy Warning:**
  - Automatically configures tailored advanced options for all **RTX 20-series+ / RX 6000+ / Intel Arc** systems (enabling Hardware OMM only on RTX 40/50 Ada/Blackwell, ReBAR heaps where supported, VRAM-aware budgets, and tuned DirectStorage/memory switches).
  - Supports **GTX 10-series / GTX 16-series / non-RT GPUs** with a clear compatibility warning and low-end optimizations (Ray Tracing Off, screen-space ambient fallback, FSR upscaling, aggressive VRAM protection) to give older cards the best chance of running.
- **Hypothetical Base FPS Presets (Without Frame Generation):** Shows clearly labeled hypothetical base FPS estimates (without FG) until community benchmark telemetry is collected — presenting **both 60 FPS and 30 FPS** presets on 60-capable hardware, or 30 FPS / RT-Off presets on 30-tier machines.
- **Frame Generation & Windows Developer Mode:** Walks users through selecting Frame Generation (`Off`, `DLSS FG 2x`, `DLSS MFG 3x/4x` on RTX 50, `FSR FG 2x`, or built-in `MVFG 2x`) with live displayed-FPS estimates, plus one-click elevated **Windows Developer Mode** enablement (`AllowDevelopmentWithoutDevLicense=1`) so Liveleek can disable D3D12 background driver shader work during play.
- **Integrated Everywhere:** Available on first-time setup in **Setup 2.1** (`Optimize` step before `Extras`, automatically pre-selecting matching DLSS / DLSS-G / DLSS-D downloads) and anytime in the Launcher under **Setup → Hardware Wizard**.

### 2. Ray Tracing, Hardware OMM & GPU Stability
- **NVIDIA Ada / Blackwell Hardware OMM (`LARP_RT_OMM_REPLACE=1`):** Full DXR 1.2 Opacity Micromap (OMM) ABI, GPU mesh baking, and runtime integration for RTX 40 and RTX 50 cards (eliminating expensive alpha-tested foliage any-hit shaders).
- **Layer-Owned Static Prebuilt BLAS Compaction (`LARP_RT_OWN_COMPACTION`, default on for discrete NVIDIA):** Compacts static, non-updatable, non-OMM, layer-owned BLASes (~40–50% smaller static BVH footprint and better L2/RT cache hit rate) with atomic `Use` race protection.
- **DRED-Diagnosed RT GPU Hang Fixes:**
  - Added the missing UAV barrier between `TRIANGLES` `write_copies` and `BuildRaytracingAccelerationStructure`, serialized duplicate in-place `writes` ranges, clamped `DECODE`/`POSITIONS` dispatches to D3D12's 65,535-group limit with stride loops, and guarded empty `vertices == 0` uploads.
  - Preserved title BLAS build order by default (`LARP_RT_REORDER_BUILDS=1` opt-in) with full WAW/WAR/RAW `BatchHazards`, opt-in `LARP_RT_SCRATCH_RELOCATE`, bounded scratch fallback for missing-source rebuilds, and zero-cost RT DRED breadcrumbs.
- **RTX 50xx `nvlddmkm` 153 / `0x887A0006` Prevention:** Splits direct compute dispatches exceeding 65,535 groups in X, Y, or Z (`draw.rs`) and adds 3 >65k-group indirect compute hashes (`0f303afc7d91c03a`, `1a90e86251be0059`, `731a39171b568298`) to `OVER` (`indirect.rs`).

### 3. DXIL Shader Compiler & Compute Replacement Upgrades
- **D2 DXIL Optimization Suite (`LARP_SHADER_D2`, default all 5 passes on):**
  - `BARRIER` (prunes redundant fences/single-wave syncs), `LDSRANGE` (eliminates proven LDS bounds checks via interval + known-bits analysis), `WAVESPLIT` (simplifies wave-uniform ops and Wave64→Wave32 exchanges), `DESCHOIST` (hoists loop-invariant handles/CBVs + bounded dominating G-buffer descriptor/CBV CSE), and `MEMFENCE` (coalesces adjacent memory-only barriers), followed by post-D2 raw SRV load coalescing.
- **Hardware Early-Z / ZCULL Recovery (`LARP_EARLY_DEPTH_RECOVER`, default on):** Recovers `ForceEarlyDepthStencil` on provably clean late-tested pixel shaders, paired with pixel `discard(false)` and duplicate `discard(cond)` elimination.
- **4 High-Impact Compute Replacement Shaders (`bin/shader-replace/`):**
  - `6d7fe7745ab9c6d8`: Replaces two 4096-iteration ray-binning waterfall loops with two single-instruction `WaveMatch` calls.
  - `2dc364df5d3278b8` & `940c2635dc1312f4` (`FinalGather`) and `34fb51b8a0312e82` (`TemporalGI` Wave32): Replaces expensive GI compute passes (includes -51.9% Long Scoreboard stall fix, 2× SM occupancy, and Blackwell `0x8007000E` handle PHI fix).
- **NVIDIA Codegen & Correctness:** Native `div_f32` and bit ops, Wave32 uniform `readfirstlane` outside loops, hoisted `Shader::bound`, unconditional helper-lane guard on pixel `wave_reduce` and `v_readlane_b32`, wave-wide SSR pre-passes (fixing 4×4 blocky reflections on 32-lane NVIDIA GPUs), Aftermath LDS fault guard, and GFX10 FLAT/SCC/lane-copy hardening.

### 4. CPU, Memory, VRAM & Streaming Optimizations
- **Submission & Draw Hot Path:** Root Signature 1.1 `DATA_STATIC_WHILE_SET_AT_EXECUTE` constant-cache promotion, per-draw pipeline lock removal, `SetPipelineState` UAF race fix, O(1) `Sent` valid bitmask & branchless `carried_entry`, 2-way draw `Memo`, empty thin-list short-circuit, 32-dword inline root constant cache, ordered mixed barrier coalescing, and `pieces.rs` release/take accounting fix.
- **Memory, VRAM & Commit Stability:** Commit-pressure guard + deadlock fix, pressure-gated texture page decommit, idle upload/card heap reclaim, stale RT table trim, LRU eviction for cold graphics PSOs, file-backed streaming for >512 MiB pipeline libraries, mimalloc decommit on worker idle/post-warmup, and process working-set trim after bulk warmup.
- **OS, Audio & Visual Polish:** D3D12 `SetBackgroundProcessingMode(DISABLE_BACKGROUND_WORK)` when Windows Developer Mode is active (`LARP_D3D12_BACKGROUND=1` opt-out), Windows 11 EcoQoS execution-throttling opt-out, 64-bit XMA audio bit-reservoir + SIMD flush, 16-bit depth bias scaling, NPC quad-fade flicker / DLSS FG ghosting fix, and F10 menu FG pause.
- **Zero Debug Overhead by Default:** `LARP_D3D12_DRED`, `LARP_D3D12_DEBUG`, `LARP_HITCH_LOG`, `LARP_PERF_TRACE`, `LARP_AFTERMATH`, and `LARP_PREP_ZONES` (now auto-enabled only when `LARP_HITCH_LOG=1`) are all off by default.
- **Compiled with LLVM PGO & `-Ctarget-cpu=x86-64-v3`.**

### 5. Warmup Screen & Stats Overlay
- **Miami Vice Warmup Screen:** Custom ultrawide-aware wallpaper (zooming cleanly on 16:9 and non-21:9 aspect ratios), bouncing color-cycling XII logo across all monitor aspect ratios, and Press-A-to-continue hold after shader compilation finishes.
- **Expanded F9 Full/Dev Stats Overlay:** Added a 4th detailed telemetry mode showing frame-time percentiles, VRAM pool breakdown, PCIe shared memory, mip pager/eviction stats, RT/OMM state, and active optimization flags.

---

## Verification
- **Automated Tests:**
  - `larp-shader`: **293 passed, 0 failed** (including all D2/uniform-analysis passes and live RTX 5070 hardware validation tests).
  - `larp-gpu`: **1,216 passed, 0 failed**.
  - `larp-hle`: **437 passed, 0 failed**.
  - `Liveleek.exe` (`--self-test` & `--web-self-test`): **PASS** (covers Launcher UI bridge, settings persistence, and Hardware Wizard tier matrix + JSON round-trip).
  - `Install-Liveleek.exe` Setup 2.1 (`--self-test`): **PASS** (covers GitHub release parsing, signed release files, fresh/in-place installs, and Hardware Wizard presets).
- **Live Gameplay Session (RTX 5070 12 GB, Ryzen 7 5800X3D, 64 GB DDR4, 3440×1440, RT ON + Hardware OMM + DLSS Performance + 4× FG + RR):**
  - **39-minute session** (~22.8 min open-world gameplay after one-time full shader re-warm): **0 GPU hangs, 0 device removals, 0 crashes**, clean exit.
  - **Performance (measured with `LARP_D3D12_DRED=1` still active):** 25.6 fps base avg overall / **28.4 fps base avg** in the final 5 minutes (hitting **30–31.4 fps steady** driving/open-world, **42.1 fps peak**, **2.2–3.4 ms prep**), delivering **101.2 fps avg / 122.3 p90 / 143.1 max** displayed with 4× DLSS FG. Turning `LARP_D3D12_DRED` off (now the default) recovers additional GPU headroom.
- **Binary Hygiene:** `larp.exe`, `Liveleek.exe`, and `Install-Liveleek.exe` verified stamped `1.3.43.bunny` / Setup `2.1`, with zero private user paths and zero PGO-flush instrumentation markers.
