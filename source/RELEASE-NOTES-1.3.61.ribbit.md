# Liveleek 1.3.61.ribbit

Windows x64. Less waiting on both the graphics card and the processor, and background shader tuning now uses idle processors when there is room.

Coming from 1.3.58, 1.3.59, 1.3.60 or 1.3.60.1, the shaders you have are used again. Coming from an older version, the first start takes much longer than usual, often 10 to 20 minutes or more. Let it finish. Later starts are quick again.

## Speed

Frame times and base frames per second on our test PC (RTX 5070, 3440x1440, RT on, DLSS + 4x FG) in the same folder with a warmed shader cache:

| Place | 1.3.60 | 1.3.61 | Change |
|---|---|---|---|
| Coast (2 flights) | 28.0 fps (35.7 ms) | 28.4 fps (35.2 ms) | +0.4 fps (-0.5 ms) |
| Fast drive (2 flights) | 26.8 fps (37.4 ms) | 27.0 fps (37.1 ms) | +0.2 fps (-0.3 ms) |
| House (1 flight) | 28.9 fps (34.6 ms) | 30.7 fps (32.6 ms) | +1.8 fps (-2.0 ms) |
| Wet street (1 flight) | 30.6 fps (32.7 ms) | 31.4 fps (31.8 ms) | +0.8 fps (-0.9 ms) |

Frames made by frame generation are not counted. Where the graphics driver has not yet finished its background shader tuning (such as a fresh install folder), letting its threads use idle processors (`LARP_D3D12_BACKGROUND=spare`) added another 0.5 to 0.8 ms gain at the coast in later runs on our test PC. Other PCs will differ.

## What changed

- **Zeroing shared textures by a clear instead of a copy (`LARP_ZERO_CLEAR`).** Pooled textures that only compute shaders write are now cleared through an unordered access view instead of copied full of zeros. The bytes are the same, the picture looked identical in the moments we compared, and zeroing drops from ~0.6 ms to ~0.01 ms of card time a frame. Copy layouts for textures that stay copies are kept per thread instead of re-queried each fill (`LARP_ZERO_LAYOUTS`).
- **Driver background shader work uses spare processors (`LARP_D3D12_BACKGROUND=spare`, now the default).** The driver's background shader tuning carries over from one start to the next, and holding it to one processor delayed that gain. It now stays on one processor whenever the processor is busy or the process is narrowed, and only uses spare processors while the card is what frames wait for and at least three processors stand idle. `LARP_D3D12_BACKGROUND=hold` restores the 1.3.58–1.3.60 single-processor hold.
- **Less lock contention on recording threads.** Small announcements up to 1 KiB on the mapped fed heap wait only on their 128-byte lane instead of a shared 64 KiB stripe (`LARP_HEAPFEED_SMALL`, cutting culling-wave waits from ~9 ms to ~1 ms on the fast drive). Threads waiting on a shared table rewrite bind without re-taking the lock (`LARP_TABLE_WAITERS`), and texture-level locks and view-record reads spin briefly before sleeping (`LARP_MIP_LOCK`, `LARP_RECORD_WAIT`).
- **OMM view-heap state fix.** Opacity micromap bakes now clear the cached title view-heap note after binding their own heap so passes behind them never reference a heap that is no longer bound.
- **Launcher and mod pages.** Includes all 1.3.60.1 launcher changes (full PortWatch mod descriptions, screenshots, icons, banners and WebP support) plus updated switch descriptions for the new runtime options. See [Runtime options](docs/environment-variables.md).

## Known

- While driving, the swap between a tree's distant and close model can be noticed: the distant one lets less light and background through.
- The game can stop for about a second just as the city appears.
- On processors with 4 cores the world can still stand still for a second or so at a time.
- One crash inside the graphics driver was seen in some 200 test flights, and could not be repeated. If you meet one, the launcher's crash report helps to find it.

## Installation

New here: run **Install-Liveleek.exe**, or extract **FULL** and run Setup from it. Already installed: use **Updates → Check for updates** in the launcher, or apply **UPDATE** there with its SHA-256. Settings, saves, mods and your own DLLs stay as they are. Setup is not code-signed, so Windows may ask before running it.

## Credits

The mod list, descriptions and pictures come from [PortWatch](https://portwatch-vi.xyz/mods/) and the mods' authors. Benchmark mode is based on [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and the rbench contributors. The flight and route are by the VIrage Team, and the script hook is by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, and its results cannot be compared with rbench's. The licences are in `licenses/benchmark`, and the source is `Liveleek-benchmark-source-1.3.61.ribbit.zip` below.
