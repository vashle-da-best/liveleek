# Liveleek 1.3.59.ribbit

Windows x64. A small update for the launcher and Setup. The launcher no longer uses more and more memory while it is open, and Setup can be read with Windows' display scaling.

Coming from 1.3.58, the shaders you have are used again. Coming from an older version, the first start takes much longer than usual, often 10 to 20 minutes or more. Let it finish. Later starts are quick again.

## Launcher

- **Memory.** The launcher sent its whole page to its own window more than once a second, and that memory was never given back. After a search for saves the page held every save found: on a PC with over 200 of them it grew to about 5 GB while left open. It now sends only what changed. In a two-minute test on the Play page after such a search, the old launcher sent 10.1 million characters and the new one 4,400.
- **What's new** opens once after an update.
- **Updates** shows whether you have the latest version. Beside it is a list of every public version, newest first. Choose one to read what it changed, and install a newer one below its notes.
- With a controller, long notes can be scrolled.

## Setup

- **Display scaling.** With Windows' scaling above 100 %, Setup's text grew and the boxes around it did not, so most of it was cut off. Everything is now sized together, and the window always fits the screen.

## Game

- The game's reverb no longer does its full work on silent sound. It sounds the same: the output is identical, sample for sample.
- Reads from the disk leave out what is already in memory.
- Ray-traced leaves and fences need less setup when many come up at once, and freed map pieces are found faster.

These make less work for the processor and the disk. Our test drives showed no clear change in the average frame rate, so do not expect a faster game from this update.

## Known

- While driving, the swap between a tree's distant and close model can be noticed: the distant one lets less light and background through.
- The game can stop for about a second just as the city appears.
- On processors with 4 cores the world can still stand still for a second or so at a time.
- One crash inside the graphics driver was seen in some 200 test flights, and could not be repeated. If you meet one, the launcher's crash report helps to find it.

## Installation

New here: run **Install-Liveleek.exe**, or extract **FULL** and run Setup from it. Already installed: use **Updates → Check for updates** in the launcher, or apply **UPDATE** there with its SHA-256. Settings, saves, mods and your own DLLs stay as they are. Setup is not code-signed, so Windows may ask before running it.

## Credits

Benchmark mode is based on [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and the rbench contributors. The flight and route are by the VIrage Team, and the script hook is by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, and its results cannot be compared with rbench's. The licences are in `licenses/benchmark`, and the source is `Liveleek-benchmark-source-1.3.59.ribbit.zip` below.
