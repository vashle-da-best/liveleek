# Card memory and eviction: audit against Microsoft / NVIDIA / AMD guidance (2026-12-13)

Runs: `liveleek-20261213-124543-022.log` (1.3.2, RR off) and
`liveleek-20261213-145850-358.log` (1.3.7, RR on). RTX 5070, budget ~10.6 GB,
`--card-budget 10579`, DLSS performance 3440x1440, FG 4x, RT on.

## What the logs show

- With RR on, the first drop (04:03:59) happened while under budget: 9.4 of
  10.5 GB in use and the card 100% busy at ~27 fps. Not memory. The RR-off run
  sat at ~36-39 fps early in play, also 100% busy (different scenes; the RR
  cost is not isolated).
- The second step (16-22 fps) starts when use passes the budget (04:11).
  Shared memory rises 920 -> 1,048 MB at the same moment (demotion). Texture
  pressure fired (stage 1 04:12:01, stage 2 04:13:05). The emergency reclaim
  freed 196 MB, then 53 MB.
- The layer's cache is empty when over budget: kept mip textures 0-12 MB. The
  trim has nothing left to drop. Its counters (12-23k kept textures dropped
  and re-made between account lines) are churn, not relief.
- What grows is in classes nothing evicts:

  | pool (MB)           | RR off: 01:46 -> 02:00 | RR on: 04:12 -> 04:17 |
  |---------------------|------------------------|-----------------------|
  | title memory copies | 1232 -> 1608           | 1593 -> 1755          |
  | texture objects     | 2302 -> 2555           | 2603 -> 2612          |
  | ray tracing         | 788 -> 678             | 588 -> 664            |
  | in no pool          | 1656 -> 2095 (run)     | 2057 -> 2109          |
  | streamed textures   | 2141 -> 1430           | 1244 -> 1128          |

  The title's own streaming shrinks as the rest grows. During the RR-off
  run's 30-minute pause use stayed at 10,912 MB: nothing is given back.
- Title stream budget: `Automatic` -> "category target 2962 MB" for this card.
  The title's streaming class held 2.4-2.5 GB. The overshoot was 0.1-0.7 GB.

## Against the guidance

| Practice (source) | larp | Verdict |
|---|---|---|
| Stay at or under the budget; over-commit demotes whole heaps and slows everything in them (MS Residency; D3D12MA "optimal allocation") | target = budget - max(budget/16, margin), ~94% (Dawn uses 95%) | Target fine, but not held: the growth is in required classes |
| Choose quality from the budget at start ("classify, budget and stream", MS memory-management strategies; MS process residency budgets) | Stream budget `Automatic` = 2962 MB on 12 GB; texture pressure at runtime | Automatic leaves no room for the measured ~2 GB in no pool plus growth |
| Destroying heaps frees residency more reliably than Evict (MS Residency) | Frees (trim, empty-heap reclaim); no Evict/MakeResident | Aligned |
| Priorities: OS default puts RT/DS/UAV at HIGH plus size/10 MB, the rest NORMAL with no LRU (MS Residency) | RT/DS and card buffer heaps HIGH; UAV textures and title-memory-copy heaps 0x90000000; streamed and plain textures NORMAL; upload LOW | Mostly aligned. UAV textures sit below the OS default for GPU-written resources |
| Small heaps limit demotion damage; heap creation off the hot path (D3D12MA; NVIDIA memory and resources) | 32/16/8 MiB blocks on <=12 GB; heaps made ahead | Aligned |
| Avoid create/destroy cycles (NVIDIA memory and resources) | A host texture per mip change; the kept store reuses them, but it is empty under pressure | Costs CPU and copies when over budget; not the GPU-bound part |
| React to budget changes (RegisterVideoMemoryBudgetChangeNotificationEvent; MS, NVIDIA) | Polls QueryVideoMemoryInfo | Minor |

## Conclusions

1. The eviction machinery is not the bottleneck: it has nothing left to evict.
2. The decline comes from unevictable memory growing over a session (title
   memory copies, texture objects, untracked) until the total passes the
   budget and the OS demotes heaps. It never shrinks, even when paused.
3. Levers, in order of evidence:
   a. Find why title memory copies, texture objects and untracked memory only
      grow (leak or unreleased copies vs legitimate). This is the root.
   b. Size `Automatic` stream budget from the measured non-streaming baseline,
      or set the launcher's Stream budget to ~2000-2500 MB on 12 GB cards.
   c. UAV textures to HIGH (match the OS default for GPU-written resources).
   d. Budget-change notification in place of polling (small).

## Why it fills (follow-up, same day)

Free space inside the layer's own heaps while over budget (account lines):

| run | free in heaps (MB) | of it streamed-texture blocks | over budget by |
|---|---|---|---|
| 1.3.2, RR off, 64 MiB card heaps | 750-1108 | 278-668 | 0-550 |
| 1.3.7, RR on, 32 MiB card heaps | 433-681 | 207-403 | 0-170 |

Heaps go back only when every piece in them is free (`heaps.rs`: fullest
heap first, one empty spare per kind kept; D3D12MA blocks the same). Pieces
that live long (ray tracing structures, kept textures) pin partly empty heaps,
so this space is the card's no longer and never comes back while they live.
Packed, the same contents would have been under the budget in both runs.

Other growth:
- Copies of title memory: payload flat (1,004 -> 1,014 MB, `shadow` lines) while
  the pool grew 1,593 -> 1,761 MB. The owned copies are bump-placed in 16 MiB
  heaps, a range never placed twice; a heap stays while one copy in it lives
  (`ownedslab.rs`, bounded at 2 x live + 64 MiB). 37 such heaps were made in
  the 1.3.7 run, 21 after the first five minutes.
- Pipelines a draw used are kept for the run (`pipeline/make.rs`); the
  driver's code for each is in no pool. Counts were only logged at debug.
- Shared mirrored-buffer heaps are L0 (the PC's memory) at LOW: correct.
- RR's own memory: no pool was 2,057 MB at the RR run's first over-budget
  line against 1,656 MB in the RR-off run (different moments; rough).

1.3.8 logs, at info, an account line every 60 s under the budget (30 s over)
and a "card memory attribution" line with it: copy heaps kept vs copies alive,
free space in the buffer heaps and the streamed textures' heaps, pipelines
kept. The next ordinary session's log attributes the growth.

1.3.9: owned copies of 1 MiB or less go to the reusable card heaps, zeroed on the
copy queue (`LARP_COPIES_REUSE`, environment-variables.md). Expected effect: the
copy pool stops growing past its payload by bump-heap holes (up to ~300 MB in
the 1.3.7 run); unmeasured until a session log shows `reused_heaps_mib` and the
attribution line.

Sources:
- https://learn.microsoft.com/en-us/windows/win32/direct3d12/residency
- https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-management-strategies
- https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_residency_priority
- https://learn.microsoft.com/en-us/windows-hardware/drivers/display/process-residency-budgets
- https://developer.nvidia.com/blog/advanced-api-performance-memory-and-resources
- https://gpuopen-librariesandsdks.github.io/D3D12MemoryAllocator/html/optimal_allocation.html
- https://dawn.googlesource.com/dawn/+/757d153d54fda786fdfd882ba6d8d5ee44efab5b/src/dawn_native/d3d12/ResidencyManagerD3D12.cpp
