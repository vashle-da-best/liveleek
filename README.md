# Liveleek

<p align="center"><img src="Liveleek-logo.png" alt="Liveleek" width="560"></p>

Liveleek is a Windows x64 launcher and NVIDIA-focused build of the [LarpCity Xbox Series compatibility layer](https://github.com/larpcity/larp). Choose a Series X or Series S profile, tune display and NVIDIA rendering options, and keep saves and shader caches on the drives you choose. This release is **1.3.14.kangaroo**.

[Download the release](https://github.com/vashle-da-best/liveleek/releases/tag/1.3.14.kangaroo) · [Launcher guide](docs/liveleek-launcher.md) · [Patch notes and known issues](RELEASE-NOTES-1.3.14.kangaroo.md) · [Runtime options](docs/environment-variables.md)

## First run

1. Download the **FULL** ZIP and check it against the published SHA-256. Extract the entire ZIP into a writable folder.
2. Run **Install Liveleek.exe** beside the extracted `Liveleek` folder. Confirm your existing installation or choose a game folder and a Liveleek destination in **Folders**. Supply your own compatible game files.
3. Review **Extras**. Setup offers Microsoft Edge WebView2 and the Visual C++ x64 runtime when needed. Optional choices include DLSS and SDL3. Downloads are verified before use. [Microsoft WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) · [Microsoft Visual C++ x64 runtime](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist)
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

To update manually, close the game and use **Updates → Apply update** with the **UPDATE** ZIP and its published SHA-256. Earlier Photino builds offering only **Verify checksum** can use the separate **UPDATER** ZIP or run Setup from the new FULL ZIP. See the [launcher guide](docs/liveleek-launcher.md#update-or-roll-back) for both paths.

## Source and credits

Liveleek is based on LarpCity, descended from VIctory and CNF's larp. This release adapts specific ideas from Vodka, including pressure-aware texture packing and bounded pipeline work. See the [source audit](docs/vodka-source-audit.md), [upstream notes](README-LarpCity.md), [source identity](SOURCE-COMMIT.txt), and [license](LICENSE).

The runtime uses Rust 1.98.1 on Windows x64 with Visual Studio C++ Build Tools and the Windows SDK. From the repository root, set `$env:LARP_BUILD = '1.3.14.kangaroo'` and run `cargo +1.98.1 build --locked --release -p larp`. The runtime output is `target/release/larp.exe`. Use the Windows x64 release's matching replacement shaders for a run. To publish the launcher from source, install the .NET 10 SDK and run `./launcher/Build.ps1 -OutputDirectory ./launcher-build`. This runs the launcher and Photino bridge self-tests.

To build Setup, run `./installer/Build.ps1 -OutputDirectory ./installer-build`. Pass a FULL ZIP and the resulting executable to `./installer/Package.ps1` to place Setup beside the packaged Liveleek folder and refresh the checksum.
