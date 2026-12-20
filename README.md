# Liveleek

<p align="center"><img src="Liveleek-logo.png" alt="Liveleek" width="560"></p>

Liveleek is a Windows x64 launcher and NVIDIA-focused build of the [LarpCity Xbox Series compatibility layer](https://github.com/larpcity/larp). Choose a Series X or Series S profile, run the built-in **Hardware Optimization Wizard** to auto-tune settings for your GPU, CPU, and RAM, and keep saves and shader caches on the drives you choose. The latest release is **1.3.43.bunny**.

[Download the release](https://github.com/vashle-da-best/liveleek/releases/latest) · [Launcher guide](docs/liveleek-launcher.md) · [Patch notes and known issues](RELEASE-NOTES-1.3.43.bunny.md) · [Runtime options](docs/environment-variables.md)

## Join the fluxer: https://fluxer.gg/OA2xEDKf

> [!NOTE]
> **1.3.43.bunny is the latest release.** The update ZIP preserves existing settings, saves, caches, logs and optional GPU DLLs. Because this release ships the **D2 DXIL shader optimizer**, **Hardware Early-Z recovery**, and **4 new/updated compute replacement shaders**, expect a one-time shader cache re-warm on first launch. All debug/diagnostic flags (including `LARP_D3D12_DRED` and `LARP_PREP_ZONES`) are **off by default**. See the [1.3.43.bunny release notes](RELEASE-NOTES-1.3.43.bunny.md) for the full changelog and test results.

## What's new since 1.3.32.wallaby

- **Hardware Auto-Detect & Optimization Wizard (Setup 2.1 + Launcher).** Automatically detects your GPU (RTX 50/40/30/20, GTX 16/10, AMD RX, Intel Arc), VRAM, ReBAR, CPU, RAM, display resolution/Hz, and Windows Developer Mode. Applies tailored advanced optimizations for RTX 20-series+ / modern GPUs, warns and applies low-end RT-off fallbacks for GTX 10-series/legacy cards, offers hypothetical base FPS presets (**without Frame Generation**, showing both 60 FPS and 30 FPS choices on capable hardware), configures Frame Generation, and offers one-click Windows Developer Mode enablement.
- **NVIDIA Ada / Blackwell Hardware OMM (`LARP_RT_OMM_REPLACE=1`) & Static BLAS Compaction (`LARP_RT_OWN_COMPACTION`).** Uses DXR 1.2 Opacity Micromaps on RTX 40/50 and compacts static prebuilt BLASes (~40–50% smaller static BVH footprint, higher RT/L2 cache hit rate) on discrete NVIDIA GPUs.
- **D2 DXIL Shader Optimizer (`LARP_SHADER_D2`) & Hardware Early-Z Recovery (`LARP_EARLY_DEPTH_RECOVER`).** Adds 5 DXIL compiler passes (barrier pruning, LDS bounds elimination, wave-uniform simplification, loop-invariant + dominating G-buffer descriptor/CBV CSE, memory fence coalescing), pixel discard deduplication, and `ForceEarlyDepthStencil` recovery.
- **4 Compute Replacement Shaders (`bin/shader-replace/`).** WaveMatch ray-binning (`6d7fe7745ab9c6d8`), optimized `FinalGather` (`2dc364df5d3278b8`, `940c2635dc1312f4`), and Wave32 `TemporalGI` (`34fb51b8a0312e82`) for higher GPU driving FPS.
- **RT Hang Fixes & RTX 50xx Stability.** Fixes missing `TRIANGLES` UAV barriers, restores title BLAS build order with full WAW/WAR/RAW hazard tracking, splits >65,535-group direct and indirect compute dispatches, fixes NPC fade flicker under DLSS FG, disables Windows 11 EcoQoS throttling, and disables D3D12 background driver shader work when Windows Developer Mode is active.
- **CPU, Memory & VRAM Hardening.** Root Signature 1.1 constant-cache promotion, lock-free draw pipeline lookup, O(1) `Sent` bitmasks, commit-pressure guard + pressure-gated texture page decommit, file-backed >512 MiB pipeline library streaming, cold PSO LRU eviction, and LLVM Profile-Guided Optimization (`-Ctarget-cpu=x86-64-v3`).
- **Miami Vice Warmup Screen & 4th F9 Full/Dev Stats Overlay.** Aspect-ratio-aware warmup backdrop with bouncing color-cycling XII logo, Press-A hold after warmup, and an expanded developer telemetry overlay.

The full breakdown across all 11 iterations (`1.3.33`–`1.3.43.bunny`) is in the [1.3.43.bunny patch notes](RELEASE-NOTES-1.3.43.bunny.md).

## First run

1. Download **Install-Liveleek.exe** (Setup 2.1) from the [latest release](https://github.com/vashle-da-best/liveleek/releases/latest) and run it. You can also use the **FULL** ZIP, which includes Setup. Setup checks GitHub for the newest release, downloads it, and installs it only after it matches the published SHA-256.
2. On **Welcome**, confirm that you will use **your own rip of the game, made from a copy you own**. Liveleek does not include, download or link to game files. On **Folders**, choose your game folder and a Liveleek destination.
3. On **Optimize**, Setup detects your GPU, CPU, RAM, monitor, and Windows Developer Mode status, shows hypothetical base FPS estimates (without Frame Generation), lets you choose a target base framerate (60 FPS or 30 FPS where supported, or low-end RT-off optimizations with a warning on GTX 10-series / non-RT cards), choose Frame Generation, and optionally enable Windows Developer Mode for steadier D3D12 performance.
4. On **Extras**, Setup pre-selects the NVIDIA DLSS / Frame Generation / Ray Reconstruction DLLs matching your Optimize choices, and always installs the Microsoft Edge WebView2 Runtime and the Visual C++ x64 runtime when missing (you accept Microsoft's license terms there). Downloads are verified before use. [WebView2 license](https://developer.microsoft.com/microsoft-edge/api/eula/webview2) · [Visual C++ runtime license](https://visualstudio.microsoft.com/license-terms/vs2022-cruntime/)
5. Select **Install**, then **Open Liveleek**. You can re-run the guided wizard anytime inside the launcher under **Setup → Hardware Wizard**, or fine-tune individual switches under **Settings**.

## Rendering and optional DLLs

A fresh launcher profile created without the wizard starts with DLSS and frame generation off; the **Hardware Optimization Wizard** automatically configures them for your GPU and pre-selects the required DLLs during Setup. NGX is the standard NVIDIA backend when DLSS is enabled. All debug and diagnostic flags (`LARP_D3D12_DRED`, `LARP_HITCH_LOG`, `LARP_PERF_TRACE`, `LARP_PREP_ZONES`, Streamline verbose logs) are off by default. Existing saved settings carry forward on updates.

| Feature | Optional Windows x64 DLL | Default folder |
| --- | --- | --- |
| DLSS Super Resolution | `nvngx_dlss.dll` | `bin/dlss/` |
| DLSS Frame Generation | `nvngx_dlssg.dll` | `bin/dlss/` |
| DLSS Ray Reconstruction | `nvngx_dlssd.dll` alongside the Super Resolution DLL | `bin/dlss/` |
| FSR | `amd_fidelityfx_loader_dx12.dll` from a compatible runtime | `bin/fsr/` |
| Streamline | The production DLLs in the [Streamline guide](docs/streamline-runtime.md) | `bin/streamline/` |

Use production binaries from the vendor and choose a different DLL folder in **Game files** if needed. Setup can fetch NVIDIA's pinned production DLLs, or retain your existing files. RTX 20/30 series support DLSS Super Resolution; RTX 40 series adds DLSS Frame Generation (2×) and Hardware OMM; RTX 50 Blackwell adds 3×/4× Multi Frame Generation. [NVIDIA DLSS releases](https://github.com/NVIDIA/DLSS/releases) · [NVIDIA DLSS feature and hardware guide](https://www.nvidia.com/en-us/geforce/technologies/dlss/)

## Updating Liveleek

Liveleek checks for a newer GitHub release at startup. Choose whether to install, skip the version, or defer. The updater verifies the ZIP against the published SHA-256 and GitHub's asset digest before applying it, then reopens the launcher. Set **Updates → Check at start** to Off to disable the startup check.

To update manually, close the game and use **Updates → Apply update** with the **UPDATE** ZIP and its published SHA-256. See the [launcher guide](docs/liveleek-launcher.md#update-or-roll-back).

**Setup can also update an existing install.** Run **Install-Liveleek.exe** and point it at your install; it updates the files in place (leaving your existing `liveleek.json` untouched unless you explicitly toggle on re-optimizing in the Optimize step). Earlier Photino builds can also use the separate **UPDATER** ZIP.

**If GitHub is down**, Setup can install from a signed `liveleek-release.json` published elsewhere. Choose **Use a release file…** on the Welcome step. Setup accepts it only when the Liveleek developer's key signed it. See [installer/RELEASE-FILE.md](installer/RELEASE-FILE.md). Forks that publish their own builds can sign with their own key: see [installer/SIGNING.md](installer/SIGNING.md).

## Source and credits

Liveleek is based on LarpCity, descended from VIctory and CNF's larp. This release adapts and builds upon community improvements from `funk-larp`, `larp-rtx`, `vodka`, `tequila`, and `clancy-larp`, tailored and validated for NVIDIA D3D12/DXR hardware. See the [source audit](docs/vodka-source-audit.md), [upstream notes](README-LarpCity.md), [source identity](SOURCE-COMMIT.txt), and [license](LICENSE).

The runtime uses Rust 1.98.1 on Windows x64 with Visual Studio C++ Build Tools and the Windows SDK (for `dxc.exe` replacement shader compilation). From the repository root, set `$env:LARP_BUILD = '1.3.43.bunny'` and run `cargo build --release -p larp`. The runtime output is `target/release/larp.exe`, and compiled replacement shaders are emitted to `target/shader-replace/`. To publish the launcher from source, install the .NET 10 SDK and run `./launcher/Build.ps1 -OutputDirectory ./launcher-build` (runs both `--self-test` and `--web-self-test`).

To build Setup 2.1, run `./installer/Build.ps1 -OutputDirectory ./installer-build` (runs `--self-test` including Hardware Wizard and release-file signing verification). Pass a FULL ZIP and the resulting executable to `./installer/Package.ps1` to place Setup beside the packaged Liveleek folder and refresh the checksum.

## Research credits

Liveleek's changes are grounded in measured test sessions and published guidance from GPU, engine, and OS engineers. Thanks to the authors of:

**Ray Tracing, Hardware OMM, BLAS Compaction & DXIL Optimization (1.3.35–1.3.43)**
- NVIDIA: [DXR 1.2 Opacity Micromap (OMM) SDK & Best Practices](https://developer.nvidia.com/rtx/ray-tracing/micro-mesh), [Advanced API Performance: Ray Tracing & BLAS Compaction](https://developer.nvidia.com/blog/advanced-api-performance-ray-tracing/), [Advanced API Performance: Shaders](https://developer.nvidia.com/blog/advanced-api-performance-shaders/) (Early-Z / ZCULL, register pressure, uniform datapaths), and [Root Signature 1.1 Constant Cache Promotion](https://developer.nvidia.com/blog/advanced-api-performance-descriptors/).
- Microsoft DirectX Specs: [DirectX Raytracing (DXR) Functional Spec](https://microsoft.github.io/DirectX-Specs/d3d/Raytracing.html), [Opacity Micromaps](https://microsoft.github.io/DirectX-Specs/d3d/Raytracing.html#opacity-micromaps), [HLSL Shader Model 6.6/6.7 Helper Lane & Wave Ops](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_ShaderModel6_6.html), and [D3D12 Background Processing Mode](https://microsoft.github.io/DirectX-Specs/d3d/BackgroundProcessing.html).

**Streaming uploads off the frame (1.3.18–1.3.21)**
- Intel, [Sampler Feedback Streaming sample](https://github.com/GameTechDev/SamplerFeedbackStreaming): a separate copy queue and fence for streamed tiles.
- NVIDIA, [GDC 2017 DX12 case studies](https://developer.download.nvidia.com/assets/gameworks/downloads/regular/GDC17/DX12CaseStudies_GDC2017_FINAL.pdf) (The Division's streaming on a copy queue) and [Optimizing DX12 resource uploads with CPU-visible VRAM](https://developer.nvidia.com/blog/optimizing-dx12-resource-uploads-to-the-gpu-using-cpu-visible-vram).
- Khronos Vulkan tutorial: [transfer queues](https://docs.vulkan.org/tutorial/latest/Synchronization/Transfer_Queues_Streaming/01_introduction.html), [non-blocking uploads](https://docs.vulkan.org/tutorial/latest/Synchronization/Transfer_Queues_Streaming/02_non_blocking_uploads.html) and [synchronization and streaming](https://docs.vulkan.org/tutorial/latest/Building_a_Simple_Engine/Advanced_Topics/Synchronization_and_Streaming.html).
- Microsoft: [uploading texture data](https://learn.microsoft.com/en-us/windows/win32/direct3d12/upload-and-readback-of-texture-data), [ExecuteCommandLists](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12commandqueue-executecommandlists), [executing and synchronizing command lists](https://learn.microsoft.com/en-us/windows/win32/direct3d12/executing-and-synchronizing-command-lists), [DirectXTK12 ResourceUploadBatch](https://github.com/microsoft/DirectXTK12/wiki/ResourceUploadBatch).
- AMD GPUOpen: [GDC 2016, D3D12 Right On Queue](https://gpuopen.com/download/GDC_2016_D3D12_Right_On_Queue_final.pdf) and [Anatomy of the Total War Engine, part 3](https://gpuopen.com/learn/anatomy-total-war-engine-part-3/). NVIDIA: [Advanced API Performance: CPUs](https://developer.nvidia.com/blog/advanced-api-performance-cpus/) and [Command Buffers](https://developer.nvidia.com/blog/advanced-api-performance-command-buffers/).
- Epic: [texture streaming configuration](https://dev.epicgames.com/documentation/en-us/unreal-engine/texture-streaming-configuration-in-unreal-engine) and [metrics](https://dev.epicgames.com/documentation/en-us/unreal-engine/texture-streaming-metrics-in-unreal-engine). Unity: [asynchronous texture and mesh uploads](https://docs.unity3d.com/Manual/LoadingTextureandMeshData.html).

**Locks, priorities, memory & Setup (1.3.14–1.3.32)**
- Microsoft: [priority inversion](https://learn.microsoft.com/en-us/windows/win32/procthread/priority-inversion), [residency](https://learn.microsoft.com/en-us/windows/win32/direct3d12/residency), [memory management strategies](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-management-strategies), [WebView2 distribution guide](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution), and [Visual C++ redistributable guide](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files).
- AMD GPUOpen: [D3D12 Memory Allocator](https://gpuopen.com/d3d12-memory-allocator/) and [GPU upload heaps](https://gpuopen.com/learn/using-d3d12-heap-type-gpu-upload/). NVIDIA: [Advanced API Performance: Memory and Resources](https://developer.nvidia.com/blog/advanced-api-performance-memory-and-resources).


portwatch-verify-rwi13dsxbab7
