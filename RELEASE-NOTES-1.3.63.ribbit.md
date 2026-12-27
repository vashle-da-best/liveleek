# Liveleek 1.3.63.ribbit

Windows x64. Mods work together better, the launcher says which of them really ran, and the game needs a little less processor time.

Coming from 1.3.58 or later, the shaders you have are used again. Coming from an older version, the first start takes much longer than usual, often 10 to 20 minutes or more. Let it finish. Later starts are quick again.

## Mods

- **One window for Kerosene and VISE.** With both on, **F4** opens one window with a tab for each. **LB / RB** or **Ctrl+Tab** switches, and **F4** closes it. The menus stay the mods' own, so what their updates add is there too. `LARP_UNIFIED_MOD_MENU=off` gives each its own keys back.
- **Script mods start again.** Mods that VISE runs as scripts, such as VI Emotes, did not start where VISE's own setting had switched scripts off. Liveleek switches it on where a mod needs it. Holding the VI Emotes wheel key no longer closes its wheel, and VicePatch no longer skips the title screen.
- **My mods says what ran.** After a session you see which mods started, which did not, and the reason their loader's log gives.
- **Needed mods come along.** If a mod's own page says it needs another mod, that one is installed with it. The page says so first, and you can answer **Not needed**. Turning off a mod that others need asks first and names them.
- **Warnings before trouble.** Pages and My mods say when an author advises against using two mods together, when a mod is too old for another, when most reports say it does not work, and when it is archived. A warning never stops you.
- **Better share codes.** They keep your install types and the VISE mode, can be added to a profile you already have, and can be saved as a file. Codes with these extras need 1.3.63.
- **Mods go where something loads them.** Leonida Map Tracker and Kerosene Multiplayer are put where VISE loads them. When a mod changes between VISE's ViceHook and its own, its saves and settings go with it.
- **Multiplayer kept apart.** 6MP, Sawgrass, Brokestar and VI:MP never get your single-player mods. Your player name goes only into multiplayer mods' settings, and the file as it was before is kept.
- **VISE Manager.** Play from it works from any folder, checks your saves first and says why when it cannot start.

## Launcher

- It no longer freezes while it prepares a large mod, and **Stop** works then.
- **Game files** has a new row on keeping Windows Defender from removing Liveleek, and the [launcher guide](docs/liveleek-launcher.md#if-windows-defender-removes-liveleek) has the steps for getting a removed file back.

## Performance

- Seven small savings of processor time that change nothing in the picture. On our test PC (RTX 5070, 5800X3D) a frame on a fast drive takes about 0.3 ms less with 4x frame generation and 0.6 ms less without it. Where the graphics card is the limit you may see no difference. `LARP_SMALL_WINS=0` turns them off.

See [Runtime options](docs/environment-variables.md) for the full variable list.

## Installation

New here: run **Install-Liveleek.exe**, or extract **FULL** and run Setup from it. Already installed: use **Updates → Check for updates** in the launcher, or apply **UPDATE** there with its SHA-256. Settings, saves, mods and your own DLLs stay as they are. Setup is not code-signed, so Windows may ask before running it.

## Credits

The mod list, descriptions and pictures come from [PortWatch](https://portwatch-vi.xyz/mods/) and the mods' authors. Benchmark mode is based on [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and the rbench contributors. The flight and route are by the VIrage Team, and the script hook is by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, and its results cannot be compared with rbench's. The licences are in `licenses/benchmark`, and the source is `Liveleek-benchmark-source-1.3.63.ribbit.zip` below.
