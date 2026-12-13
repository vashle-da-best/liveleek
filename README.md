# Liveleek

<p align="center"><img src="Liveleek-logo.png" alt="Liveleek" width="560"></p>

Liveleek is a Windows x64 launcher and NVIDIA-focused build of the [LarpCity Xbox Series compatibility layer](https://github.com/larpcity/larp). Choose a Series X or Series S profile, tune display and NVIDIA rendering options, and keep saves and shader caches on the drives you choose. This release is **1.3.24.wallaby**.

[Download the release](https://github.com/vashle-da-best/liveleek/releases/tag/1.3.24.wallaby) · [Launcher guide](docs/liveleek-launcher.md) · [Patch notes and known issues](RELEASE-NOTES-1.3.24.wallaby.md) · [Runtime options](docs/environment-variables.md)

> [!WARNING]
> **Beta: 1.3.28.wallaby is an untested pre-release.** It has passed the offline checks (library tests, package checks, a debug-layer check of the new memory placement on one RTX 5070), but it has **not been tested in gameplay**. It targets the video memory leak seen in long sessions on 12 GB cards. Setup and the launcher's automatic update still install the stable **1.3.24.wallaby**. To try the beta, download its UPDATE ZIP from the [1.3.28.wallaby pre-release](https://github.com/vashle-da-best/liveleek/releases/tag/1.3.28.wallaby) and use **Updates → Apply update**. Its new memory behaviour can be switched off with `LARP_IDLE_COPY_RECLAIM=0` and `LARP_TIGHT_COPIES=0`. See the [beta notes](RELEASE-NOTES-1.3.28.wallaby.md).

## What's new since 1.3.12

- **Mip uploads no longer run on the frame.** A dedicated thread records them and a dedicated copy queue sends them, following Intel's Sampler Feedback Streaming sample and The Division. In the test runs, the worst mip-recording spike fell from 31 ms to 2.7 ms. In the latest RT-on test session, no gameplay frame reached 100 ms.
- **Mip work cannot be starved.** A frame takes over stream work only after it has waited four presented frames or 500 ms.
- **Hitch reports explain stutter.** With `LARP_HITCH_LOG=1`, each hitch line breaks the time down by stage. The hitch log is now off by default.
- **Setup 2.0 is a standalone installer.** It downloads the latest release and verifies it, and it always installs WebView2 and the Visual C++ runtime when missing. If GitHub is down, it accepts a signed release file instead.
- **Launcher updates work.** Updates no longer shows the outdated "disabled" message.

The full list is in the [1.3.24 patch notes](RELEASE-NOTES-1.3.24.wallaby.md).

## First run

1. Download **Install-Liveleek.exe** from the [latest release](https://github.com/vashle-da-best/liveleek/releases/latest) and run it. You can also use the **FULL** ZIP, which includes Setup. Setup checks GitHub for the newest release, downloads it, and installs it only after it matches the published SHA-256.
2. On **Welcome**, confirm that you will use **your own rip of the game, made from a copy you own**. Liveleek does not include, download or link to game files. On **Folders**, choose your game folder and a Liveleek destination.
3. On **Extras**, Setup always installs the Microsoft Edge WebView2 Runtime and the Visual C++ x64 runtime when they are missing, because Liveleek needs both, and you accept Microsoft's license terms for them there. DLSS and SDL3 are optional. Downloads are verified before use. [WebView2 license](https://developer.microsoft.com/microsoft-edge/api/eula/webview2) · [Visual C++ runtime license](https://visualstudio.microsoft.com/license-terms/vs2022-cruntime/)
4. Select **Install**, then **Open Liveleek**. Setup can add desktop and Start menu shortcuts. For an existing install, it skips identical files and backs up replaced files while preserving your settings, controls, saves, caches, logs and DLSS files.
5. Check **Game files** and the readiness message on **Play**. Select Series X or Series S, choose your graphics settings, then press **Play Game**. Series S at 1080p and automatic budgets are a starting point on 8–12 GB cards.

## Rendering and optional DLLs

A fresh launcher profile has DLSS and frame generation off. Ray Reconstruction, adaptive texture-pressure quality changes, and texture compaction are opt-in. NGX is the standard NVIDIA backend when DLSS is enabled. Streamline, profiling, and over-budget frame-generation recreation are opt-in. Your previous saved settings carry forward.

| Feature | Optional Windows x64 DLL | Default folder |
| --- | --- | --- |
| DLSS Super Resolution | `nvngx_dlss.dll` | `bin/dlss/` |
| DLSS Frame Generation | `nvngx_dlssg.dll` | `bin/dlss/` |
| DLSS Ray Reconstruction | `nvngx_dlssd.dll` alongside the Super Resolution DLL | `bin/dlss/` |
| FSR | `amd_fidelityfx_loader_dx12.dll` from a compatible runtime | `bin/fsr/` |
| Streamline | The production DLLs in the [Streamline guide](docs/streamline-runtime.md) | `bin/streamline/` |

Use production binaries from the vendor and choose a different DLL folder in **Game files** if needed. Setup can fetch NVIDIA's pinned production DLLs, or it can retain your existing files. The RTX 30 series supports DLSS Super Resolution. NVIDIA DLSS Frame Generation requires supported newer hardware, and 3×/4× Multi Frame Generation requires supported RTX 50 hardware. [NVIDIA DLSS releases](https://github.com/NVIDIA/DLSS/releases) · [NVIDIA DLSS feature and hardware guide](https://www.nvidia.com/en-us/geforce/technologies/dlss/)

## Updating Liveleek

Liveleek checks for a newer GitHub release at startup. Choose whether to install, skip the version, or defer. The updater verifies the ZIP against the published SHA-256 and GitHub's asset digest before applying it, then reopens the launcher. Set **Updates → Check at start** to Off to disable the startup check.

To update manually, close the game and use **Updates → Apply update** with the **UPDATE** ZIP and its published SHA-256. See the [launcher guide](docs/liveleek-launcher.md#update-or-roll-back).

**Setup can also update an existing install.** Run **Install-Liveleek.exe** and point it at your install; it updates the files in place. Use Setup if your build predates the launcher's automatic updates, if the launcher cannot update itself, or if the launcher opens in its classic window because WebView2 is missing. Setup installs WebView2 as part of the update. Earlier Photino builds can also use the separate **UPDATER** ZIP.

**If GitHub is down**, Setup can install from a signed `liveleek-release.json` published elsewhere. Choose **Use a release file…** on the Welcome step. Setup accepts it only when the Liveleek developer's key signed it. See [installer/RELEASE-FILE.md](installer/RELEASE-FILE.md). Forks that publish their own builds can sign with their own key: see [installer/SIGNING.md](installer/SIGNING.md).

## Source and credits

Liveleek is based on LarpCity, descended from VIctory and CNF's larp. This release adapts specific ideas from Vodka, including pressure-aware texture packing and bounded pipeline work. See the [source audit](docs/vodka-source-audit.md), [upstream notes](README-LarpCity.md), [source identity](SOURCE-COMMIT.txt), and [license](LICENSE).

The runtime uses Rust 1.98.1 on Windows x64 with Visual Studio C++ Build Tools and the Windows SDK. From the repository root, set `$env:LARP_BUILD = '1.3.24.wallaby'` and run `cargo +1.98.1 build --locked --release -p larp`. The runtime output is `target/release/larp.exe`. Use the Windows x64 release's matching replacement shaders for a run. To publish the launcher from source, install the .NET 10 SDK and run `./launcher/Build.ps1 -OutputDirectory ./launcher-build`. This runs the launcher and Photino bridge self-tests.

To build Setup, run `./installer/Build.ps1 -OutputDirectory ./installer-build`. Its self-test lists the release-file signing keys the build trusts. Pass a FULL ZIP and the resulting executable to `./installer/Package.ps1` to place Setup beside the packaged Liveleek folder and refresh the checksum.

## Research credits

This build's changes since 1.3.12 come from measured test sessions, checked against published work by engine, GPU and OS developers. Thanks to the authors of:

**Streaming uploads off the frame (1.3.18–1.3.21)**
- Intel, [Sampler Feedback Streaming sample](https://github.com/GameTechDev/SamplerFeedbackStreaming): a separate copy queue and fence for streamed tiles.
- NVIDIA, [GDC 2017 DX12 case studies](https://developer.download.nvidia.com/assets/gameworks/downloads/regular/GDC17/DX12CaseStudies_GDC2017_FINAL.pdf) (The Division's streaming on a copy queue) and [Optimizing DX12 resource uploads with CPU-visible VRAM](https://developer.nvidia.com/blog/optimizing-dx12-resource-uploads-to-the-gpu-using-cpu-visible-vram).
- Khronos Vulkan tutorial: [transfer queues](https://docs.vulkan.org/tutorial/latest/Synchronization/Transfer_Queues_Streaming/01_introduction.html), [non-blocking uploads](https://docs.vulkan.org/tutorial/latest/Synchronization/Transfer_Queues_Streaming/02_non_blocking_uploads.html) and [synchronization and streaming](https://docs.vulkan.org/tutorial/latest/Building_a_Simple_Engine/Advanced_Topics/Synchronization_and_Streaming.html).
- Microsoft: [uploading texture data](https://learn.microsoft.com/en-us/windows/win32/direct3d12/upload-and-readback-of-texture-data), [ExecuteCommandLists](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12commandqueue-executecommandlists), [executing and synchronizing command lists](https://learn.microsoft.com/en-us/windows/win32/direct3d12/executing-and-synchronizing-command-lists), [DirectXTK12 ResourceUploadBatch](https://github.com/microsoft/DirectXTK12/wiki/ResourceUploadBatch) and the [background processing spec](https://microsoft.github.io/DirectX-Specs/d3d/BackgroundProcessing.html).
- AMD GPUOpen: [GDC 2016, D3D12 Right On Queue](https://gpuopen.com/download/GDC_2016_D3D12_Right_On_Queue_final.pdf) and [Anatomy of the Total War Engine, part 3](https://gpuopen.com/learn/anatomy-total-war-engine-part-3/). NVIDIA: [Advanced API Performance: CPUs](https://developer.nvidia.com/blog/advanced-api-performance-cpus/) and [Command Buffers](https://developer.nvidia.com/blog/advanced-api-performance-command-buffers/).
- [rtarun9, async copy in D3D12](https://rtarun9.github.io/blogs/async_copy) and [GameDev.net, CopyTextureRegion with a fence](https://gamedev.net/forums/topic/674104-d3d12-copytextureregion-with-a-fence/5267963/).
- Epic: [texture streaming configuration](https://dev.epicgames.com/documentation/en-us/unreal-engine/texture-streaming-configuration-in-unreal-engine) and [metrics](https://dev.epicgames.com/documentation/en-us/unreal-engine/texture-streaming-metrics-in-unreal-engine) (a per-frame streaming cap). Unity: [asynchronous texture and mesh uploads](https://docs.unity3d.com/Manual/LoadingTextureandMeshData.html). Unigine: [data streaming](https://developer.unigine.com/en/docs/2.16/principles/data_streaming/).

**Locks, priorities and starvation (1.3.20–1.3.23)**
- Microsoft: [priority inversion](https://learn.microsoft.com/en-us/windows/win32/procthread/priority-inversion). Raymond Chen's The Old New Thing: [SRWLock ownership](https://devblogs.microsoft.com/oldnewthing/20230623-00/?p=108371), [spinlocks and priority inversion](https://devblogs.microsoft.com/oldnewthing/20250407-00/?p=111054), [coalescing wake-ups](https://devblogs.microsoft.com/oldnewthing/20161121-00/?p=94755) and [WaitOnAddress lost wakes](https://devblogs.microsoft.com/oldnewthing/20201214-00/?p=104544). [rust-lang/rust#121956](https://github.com/rust-lang/rust/pull/121956) (Windows locks on WaitOnAddress).
- Scheduling background work: Wikipedia on [aging](https://en.wikipedia.org/wiki/Aging_(scheduling)) and [starvation](https://en.wikipedia.org/wiki/Starvation_(computer_science)); [OSTEP on condition variables](https://www.ece.villanova.edu/~rperry/os/ostep/Chapters/30-threads-cv.pdf); the [Unity](https://discussions.unity.com/t/how-to-avoid-long-running-background-jobs-being-executed-on-main-thread/874240) and [Rust](https://users.rust-lang.org/t/how-to-prevent-backgound-tasks-from-starving-main-tasks-in-rayon-threadpool/102786) forum threads on background tasks starving foreground work.
- Command lists: Microsoft on [ID3D12CommandAllocator::Reset](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12commandallocator-reset) and [recording command lists](https://learn.microsoft.com/en-us/windows/win32/direct3d12/recording-command-lists-and-bundles); GameDev.net threads on [allocator reset](https://gamedev.net/forums/topic/673336-dx12-m_commandallocator-62reset-is-necessary-every-frame/), [slow list resets](https://gamedev.net/forums/topic/715136-id3d12graphicscommandlistreset-can-take-long-time-sometime/5460023/) and [background thread priority](https://gamedev.net/forums/topic/499817-threads-and-vsync); [OpenJDK JDK-8374900](https://bugs.openjdk.org/browse/JDK-8374900).

**Video memory (1.3.14) and texture send (1.3.16)**, also summarized in [docs/texture-send-research.md](docs/texture-send-research.md)
- Microsoft: [residency](https://learn.microsoft.com/en-us/windows/win32/direct3d12/residency), [process residency budgets](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/process-residency-budgets) and [memory management strategies](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-management-strategies).
- AMD GPUOpen: [D3D12 Memory Allocator](https://gpuopen.com/d3d12-memory-allocator/), [GDC 2017, D3D12 and Vulkan Done Right](https://gpuopen.com/download/GDC2017-D3D12-And-Vulkan-Done-Right.pdf) and [GPU upload heaps](https://gpuopen.com/learn/using-d3d12-heap-type-gpu-upload/). NVIDIA: [Advanced API Performance: Memory and Resources](https://developer.nvidia.com/blog/advanced-api-performance-memory-and-resources).
- Epic forum reports on [D3D12 pool allocation freezes](https://forums.unrealengine.com/t/multi-second-freeze-in-fd3d12poolallocator-createnewpool-createcommittedresource-after-upgrading-to-5-5-4/2670404) and [upload heap stutter](https://forums.unrealengine.com/t/stutters-caused-by-fd3d12uploadheapallocator-allocuploadresource/2692005); Google Dawn's [residency manager](https://dawn.googlesource.com/dawn/+/757d153d54fda786fdfd882ba6d8d5ee44efab5b/src/dawn_native/d3d12/ResidencyManagerD3D12.cpp).

**Setup**
- Microsoft's [WebView2 distribution guide](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution) and [Visual C++ redistributable guide](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files).
