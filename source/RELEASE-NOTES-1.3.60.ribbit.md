# Liveleek 1.3.60.ribbit

Windows x64. More frames, most of all in the city. We found a mistake of our own that kept the graphics card waiting for no reason, and fixed it.

Coming from 1.3.58 or 1.3.59, the shaders you have are used again. Coming from an older version, the first start takes much longer than usual, often 10 to 20 minutes or more. Let it finish. Later starts are quick again.

## Speed

Average frames per second on our test PC (RTX 5070), over two flights of each version along the same route:

| Place | 1.3.59 | 1.3.60 | Change |
|---|---|---|---|
| Downtown | 27.0 | 30.6 | +13% |
| Wet street | 28.4 | 31.0 | +9% |
| Fast drive | 25.4 | 26.3 | +4% |
| House | 28.6 | 29.5 | +3% |
| Port road | 28.3 | 28.7 | +2% |
| Coast | 26.7 | 27.2 | +2% |

Frames made by frame generation are not counted. Both flights of 1.3.60 were faster than both flights of 1.3.59 at every place. Other PCs will differ. Where the processor holds the game back, expect less.

## What changed

- **No more needless copies on the graphics card.** Liveleek had lost track of how large some of the game's streamed buffers were. To be safe it copied small blocks out of them before every use, from about a hundred to over 1,500 times a frame, and the card had to wait around each copy. This was in every version since 1.3.27. Now the size is known, and the blocks are read where they are. The picture looked the same in the 30 moments we compared.
- **Sound** takes less work to decode on processors with AVX2. The output is identical, sample for sample.
- `LARP_PIECE_ROOM=0`, `LARP_OPUS_SIMD=0` and `LARP_XMA_IMDCT=0` bring the old ways back, should you need to compare. See [Runtime options](docs/environment-variables.md).

## Known

- While driving, the swap between a tree's distant and close model can be noticed: the distant one lets less light and background through.
- The game can stop for about a second just as the city appears.
- On processors with 4 cores the world can still stand still for a second or so at a time.
- One crash inside the graphics driver was seen in some 200 test flights, and could not be repeated. If you meet one, the launcher's crash report helps to find it.

## Installation

New here: run **Install-Liveleek.exe**, or extract **FULL** and run Setup from it. Already installed: use **Updates → Check for updates** in the launcher, or apply **UPDATE** there with its SHA-256. Settings, saves, mods and your own DLLs stay as they are. Setup is not code-signed, so Windows may ask before running it.

## Credits

Benchmark mode is based on [rbench](https://github.com/PoolBoyVI/rbench) by PoolBoyVI and the rbench contributors. The flight and route are by the VIrage Team, and the script hook is by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, and its results cannot be compared with rbench's. The licences are in `licenses/benchmark`, and the source is `Liveleek-benchmark-source-1.3.60.ribbit.zip` below.
