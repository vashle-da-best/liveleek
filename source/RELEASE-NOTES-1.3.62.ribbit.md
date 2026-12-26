# Liveleek 1.3.62.ribbit

Windows x64. Simultaneous **VISE + Kerosene** co-existence without dual-hook Frame Generation lag, plus dynamic mod classification, `.7z`/`.rar` archive extraction, an **Install as** override dropdown, companion/pre-launch app support (such as **6MP**), and SHA-256-verified external installers.

Coming from 1.3.58, 1.3.59, 1.3.60, 1.3.60.1 or 1.3.61, the shaders you have are used again. Coming from an older version, the first start takes much longer than usual, often 10 to 20 minutes or more. Let it finish. Later starts are quick again.

## What changed

- **VISE + Kerosene co-existence without major lag.** Previously, enabling both VISE and a mod bundling `mods/ViceHook.dll` (such as Kerosene) loaded two `ViceHook.dll` copies simultaneously, installing duplicate script-thread hooks and a transparent Direct2D overlay window that kicked D3D12 out of Independent Flip under DLSS Frame Generation (causing ~10–12× higher `driver background` CPU overhead and ~10–13 base FPS). Liveleek now prevents dual-loading at both the launcher and runtime levels:
  - **VISE Bridge mode (default / recommended):** suppresses duplicate `mods/ViceHook.dll` and routes ViceHook `.asi` mods and their data through VISE's single `ViceHook.dll` bridge (`plugins/`) and DX12 overlay.
  - **Standalone ViceHook mode (fallback toggle in My mods):** keeps `mods/ViceHook.dll` and `mods/*.asi`, while turning off VISE's duplicate root `ViceHook.dll` and `plugins/vise-menu.asi` so Kerosene owns `F4`.
  - **Runtime duplicate-host guard (`LARP_ALLOW_DUPLICATE_VICEHOOK`):** `larp.exe` checks whether `ViceHook.dll` is already loaded or staged by VISE in the active profile root and skips loading a second copy automatically (`LARP_ALLOW_DUPLICATE_VICEHOOK=1` overrides this).
- **Dynamic 3-tier mod classification.** Every mod in **Discover** is automatically classified from curated recipes, release assets, and description/README keywords into its install method (`Runtime mod`, `VISE plugin`, `VISE script`, `VISE package`, `Proxy / ReShade`, `Stream / Texture pack`, `Companion app`, `Installer`, or `Server only`) with a visible badge and 1-line explanation.
- **"Install as" override dropdown.** Every mod detail page now includes an **Install as** dropdown defaulting to `Auto (detected: …)`, letting players override the detected install type before installing — or change it and click **Re-apply layout** on an already-installed mod. Choices persist per-mod in the profile.
- **Native `.7z`, `.rar`, and `.tar.*` extraction.** Beyond `.zip`, Liveleek now unpacks `.7z`, `.rar`, `.tar.gz`, `.tgz`, `.tar.zst`, `.tar.xz`, and `.tar.bz2` releases using Windows' built-in `bsdtar` (`tar.exe`) with two-pass path-traversal and symlink checks before writing any files.
- **Companion / Pre-launch apps (e.g. 6MP).** Standalone launchers and companion tools stage cleanly into `<profile>\tools\<id>\` (outside `live\`) and integrate with **Play**:
  - **Launch game via this app (handoff, e.g. 6MP):** prepares your mod profile and starts the companion launcher with `LARP_MOD_PROFILE`, `LARP_GAME_DIR`, and `LIVELEEK_RUNTIME_EXE` set instead of spawning a second `larp.exe`.
  - **Run before starting game:** starts the companion first (skipping if already running), with an optional *Close when game exits* toggle.
  - **Manual launch only:** adds a 1-click **Launch** button in My mods and on the mod page.
- **1-click SHA-256-verified external installers.** Releases shipping `.exe`/`.msi` installers download and SHA-256-verify in one click, then open an explicit confirmation prompt with the checksum and a 1-click **Copy profile folder** shortcut before running the installer.

See [Runtime options](docs/environment-variables.md) for the full variable list.

## Installation

New here: run **Install-Liveleek.exe**, or extract **FULL** and run Setup from it. Already installed: use **Updates → Check for updates** in the launcher, or apply **UPDATE** there with its SHA-256. Settings, saves, mods and your own DLLs stay as they are. Setup is not code-signed, so Windows may ask before running it.

## Credits

The mod list, descriptions and pictures come from [PortWatch](https://portwatch-vi.xyz/mods/) and the mods' authors. Benchmark mode is based on [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and the rbench contributors. The flight and route are by the VIrage Team, and the script hook is by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, and its results cannot be compared with rbench's. The licences are in `licenses/benchmark`, and the source is `Liveleek-benchmark-source-1.3.62.ribbit.zip` below.
