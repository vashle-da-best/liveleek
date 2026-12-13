# Liveleek

<p align="center"><img src="Liveleek-logo.png" alt="Liveleek" width="560"></p>

Liveleek is a Windows x64 launcher and NVIDIA-focused build of the [LarpCity Xbox Series compatibility layer](https://github.com/larpcity/larp). Choose a Series X or Series S profile, tune display and NVIDIA rendering options, and keep saves and shader caches on the drives you choose. This release is **1.3.10.kangaroo**.

[Download the release](https://github.com/vashle-da-best/liveleek/releases/tag/1.3.10.kangaroo) · [Launcher guide](docs/liveleek-launcher.md) · [Patch notes and known issues](RELEASE-NOTES-1.3.10.kangaroo.md) · [Runtime options](docs/environment-variables.md)

## First run

1. Download the **FULL** ZIP and its SHA-256 from Releases. Extract the ZIP into a writable folder. The package includes the launcher, compatibility runtime, replacement shaders, and supporting redistributables. Supply your own compatible game files.
2. Use a current Windows x64 installation, an up-to-date NVIDIA driver, [Microsoft Edge WebView2 Evergreen x64](https://developer.microsoft.com/en-us/microsoft-edge/webview2/), and the [Visual C++ x64 redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist). The launcher bundles its .NET runtime.
3. Open `Liveleek.exe`. In **Game files**, select the folder containing `game_scarlett_master.exe`, its archives, and its data. Keep `bin/larp.exe` beside the supplied `bin/shader-replace` directory.
4. In **Settings → Launch**, pick the profile, display, window mode, and resolution. For an RTX 3060 or 3060 Ti, Series S at 1080p is a starting point. Use Automatic budgets first and watch **Activity** for the game log.
5. On **Play**, check the selected profile and readiness, then press **Play Game**. Keep the shader and pipeline caches between sessions so they can be reused.

## Rendering and optional DLLs

A fresh launcher profile has DLSS and frame generation off. Ray Reconstruction, adaptive texture-pressure quality changes, and texture compaction are opt-in. NGX is the standard NVIDIA backend when DLSS is enabled. Streamline, profiling, and over-budget frame-generation recreation are opt-in. Your previous saved settings carry forward.

| Feature | Optional Windows x64 DLL | Default folder |
| --- | --- | --- |
| DLSS Super Resolution | `nvngx_dlss.dll` | `bin/dlss/` |
| DLSS Frame Generation | `nvngx_dlssg.dll` | `bin/dlss/` |
| DLSS Ray Reconstruction | `nvngx_dlssd.dll` alongside the Super Resolution DLL | `bin/dlss/` |
| FSR | `amd_fidelityfx_loader_dx12.dll` from a compatible runtime | `bin/fsr/` |
| Streamline | The production DLLs in the [Streamline guide](docs/streamline-runtime.md) | `bin/streamline/` |

Use production binaries from the vendor and choose a different DLL folder in **Game files** if needed. The release ZIPs leave those folders available for your own DLLs. The RTX 30 series supports DLSS Super Resolution. NVIDIA DLSS Frame Generation requires supported newer hardware, and 3×/4× Multi Frame Generation requires supported RTX 50 hardware. [NVIDIA DLSS releases](https://github.com/NVIDIA/DLSS/releases) · [NVIDIA DLSS feature and hardware guide](https://www.nvidia.com/en-us/geforce/technologies/dlss/)

## Updating Liveleek

Close the game. Use **Updates → Apply update** with the **UPDATE** ZIP and its published SHA-256. Liveleek closes while the updater replaces package files and keeps a rollback copy. Earlier Photino builds that only show **Verify checksum** can use the standalone updater in the separate updater ZIP. See the [launcher guide](docs/liveleek-launcher.md#update-or-roll-back) for both paths.

## Source and credits

Liveleek is based on LarpCity, descended from VIctory and CNF's larp. This release adapts specific ideas from Vodka, including pressure-aware texture packing and bounded pipeline work. See the [source audit](docs/vodka-source-audit.md), [upstream notes](README-LarpCity.md), [source identity](SOURCE-COMMIT.txt), and [license](LICENSE).

The runtime uses Rust 1.98.1 on Windows x64 with Visual Studio C++ Build Tools and the Windows SDK. From the repository root, set `$env:LARP_BUILD = '1.3.10.kangaroo'` and run `cargo +1.98.1 build --locked --release -p larp`. The runtime output is `target/release/larp.exe`. Use the Windows x64 release's matching replacement shaders for a run. To publish the launcher from source, install the .NET 10 SDK and run `./launcher/Build.ps1 -OutputDirectory ./launcher-build`. This runs the launcher and Photino bridge self-tests.
