# Liveleek

<p align="center">
  <img src="Liveleek-logo.png" alt="Liveleek" width="672">
</p>

**A Windows launcher and NVIDIA-focused build of the LarpCity Xbox Series compatibility layer.** Liveleek brings game setup, display settings, GPU memory controls, and updates into one app. It keeps your saves and shader caches in locations you choose, so you can update the runtime without starting over.

[Download Liveleek](https://github.com/vashle-da-best/liveleek/releases/latest) · [Runtime settings](docs/environment-variables.md) · [Upstream setup guide](docs/setup-and-quickstart.md)

The current release uses the built-in NVIDIA NGX frame-generation path by default. The optional Streamline runtime and its DLL placement are documented in [docs/streamline-runtime.md](docs/streamline-runtime.md).

## Why use Liveleek?

- **Choose how you play.** Switch between Series S and Series X, choose your display and output resolution, toggle ray tracing, and set the frame cap. Configure DLSS or FSR and supported frame generation modes from the launcher.
- **Keep the work your PC has already done.** Set separate paths for shader caches, compiled pipelines, logs, and save data. Updates verify a published SHA-256 and preserve your settings, caches, and saves.
- **Work with your GPU's memory budget.** Discrete NVIDIA cards with up to 8 GiB get smaller texture heaps by default. When VRAM stays over budget and streaming allocations are refused, the runtime can temporarily request coarser distant textures. The nearest band keeps your selected detail.
- **Reduce work at world entry.** Eligible DLSS features and depth texture resources can prepare during loading. Staged depth resources stay within a 128 MiB budget, with single-slice resources given priority.

## Launcher walkthrough

1. **Install.** Extract the Windows x64 full ZIP into a writable folder and run `Liveleek.exe`. You'll need your own compatible game files.
2. **Point Liveleek at your game.** In the launcher, open **Files** and browse to your game folder, choose Series S or Series X, and check the readiness status on **Play**.
3. **Set up your display.** In **Settings**, choose the monitor, resolution, refresh target, and frame cap. Use **Play** or **Settings** to toggle RT. Pick the upscaler and frame generation your GPU supports. RTX 30-series cards can use DLSS Super Resolution. Start with frame generation off if you're troubleshooting.
4. **Choose storage.** Set your shader and pipeline cache paths on a drive with free space. Keep saves in their own data folder. Moving a cache without copying its contents causes a rebuild. **Setup** can help choose GPU memory settings.
5. **Launch.** Check the active console profile on **Play**, then start the game. The first launch may spend longer preparing shaders. Keep the cache for later runs.
6. **Update.** Close the game. In **Updates**, select the compressed update ZIP and paste the hash from its `.sha256` file. The launcher backs up replaced package files.

### NVIDIA memory options

Use **Automatic** budgets as a starting point. The low-VRAM profile applies automatically to discrete NVIDIA cards with up to 8 GiB, including the 3060 Ti. To try it on a 12 GB RTX 3060, enter `LARP_LOW_VRAM=1` in **Advanced** and restart the game. Use `LARP_LOW_VRAM=0` to opt out. Larger NVIDIA cards keep the standard memory profile by default. If you report a crash, include the Liveleek version, exact GPU and driver, console profile, settings, and game log.

## Source, build, and credits

Liveleek is based on [LarpCity's larp](https://github.com/larpcity/larp), descended from VIctory and CNF's original larp. Individual community ports and references are credited in the source and [upstream README](README-LarpCity.md). See the [license](LICENSE) and [source identity](SOURCE-COMMIT.txt).

For a Windows source build, install the pinned Rust toolchain, Visual Studio C++ Build Tools, the Windows SDK, and DXC. Run `cargo build --release --locked -p larp` from this checkout. See the [upstream build and setup instructions](README-LarpCity.md) for runtime dependencies and setup. The source checkout contains the compatibility layer. Game files are supplied separately.
