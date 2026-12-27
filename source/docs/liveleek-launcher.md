# Liveleek launcher guide

## Install

Extract the **FULL** ZIP and run **Install Liveleek.exe** beside the extracted `Liveleek` folder. Close the game and existing launcher first. **Welcome** recognizes an installed copy. **Folders** lets you confirm where your game is and where Liveleek should go. **Extras** offers WebView2, Visual C++ x64, DLSS and SDL3 when applicable. Keep the Microsoft dependencies enabled if Setup offers them on a new PC. Select **Install**, then **Open Liveleek**. Setup shows a separate warning if a component could not be installed. Shortcuts are optional.

The installer skips unchanged package files and backs up changed files. It preserves existing settings, controls, saves, caches, logs and optional DLSS files. Choose a short destination if Windows reports a path-length error.

## Play

Choose Xbox Series X or Xbox Series S in the profile selector. Check the readiness message, output resolution, pacing target and upscaler/frame-generation summary, then select **Play Game**. Open **Settings → Launch** to change ray tracing. The custom title bar supports drag, minimize, maximize, restore and close. With a supported controller, use the D-pad or stick to move focus and A to activate a control.

## Benchmark

**Benchmark** on the Play page flies a fixed route through the city with your current settings and then closes the game. It takes about 20 minutes. Mods are off for the run and your saves are not touched.

The first time, press **Download benchmark**. The save it starts from is published by PoolBoyVI and is fetched from its own page, because it is not part of Liveleek. You can also use a copy of one of your own saves. The result shows the frames per second of each part of the route. If the run was slow, it suggests settings and says what each one costs in picture quality. Nothing changes unless you choose it, and you can undo it there.

Benchmark mode is based on [rbench](https://github.com/PoolBoyVI/rbench). Liveleek's edit is not an official rbench version, and its results cannot be compared with rbench's.

## Settings

- **Launch** sets console profile, ray tracing, output resolution, window mode, display, host pacing, title frame cap, upscaling quality, DLSS model preset, frame generation and Ray Reconstruction. Host pacing controls the runtime. Use the **Windows display** shortcut to set the monitor's OS refresh rate. Title frame cap applies to the game's base frames. Generated frames can raise the displayed rate above the base rate.
- **Performance** controls card and stream budgets, cache warmup and mip eviction policy. Start with profile defaults, then change one setting when diagnosing a problem. Manual budgets are targets and do not guarantee a maximum process memory or VRAM usage.
- **Game** exposes the title's supported settings. **Advanced** accepts per-launch environment overrides. **Controls** manages the controller and keyboard mapping.
- Fresh installs start with upscaling, frame generation, adaptive texture pressure and Ray Reconstruction disabled. To use DLSS, add the supported production DLLs under the DLSS folder, select DLSS, then restart the game. To try Ray Reconstruction, enable RT and DLSS first, add `nvngx_dlssd.dll`, then enable the Ray Reconstruction option. If NGX rejects it, check **Activity** for the fallback reason.
- Updating keeps saved settings and Advanced overrides. If you previously enabled an experiment, turn it off in the launcher or remove its entry under **Advanced** to return to the release defaults.

With adaptive texture pressure enabled, Liveleek can temporarily lower streaming targets during sustained VRAM pressure. Set `LARP_STREAM_SQUEEZE=0` in **Advanced** to disable that response while keeping texture pressure enabled. Hitch recording is off by default. Enable it with `LARP_HITCH_LOG=1` when needed.

## Setup and Game files

**Setup** detects hardware and offers optional Windows/NVIDIA setup actions. Review each action before applying it. Actions marked as administrator-level can cause a UAC prompt. Set your actual VRAM when entering it manually. Use a current driver and verify the dedicated GPU in Windows Graphics settings if the wrong adapter starts.

**Game files** points the launcher to the game folder, cache, pipeline cache, saved data, logs, temporary files, DLL folders and controls. Relative paths resolve inside the Liveleek install. Use a fast drive with room for shader and pipeline files. To move a cache, close the game, copy it to the new path, then change the path in the launcher. Back up the **Data** directory and `liveleek.json` before migrating. Keep saved data separate from disposable caches.

## Activity and troubleshooting

- **Ready to play** checks the runtime, selected game executable, replacement shaders and DLLs needed for the chosen rendering options.
- If the launcher fails to open, confirm WebView2 Evergreen x64 is installed and the ZIP was extracted. If `larp.exe` reports a VC runtime DLL error, install Microsoft's x64 redistributable.
- A cold cache or a driver change can trigger shader and pipeline work. Check **Activity** and leave the cache in place between launches. For a bug report, include the build number, GPU and driver, profile, RT/upscaler/FG settings, and a log from the affected session. Remove private paths or account details before sharing.
- For a baseline on older RTX cards, try Series S at 1080p, automatic budgets and frame generation off. If a long session slows down, save the log with the time when the drop started. Release notes list the current memory and verification limits.

## If Windows Defender removes Liveleek

Liveleek is not signed, and every update is a program Windows has not seen before. Defender sometimes takes that for a virus and moves `Liveleek.exe` or `bin\larp.exe` to quarantine, usually right after an update. Liveleek then does not open, or says a file is missing.

**Stop it happening: exclude the Liveleek folder**

1. Open **Windows Security** from the Start menu and select **Virus & threat protection**.
2. Under **Virus & threat protection settings**, select **Manage settings**.
3. Scroll down to **Exclusions** and select **Add or remove exclusions**.
4. Select **Add an exclusion → Folder** and choose your Liveleek folder, the one with `Liveleek.exe` in it.

Choose only that folder, never a whole drive or your Downloads folder, and leave Defender switched on. If you move Liveleek, remove the old exclusion and add the new folder.

**Get a removed file back**

1. In **Windows Security → Virus & threat protection**, select **Protection history**.
2. Open the entry and check that the file it names is inside your Liveleek folder and that you got Liveleek from its own GitHub releases page.
3. Select **Actions → Restore**. Add the exclusion as well, or it can be removed again.

If the entry cannot be restored, run **Install-Liveleek.exe** from the latest release and point it at your install. It puts missing files back and keeps your settings, saves and caches.

**What this means for mods.** Defender no longer checks anything in an excluded folder, and that includes the mods Liveleek downloads into it. Only install mods you trust. To check one yourself, right-click its download outside the Liveleek folder and select **Scan with Microsoft Defender**. If Defender names a mod's file and not one of Liveleek's own, don't restore it until its author has confirmed the file is theirs.

Another antivirus program has its own list of exclusions or exceptions. Windows Security's list does not apply to it.

## Crashes

If the game crashes, the launcher opens a window that says why as far as it can tell. It offers a small log with user names and private paths removed. You can copy it, open a report on GitHub with it, or close the window. Nothing is sent by itself.

## Update or roll back

The launcher checks the latest GitHub release for up to four seconds on startup. After an update it opens what is new once. **Updates** shows whether you have the latest version and lists every public version, newest first: choose one to read its notes. **Updates → Get pre-release versions** adds early versions to that check. It is off unless you switch it on. The prompt lets you download and install, skip just that version, or defer. It verifies the **UPDATE** ZIP before applying it and reopening Liveleek. Use **Updates → Check for updates** to check immediately or disable **Check at start** to check manually. A manual alternative is below.

1. Download the **UPDATE** ZIP and the corresponding SHA-256 file. Close the game.
2. In **Updates**, browse to the unopened ZIP, paste the 64-character hash and select **Apply update**. Confirm closing the launcher. The helper verifies the archive and managed file hashes before replacing files.
3. Earlier Photino versions with **Verify checksum** only can extract the separate **UPDATER** ZIP. The included `Install-Update.ps1` starts the matching updater after the game and launcher close. See the README inside that ZIP for the command and arguments.
   - Or run **Install-Liveleek.exe** (Setup 2.0) from the latest release and point it at your install. It downloads the newest release and updates the install in place, keeping your settings, saves and caches. Use Setup if your build predates automatic updates, if the launcher cannot update itself, or if it opens in its classic window because WebView2 is missing. Setup installs WebView2 and the Visual C++ runtime when they are missing.
4. If something regresses, close the game and launcher and restore the backed-up package files from the `liveleek-update-backup-*` directory, or extract the earlier full ZIP to a separate folder and point it to your game and data. Keep the chosen save, cache, and optional DLL directories intact.

## Mods

Open **Mods** to discover entries, manage installed versions and switch profiles. The global switch starts on with no profile selected. Close the game before changing the switch or active profile. See the [Mods guide](mods.md) for sharing and repair.
