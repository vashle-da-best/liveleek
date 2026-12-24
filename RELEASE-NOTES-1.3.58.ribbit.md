# Liveleek 1.3.58.ribbit

Windows x64. This update makes the game faster and steadier, adds a benchmark mode and brings a new launcher layout.

> **The first start after this update takes much longer than usual, often 10 to 20 minutes or more.** The game's shaders have to be prepared again for the new version. Let it finish. Later starts are quick again.

## Measured

A fast drive through the city, flown three times with each version on the same PC with the same settings and save. RTX 5070 12 GB, Ryzen 7 5800X3D, 3440x1440, Series X profile, ray tracing on, DLSS Balanced, Ray Reconstruction and 4x frame generation. The rates are the game's own frames, without generated ones.

| | 1.3.54.1 | 1.3.58.ribbit |
| --- | --- | --- |
| Average | 19.6 fps | 25.5 fps (+30 %) |
| Typical frame | 49 ms | 39 ms |
| Longest hitch in the three flights | 1.26 s | 0.13 s |

The fast drive is the heaviest part of the route. The whole benchmark averages 29.2 fps on this PC. Other hardware will gain more or less, and nothing here was measured on other graphics cards.

## Faster and steadier

- The lighting, the longest piece of the processor's work in a frame, is prepared by threads of its own beside the rest: two when the game may use 12 processor threads or more, one below that.
- The game's longest tasks are taken first, and binding a shader's inputs does less work.
- Hot shaders are smaller, and look up what they read less often.
- Free card memory for new map pieces is found the quick way. Before, the world could stand still for seconds at a time on processors with few cores while pictures went on.
- The graphics driver's background shader work is held to one processor thread, out of the game's way.
- NVIDIA's DLSS library is readied beside the game's start instead of before it.
- Prepared shaders are kept and used again more reliably from one start to the next.
- From the second start on, shaders commonly met in play are loaded before the city appears. New places could stop the game for a second or more each. Loading takes about half a minute longer.
- The streamed texture store makes room for new areas when it is full instead of stopping.

## Picture

- The shadows of leaves are fixed.
- Frame generation could tear the picture as a car came past you from behind. The motion that caused it is now corrected, and the tear was not seen again in our test pictures.

## Launcher

- **New layout.** The window resizes and remembers its place, settings are real switches with a search, and a short tour shows where things are. A classic window remains for PCs where the new one cannot run, and it can set up what the full launcher needs.
- **Benchmark mode.** It flies a fixed route with your settings, closes the game, shows the result and suggests settings if it ran poorly. Press **Download benchmark** first to fetch the save it needs from its own page.
- **Saves from other builds** can be found and copied, with a backup.
- **Crash reports.** If the game crashes, the launcher says why as far as it can tell and offers a small log with private details removed. Nothing is sent by itself.
- **Pre-release versions** can be switched on under Updates.

## Fixed

- Closing the game with Alt+F4, or from Task Manager, ends it cleanly.
- Your player name is applied properly.

## Known

- While driving, the swap between a tree's distant and close model can be noticed: the distant one lets less light and background through.
- The game can stop for about a second just as the city appears.
- On processors with 4 cores the world can still stand still for a second or so at a time.
- One crash inside the graphics driver was seen in some 200 test flights, and could not be repeated. If you meet one, the launcher's crash report helps to find it.
- Setting up WebView2 from the classic window was not tried on a PC without it.

## Installation

New here: run **Install-Liveleek.exe**, or extract **FULL** and run Setup from it. Already installed: use **Updates → Check for updates** in the launcher, or apply **UPDATE** there with its SHA-256. Settings, saves, mods and your own DLLs stay as they are. Setup is not code-signed, so Windows may ask before running it.

## Credits

Benchmark mode is based on [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and the rbench contributors. The flight and route are by the VIrage Team, and the script hook is by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, and its results cannot be compared with rbench's. The licences are in `licenses/benchmark`, and the source is `Liveleek-benchmark-source-1.3.58.ribbit.zip` below.
