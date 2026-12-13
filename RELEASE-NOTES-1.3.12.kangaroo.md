# Liveleek 1.3.12.kangaroo

Windows x64 prerelease. Includes the 1.3.11 and 1.3.12 runtime changes since the public 1.3.10 build.

## 1.3.12

- Added a bounded hitch log for title frames of at least 100 ms and at least 2.5 times the running usual. It records submission preparation, GPU wait time, VRAM budget and use, resource creation, and streaming activity. Disable it with `LARP_HITCH_LOG=0`.
- Gives the opt-in texture-pressure policy 256 MiB of headroom before the Windows local-memory budget. This lets it react before a short budget drop puts the process over budget.
- With texture pressure enabled at stage 2, sustained pressure now reduces streaming category targets to 85%, then 70%, of their launch values. The targets recover in steps when pressure clears. Set `LARP_STREAM_SQUEEZE=0` to test with this part disabled.

## 1.3.11

- Texture pressure can begin at the allocator's target when the mip cache has little left to reclaim.
- On cards below 14 GiB, the automatic streaming target leaves another 384 MiB per requested Ray Reconstruction or frame-generation feature. An explicit launch budget still determines the starting target.

## Launcher and updates

- The public launcher retains **Updates → Apply update**, the setup guide, and the public 1.3.10 fresh-profile defaults. DLSS, frame generation, Ray Reconstruction, adaptive texture pressure and experimental compaction remain off in fresh profiles. Saved choices carry forward.
- Use the **FULL** ZIP for a new install and the **UPDATE** ZIP for an existing install. The **UPDATER** ZIP supports older Photino launchers with checksum verification only. Each ZIP has a separate SHA-256 file. See the [launcher guide](docs/liveleek-launcher.md) for setup, optional DLLs and rollback.

## Known issues and coverage

- A local Series X, RT-on, 3440 × 1440 session exercised the hitch recorder and both squeeze levels. Startup hit 516 ms, and late samples still included 180 ms and 151 ms hitches dominated by GPU waits. A matched performance comparison and wider testing are pending.
- Adaptive pressure can temporarily reduce texture detail when enabled. The tighter streaming targets may affect asset arrival or visible detail in busy areas. Ray Reconstruction remains experimental, and RTX 3060/3060 Ti stability is still unverified.
