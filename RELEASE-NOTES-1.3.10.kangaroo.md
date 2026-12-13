# Liveleek 1.3.10.kangaroo

Windows x64 preview release with the Photino launcher, NVIDIA NGX rendering path, and new texture-heap reclamation under VRAM pressure. This changelog covers changes since **1.2.98.koala**.

## Runtime

- **1.3.1:** Adapted pressure-first texture packing from the Vodka audit. Background pipeline work observes physical memory and system commit headroom, with capacity reserved for pipelines requested by draws. The fallback pipeline-blob writer limits queued work to 256 MiB.
- **1.3.2–1.3.4:** Reduced texture and card-buffer heap sizes on cards with up to 12 GB of dedicated VRAM. Recreating frame generation under over-budget pressure became opt-in. Added an optional streamed-texture pressure policy and a DLSS model selector.
- **1.3.5–1.3.8:** Added opt-in NGX Ray Reconstruction, feeding guides derived from the title's G-buffer. The runtime prefers the larger G-buffer bind and logs memory attribution, including pool free space and kept pipeline counts.
- **1.3.9:** GPU-owned game-memory copies up to 1 MiB use reusable card heaps. The copy queue zeroes a reused piece before it can be used. Set `LARP_COPIES_REUSE=0` in Advanced if new corruption appears, then restart the game.
- **1.3.10:** The over-budget reclaim path can release empty texture-pool heaps and logs whole heaps released separately from buffer heaps. Live textures, pool budgets, and shader outputs use the same paths as before.

## Launcher

- Photino/WebView2 interface, purple and cyan skyline, custom window controls, version-aware Play page, controller navigation, and hardware setup.
- Updated guide for display settings, moving caches and saves, and installing optional DLLs.
- Fresh profiles start with upscaling, frame generation, Ray Reconstruction, adaptive texture pressure, and experimental texture compaction off. NGX remains the default backend when DLSS is enabled. Existing saved choices, caches, saves, and user-supplied rendering DLLs carry forward.
- Restored the **Apply update** action in the Photino launcher. The standalone updater covers older launcher builds. Each archive has a separate SHA-256.

## Known issues and untested areas

- The new trim frees whole empty heaps. Partially occupied heaps can still strand memory. The 1.3.9 RTX 5070 session still fell from 20.5 to 15.2 base FPS near the end and reached 65.3 of 69.8 GB system commit. A 1.3.10 gameplay soak and a measured FPS or commit improvement are pending.
- RTX 3060 and 3060 Ti stability has not been confirmed for this release. The smaller-heap policy applies to these cards, but it does not establish that prior crash reports are resolved.
- Ray Reconstruction is experimental. Prior logs showed some frames without usable G-buffer guides. Leave it off for a baseline and use DLSS Super Resolution if it shows artifacts or fails initialization. Streamline remains optional following present-order and reset issues in earlier tests.
- Cold or invalidated shader and pipeline caches can take time to rebuild. Large pipeline cache writes can still run low on Windows commit headroom.
- Release build, WARP coverage for empty and live heaps, launcher self-tests, and updater fixture checks cover specific paths. Extended gameplay, hardware/DLL combinations, and full controller/window behavior have limited coverage. This is a preview, not a stable performance claim.

## Downloads

Use the **FULL** ZIP for a clean installation, the **UPDATE** ZIP for an existing installation, and the **UPDATER** ZIP only when the old launcher cannot apply an update. The [launcher guide](docs/liveleek-launcher.md) covers setup and rollback. Game files and optional DLSS, FSR, and Streamline DLLs are supplied separately.
