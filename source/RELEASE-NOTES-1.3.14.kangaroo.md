# Liveleek 1.3.14.kangaroo

Windows x64 release. Changes since **1.3.12.kangaroo**.

## Install Liveleek

Download the **FULL** ZIP and its SHA-256 file, extract the entire ZIP, then run **Install Liveleek.exe** beside the extracted `Liveleek` folder. Close any running game or launcher before updating an existing install.

1. **Welcome** shows whether Setup found an existing installation.
2. **Folders** lets you confirm your game directory and the Liveleek install location. Setup suggests `<game folder>/Liveleek` for a fresh install and warns if the selected install is newer.
3. **Extras** shows WebView2, the Visual C++ x64 runtime, and optional NVIDIA DLSS and SDL3 components. Choices reflect the hardware and files already present. Keep WebView2 and Visual C++ selected when Setup offers them for a new PC. The launcher uses WebView2, and `larp.exe` needs the Visual C++ runtime. Setup checks the vendor signatures or pinned hashes before using downloads.
4. **Install** copies the package, backs up replaced files, and skips identical files. Choose **Open Liveleek** when it finishes. Setup can add desktop and Start menu shortcuts. Existing settings, controls, saves, caches, logs, and DLSS files are preserved.

## Launcher updates

Liveleek now checks GitHub's latest release at startup, with a four-second timeout. You can install the offered update, skip that version, or defer. With your approval, it downloads the **UPDATE** ZIP, compares the published checksum with GitHub's asset digest and the downloaded file, applies the update, and reopens the launcher. The **Updates** tab includes **Check at start**, **Check for updates**, and manual ZIP installation. Earlier builds still support the separate **UPDATER** ZIP where needed. See the [launcher guide](docs/liveleek-launcher.md).

## Runtime changes

- **1.3.13** lowers the hitch recorder threshold to 45 ms and 1.2 times the running usual. The recorder still limits how often it logs, so it can sample shorter stalls during busy scenes.
- **1.3.14** places GPU-owned title-memory copies in separate card heaps from shorter-lived GPU buffers. This gives transient heaps a better chance of emptying and adds occupancy logging by heap type.
- Memory reclaim starts within 256 MiB of the Windows local VRAM budget. Reclaim logs now distinguish GPU-local buffer heaps from system-memory upload heaps.

## Verification and known issues

Launcher and installer offline tests cover update metadata, checksums, fresh copying, backup and preservation on updates. Installer vendor downloads, shortcut registration, and the automatic download-and-reopen flow still need an end-to-end run on a clean PC. Use a short install path on systems that enforce Windows' legacy path-length limit. Runtime improvements are still being evaluated for long sessions. Ray Reconstruction remains optional. RTX 3060 and 3060 Ti stability still needs broader testing.
