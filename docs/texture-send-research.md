# Texture send: the 1% lows' spikes (1.3.15 run, research for a fix)

## What the 1.3.15 run measured (log liveleek-20261213-205817, RTX 5070, RT on, RR on, FG 4x)

130 hitch lines in 15 minutes of play (45-90 ms frames over a usual of 35-45 ms).
Summed time above each place's usual, over those lines:

| Place | Lines naming it | ms above usual |
|---|---|---|
| texture send (`Host::texture_send`) | 58 | 442 |
| the wait under 256 lists (card busy) | 54 | 395 |
| landing: lists reset | 93 | 177 |
| small send | 31 | 96 |
| everything else | | < 40 each |

- Texture send is the preparing's spike: 8-47 ms in a frame where it is
  usually 1-3 ms (21:02:45: 46.6 of 51.9 ms preparing; 21:11:32: 36.5 of 41.8).
- Its cost does not follow the textures placed (8 placed: 17.7 ms; 673
  placed: 29.5 ms), so the cost is in what happens inside it, not the count.
- No over-budget or near-budget reclaim freed anything in that run, so heap
  churn from `reclaim_over_budget` is not the cause there.
- The waits for the card ("the wait under 256 lists") are the card at 100%:
  the median frame is GPU bound (RT + Ray Reconstruction + 4x frame
  generation at 3440x1440 from 1728x720).

## What texture send does on the submit thread

`Host::texture_send` -> `mips_send` (with `mips::submission`, the kept
store's trim once a frame, which drops evicted textures), `texture_drain`
(barriers and `CopyTextureRegion` per subresource into one small list), slot
re-makes and mirrors. Inside both sends `texevents::Hosted::texture(Maker::Drain)`
makes a registry texture that nothing made before: `texheap::texture`, i.e.
D3D12MA (`larp_d3d12ma_texture`), which may grow a new heap block
(`CreateHeap`) or give the texture a heap of its own past the budget's
target. A drain can also wait for a texture being made early on the mips
thread (`EarlyTrack::close_timed`).

1.3.16 times these apart: the kept mips' trim, mip uploads, streamed
uploads, textures made (by a drain, or its wait), slots; and counts
textures made by drains, placed past the target, in heaps of their own, and
the allocator's heap blocks.

## What others found (December 2026 research)

- Microsoft, Residency: "Heap creation can be slow; but it is optimized for
  background thread processing"; heaps should be made on background
  threads so the render thread does not glitch; create routines may be
  called from several threads at once.
  https://learn.microsoft.com/en-us/windows/win32/direct3d12/residency
- Epic (Unreal 5.5/5.6, D3D12): streaming stalls of 20-300 ms (and rare
  seconds) traced to new pools/heaps made on the critical path under a
  lock, worst when VRAM was high but under budget; an 8 MB upload buffer
  took 23 ms to make. Their mitigations: keep pools longer (frame lag), make
  bigger pools ahead (pre-allocate, keep at least one block), time-slice
  streaming uploads (MaxNumTexturesToStreamPerFrame, AmortizeCPUToGPUCopy).
  No confirmed full fix; Epic said the real fix needs an engine refactor.
  https://forums.unrealengine.com/t/multi-second-freeze-in-fd3d12poolallocator-createnewpool-createcommittedresource-after-upgrading-to-5-5-4/2670404
  https://forums.unrealengine.com/t/stutters-caused-by-fd3d12uploadheapallocator-allocuploadresource/2692005
- D3D12MA FAQ: allocating a new block "may be a time-consuming operation".
  https://gpuopen.com/d3d12-memory-allocator/
- NVIDIA, Advanced API Performance: Memory and Resources: create resources
  off the critical path (CreateHeap + CreatePlacedResource).
  https://developer.nvidia.com/blog/advanced-api-performance-memory-and-resources
- AMD GDC 2017 (D3D12 and Vulkan Done Right): the copy queue for system-to-
  local uploads, started frames before they are needed.
  https://gpuopen.com/download/GDC2017-D3D12-And-Vulkan-Done-Right.pdf
- GPU upload heaps (D3D12_HEAP_TYPE_GPU_UPLOAD, ReBAR): CPU writes straight
  into VRAM; textures allowed in it. Not shown anywhere to replace the
  CopyTextureRegion path for streamed textures.
  https://gpuopen.com/learn/using-d3d12-heap-type-gpu-upload/
- Command allocator/list Reset is considered cheap when its work has
  finished; slow resets in reports were waits, not the call (forum
  consensus, no measurements).

## Candidate fixes, in order of how directly the evidence points at them

1. If 1.3.16 shows "textures made" (TexMake) in the spikes: make every
   registry texture ahead of its drain (the mips thread's `make_early` for
   all streamed textures, not only mip handles) and keep D3D12MA from
   growing on the submit thread: grow the texture pools from a background
   thread when free space runs low (keep one spare block), as Epic and
   Microsoft suggest.
2. If "streamed uploads" or "mip uploads" spike without making: cap the
   uploads recorded per submission and carry the rest to the next one
   (time-slicing, Unreal's MaxNumTexturesToStreamPerFrame), or record them
   on the mips thread into a list sent on the copy queue ahead of the
   frame that needs them.
3. If "the kept mips' trim" spikes: release evicted textures on a
   background thread instead of dropping them on the submit thread.
4. The steady ~2-3 ms of "landing: lists reset": reset finished lists on a
   background thread, or reset fewer, bigger lists.
