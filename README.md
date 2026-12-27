# Liveleek

<p align="center"><img src="Liveleek-logo.png" alt="Liveleek" width="560"></p>

Liveleek is a Windows x64 launcher and NVIDIA focused build of the [LarpCity compatibility layer](https://github.com/larpcity/larp). Choose Series X or Series S, configure rendering with the Hardware Wizard, manage mod profiles and choose where your saves and caches live. The current release is **1.3.63.ribbit**.

[Download the latest release](https://github.com/vashle-da-best/liveleek/releases/latest) · [Launcher guide](docs/liveleek-launcher.md) · [Mods guide](docs/mods.md) · [Patch notes](RELEASE-NOTES-1.3.63.ribbit.md) · [Runtime options](docs/environment-variables.md)

Join the [Fluxer community](https://fluxer.gg/OA2xEDKf).

## What's new

- **Mods that work together.** Kerosene and VISE share one F4 window, script mods start again, needed mods are installed along, and My mods says which mods really ran. See the [release notes](RELEASE-NOTES-1.3.63.ribbit.md).
- **VISE + Kerosene co-existence and universal mod classification.** VISE and ViceHook mods (like Kerosene) now run together without double-loading `ViceHook.dll` or stalling DLSS Frame Generation, and the Mods page dynamically classifies companion launchers (like 6MP), installers, and `.7z`/`.rar` archives with a per-mod **Install as** override dropdown. See the [release notes](RELEASE-NOTES-1.3.62.ribbit.md).
- **Faster shared-texture clears, idle-core shader tuning and lighter locks.** Shared compute textures are zeroed with a clear instead of a copy, background shader tuning uses idle processors when the card is the limit, and recording threads spend less time waiting on locks. See the [release notes](RELEASE-NOTES-1.3.61.ribbit.md).
- **Better mod pages.** Descriptions, screenshots, icons and banners from PortWatch, inside the launcher. See the [release notes](RELEASE-NOTES-1.3.60.1.ribbit.md).
- **More frames in the city.** The graphics card no longer makes needless copies: about 13% more frames downtown on our test PC, and nowhere slower. See the [release notes](RELEASE-NOTES-1.3.60.ribbit.md).
- **A launcher that stays small.** It no longer uses more and more memory while it is open. What is new opens once after an update, and Updates lists every version. See the [release notes](RELEASE-NOTES-1.3.59.ribbit.md).
- **Faster and steadier driving** since 1.3.58. Lighting work is prepared on threads of its own, hot shaders are smaller, and shaders commonly met in play are loaded before the city appears. Coming from an older version, the first start takes much longer than usual. See the [release notes](RELEASE-NOTES-1.3.58.ribbit.md).
- **Benchmark mode.** A fixed route flown with your settings, with a result and suggestions at the end. It is based on [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and its contributors. See the [launcher guide](docs/liveleek-launcher.md#benchmark).
- **A new launcher layout.** The window resizes, settings are real switches with a search, and saves from other builds can be found and copied.
- **Crash reports.** If the game crashes, the launcher says why as far as it can tell and offers a small log with private details removed.

## First run

1. Download **Install-Liveleek.exe** or the **FULL** ZIP from the latest release. Extract the ZIP before running Setup. Supply your own game files from a copy you own.
2. In Setup, choose the game and installation folders. Review the Hardware Wizard's suggestions and choose the settings you want. Setup installs required Windows runtimes when missing and offers optional GPU components.
3. Open Liveleek, check **Play**, choose Series X or Series S and select **Play Game**. Use **Settings** for display, rendering, performance and controls.
4. For mods, open **Mods → Discover**, review the author's information and install into a profile. See the [Mods guide](docs/mods.md).
5. If Windows Defender removes Liveleek, usually after an update, [exclude the Liveleek folder](docs/liveleek-launcher.md#if-windows-defender-removes-liveleek).

## Defaults and rendering

Fresh profiles use Series X, RT on, borderless display, a 60 FPS title cap and automatic card budget. Upscaling, frame generation, Ray Reconstruction, diagnostics and **Use more VRAM** start off. The Hardware Wizard can change rendering choices. Existing saved settings carry forward on updates.

The Mods switch starts on with no profile selected. Turning it off skips mod loading and retains your profiles. Existing mod folders remain available when no profile is selected.

| Feature | Optional Windows x64 DLL | Default folder |
| --- | --- | --- |
| DLSS Super Resolution | `nvngx_dlss.dll` | `bin/dlss/` |
| DLSS Frame Generation | `nvngx_dlssg.dll` | `bin/dlss/` |
| DLSS Ray Reconstruction | `nvngx_dlssd.dll` alongside the Super Resolution DLL | `bin/dlss/` |
| FSR | `amd_fidelityfx_loader_dx12.dll` | `bin/fsr/` |
| Streamline | See the [Streamline guide](docs/streamline-runtime.md) | `bin/streamline/` |

Use vendor production binaries. NGX is the standard NVIDIA backend. RTX 20 and 30 series support DLSS Super Resolution, RTX 40 adds frame generation, and RTX 50 supports multi frame generation. Available options depend on hardware.

## Updating

Close the game and use **Updates → Apply update** with the UPDATE ZIP and its SHA-256. The launcher can also check for releases at startup. Setup can update an existing installation and preserve settings, saves, caches and optional GPU files. See the [launcher guide](docs/liveleek-launcher.md#update-or-roll-back).

## Source and credits

Benchmark mode is an edit of [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and the rbench contributors, with the flight and route by the VIrage Team and the script hook by the ScriptHook VI contributors. It is not an official rbench version, and results cannot be compared with rbench's. Licences are in `licenses/benchmark`, and the source is a ZIP of its own on the release page.

Liveleek is based on LarpCity, descended from VIctory and CNF's larp. See [source identity](SOURCE-COMMIT.txt), [upstream notes](README-LarpCity.md), [source audit](docs/vodka-source-audit.md) and [license](LICENSE). The source is under `source/`.

For a Windows build, install Rust 1.98.1, Visual Studio C++ Build Tools and the Windows SDK. Set `$env:LARP_BUILD = '1.3.63.ribbit'` and run `cargo build --release -p larp` from the Rust workspace. The launcher and Setup use the .NET SDK. See `source/launcher/Build.ps1` and `source/installer/Build.ps1`.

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
