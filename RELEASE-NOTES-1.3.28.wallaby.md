# Liveleek 1.3.28.wallaby (beta, untested)

> [!WARNING]
> **This is an untested pre-release.** It has passed the offline checks listed below but has **not been tested in gameplay**. The stable release is still **1.3.24.wallaby**; Setup and the launcher's automatic update install that one. Use this beta only if you want to help test the memory changes, and keep the backup the update makes.

Windows x64. Changes since **1.3.24.wallaby**. Builds 1.3.25 to 1.3.27 were test builds and were not published.

## Why

In an hour-long RT-on session on a 12 GB RTX 5070, the layer's "title memory copies" pool grew from 1.2 GB to 2.2 GB and never shrank, while the live copies' own bytes grew by only about 100 MB. Each added copy took a 64 KiB placement for about 18 KB of data. With the card's memory pinned at Windows' budget, Windows paged memory out and frames dropped.

## Main changes

- **Smaller copies on the card (`LARP_TIGHT_COPIES`, on).** Buffer objects' copies are placed with D3D12 tight alignment (`D3D12_RESOURCE_FLAG_USE_TIGHT_ALIGNMENT`, Agility SDK 1.618 and later) 256 bytes apart instead of 64 KiB each, in card heaps of their own. Each copy keeps 256 bytes of room past its end for constant views, and each heap keeps its last 64 KiB empty, because a root view has no size. A driver that does not report tight alignment tier 1 places copies as before. See the [DirectX specification](https://microsoft.github.io/DirectX-Specs/d3d/D3D12TightPlacedResourceAlignment.html).
- **Idle copies freed under pressure (`LARP_IDLE_COPY_RECLAIM`, on).** While the card's memory is at its budget, buffer copies that nothing holds and that have not been used for 10 seconds are released, least recently used first, up to 64 MiB a second. Their bytes stay in game memory, so a released copy is rebuilt and uploaded at its next use. This follows Microsoft's [residency guidance](https://learn.microsoft.com/en-us/windows/win32/direct3d12/residency): don't rely on the kernel's over-budget paging, and destroy unused objects.
- **A memory census in every log.** Once a minute, a `copies census` line reports the copies' pool, the copies alive, those alive outside the layer's table by age and holder count, the bytes placed tight, idle copies that could be released, those released, and those rebuilt within 30 seconds (released too early).
- **One placer for shared copy heaps (`LARP_MIRRORED_SLABS`, on).** Small mirrored buffers in PC memory keep their shared heaps, now through the same placer as the card's copies. That placer creates new heaps without holding its lock.
- **From the 1.3.25 and 1.3.26 test builds (video memory preview):**
  - Render-target backing sharing on 12 GB NVIDIA cards (`LARP_ALIAS_SHARE_12GB`).
  - Copy-slab accounting held until the D3D12 buffer is destroyed (`LARP_COPY_NATIVE_LIFETIME`).
  - Background reclaim of idle memory near the budget (`LARP_BACKGROUND_VRAM_RECLAIM`).
  - Isolated ray-tracing scratch heaps (`LARP_RT_SCRATCH_HEAPS`).
  - Ended descriptor views keep their type and dimension and are retired only after recorded lists finish. `LARP_TYPED_ENDED_NULLS` is removed because this is now always on.

Every switch is listed in [docs/environment-variables.md](docs/environment-variables.md) and on the launcher's **Advanced** page. If something looks wrong, set `LARP_IDLE_COPY_RECLAIM=0` first, then `LARP_TIGHT_COPIES=0`.

## Verification

- The runtime's library tests pass: 1,094 tests.
- A debug-layer hardware check on an RTX 5070 (Agility SDK 1.620) placed 338 copies with the new layout and gave each copy constant, shader-resource and unordered-access views. Every copy read back intact with no debug-layer errors.
- The update package was applied to a copy of an install and checked: every file hash, wrong-checksum refusal, rollback, and preserved settings, DLLs, logs, caches and shaders.
- The launcher's offline self-tests pass.

## Not yet tested

- Gameplay. No session has been played on 1.3.27 or 1.3.28.
- Other cards, including the RTX 3060 series and AMD and Intel GPUs. NVIDIA has not published tight-alignment support. Drivers without it fall back to the old placement.
- Whether releasing idle copies causes re-upload stutter. The census's "rebuilt within 30 s" count will show it.
