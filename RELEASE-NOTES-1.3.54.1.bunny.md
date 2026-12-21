# Liveleek 1.3.54.1.bunny

Windows x64. A hotfix for updating. The game runtime is the one of 1.3.54, unchanged.

## What was wrong

Updating from 1.3.43 or older to 1.3.52 or 1.3.54 stopped at:

> Unsupported update entry: bin/larp-compat.exe

Those launchers only accept files they know by name, and 1.3.52 added one they do not: the runtime for older CPUs. They stopped before changing anything, so no installation was damaged.

## How to update

Any one of these:

- **Updates in the launcher.** Check for updates again and install this version. The update no longer contains anything an older launcher refuses.
- **`Liveleek-Hotfix-1.3.54.1.exe`.** Close the game and Liveleek, run it, check the folder and press **Update Liveleek**. The whole update is inside it, so it downloads nothing.
- **FULL** with **Install Liveleek**, over the existing folder.

Settings, saves, mods, caches and your own DLLs stay as they are.

## Changes

- The older-CPU runtime now ships in `assets/runtime/`, which every older launcher accepts. On a CPU that needs it, the launcher puts it next to the game runtime.
- The launcher accepts runtime files it has never heard of, so a new one cannot stop an update again. If it cannot install a file, it says so and what to do instead.

## Verification and limitations

Public versions 1.3.10, 1.3.12, 1.3.14, 1.3.24, 1.3.28, 1.3.29, 1.3.32, 1.3.43, 1.3.52 and 1.3.54 were each updated twice from their FULL package: once with the older launchers' updater code, once with the hotfix. Every installed file was checked, and settings, saves, mods, caches and DLLs were unchanged. The older-CPU runtime was not run on such a CPU.

The hotfix is not code-signed, so Windows may ask before running it. Verify it against its `.sha256` file.
