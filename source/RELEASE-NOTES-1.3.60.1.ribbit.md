# Liveleek 1.3.60.1.ribbit

Windows x64. A launcher update with better mod pages. The game runs exactly as in 1.3.60: its files are the same, byte for byte, and your shaders are used again.

## What changed

- **Full mod pages.** A mod's page shows its author's description and up to six screenshots. Select a screenshot to enlarge it.
- **Icons and banners** in Discover, for the mods that have them.
- **WebP pictures** show too. The launcher reads them with the WebP support built into Windows. If your Windows has none, those pictures are left out.
- **Owner verified** on a mod's page means its developer proved on PortWatch that the project is theirs. It is not a check of its files.
- **A second source for the list.** The launcher now reads PortWatch's full list, and uses its plain one if the full one does not answer. The mods are the same.

Coming from a version before 1.3.60, you also get [its changes](https://github.com/vashle-da-best/liveleek/releases/tag/1.3.60.ribbit): about 13% more frames downtown on our test PC. Coming from a version before 1.3.58, the first start takes much longer than usual, often 10 to 20 minutes or more. Let it finish.

## Installation

New here: run **Install-Liveleek.exe**, or extract **FULL** and run Setup from it. Already installed: use **Updates → Check for updates** in the launcher, or apply **UPDATE** there with its SHA-256. Settings, saves, mods and your own DLLs stay as they are. Setup is not code-signed, so Windows may ask before running it.

## Credits

The mod list, descriptions and pictures come from [PortWatch](https://portwatch-vi.xyz/mods/) and the mods' authors. Benchmark mode is based on [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and the rbench contributors. The flight and route are by the VIrage Team, and the script hook is by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, and its results cannot be compared with rbench's. The licences are in `licenses/benchmark`, and the source is `Liveleek-benchmark-source-1.3.60.1.ribbit.zip` below.
