# Liveleek 1.2.85.koala — source

**Release:** [Download Liveleek 1.2.85.koala](https://github.com/vashle-da-best/liveleek/releases/tag/release)

Liveleek is a community-maintained Windows build of the `larp` Xbox Series compatibility layer. This archive contains source code and project documentation only. It does not contain the game, game files, a compiled launcher, SDK runtime binaries, or a ready-to-run game package.

## What this fork is based on

Liveleek is built from **LarpCity's [`larp`](https://github.com/larpcity/larp)** repository. LarpCity is a fork of **[VIctory](https://github.com/Marvisak/VIctory)**; its initial source import records CNF's original `larp` commit `1c2a608` (`85b5b41a` in the LarpCity history). These names describe the source lineage: Liveleek is not the original CNF project, VIctory, or a binary repack of another fork.

The project has also incorporated or adapted individual fixes and ideas from community work. The upstream README and source comments credit **[Darner](https://github.com/tyr0nsur/Darner)**, DropItLikeItsHot's `larp-dilih`, GIMZZY's Larp v3.0.0 work, **[XCL](https://github.com/ivall/xcl)** as a behavioral reference, and other contributors. Those are specific ports or references, not additional runtime dependencies or wholesale merges. Check the relevant source comments, `README-LarpCity.md`, `SOURCE-COMMIT.txt`, and `LICENSE` for attribution and license details. The ZIP is a source snapshot and does not include the `.git` commit history.

### Source snapshot identity

- Product/build label: `1.2.85.koala`
- Source branch in the working checkout: `koala-85`
- Source commit: `98f8f263018235055c3fe61227f0ec9d282911b7`
- LarpCity common ancestor: `7c24b49b3ecb252393a9cce9dc21b18e5b36b869`
- License: GPL-3.0-or-later; retain the license and existing copyright/attribution notices when redistributing modified source.

The `.koala` suffix is Liveleek's build label. Cargo's internal crate version remains `0.1.0`; it is not the product version. This is a versioned branch snapshot, not a mirror of the current LarpCity `main`; use the source commit above to reproduce this build.

## What is included in this build

The compatibility layer translates the title's console-facing APIs and GPU work for a Windows PC runtime. The source includes the LarpCity codebase and Liveleek's tracked changes. Notable work in this build includes bounded, lower-memory serialization of driver pipeline libraries, stable shader-cache identity when optional performance tracing is enabled, and opt-in timing traces for slow presents, DirectStorage status calls, and texture waits. The complete changes are in the git history and source; these notes do not claim a measured frame-rate gain on every PC.

The source also includes the existing command-line tool, settings UI, Series S and Series X launch profiles, shader translation and replacement pipeline, storage/audio/input support, and diagnostics documented by LarpCity. Refer to the linked project guides instead of copying undocumented settings from another fork.

## Settings and cache locations

For ordinary use, prefer the included Liveleek launcher and its settings controls. The compatibility layer also supports its command files and `settings.ini` configuration. The full and version-specific setting lists are in [`docs/environment-variables.md`](docs/environment-variables.md), with setup and path details in [`docs/setup-and-quickstart.md`](docs/setup-and-quickstart.md).

- **Console profile:** `series-s.cmd` and `series-x.cmd` select the corresponding compatibility profile. They are different runtime configurations, not graphics-quality presets that automatically fit every GPU.
- **Per-title settings:** persistent layer settings live under `data\\<title id>\\settings.ini`; title graphics options are in `options.ini`. The in-game settings menu can change supported settings live.
- **Cache:** `LARP_CACHE_DIR` selects the root for derived data such as translated shaders and images. This can be deleted to rebuild derived data, though doing so may trigger shader/pipeline work again.
- **Pipeline cache:** `LARP_PIPELINE_CACHE_DIR` moves only the compiled pipeline cache. If you move its directory, copy its contents too or the game may rebuild them.
- **Saved data:** `LARP_DATA_DIR` selects persistent data such as saves and settings. Keep this separate from disposable cache data and back it up before changing paths.
- **Overrides:** `LARP_*` environment variables override defaults; for settings with an equivalent `settings.ini` value, the docs say which takes precedence. Changes marked restart-required need a restart.
- **Diagnostics:** optional flags are described in the same reference. Enable only the particular diagnostic you need; tracing can affect timing and disk use.

<p align="center">
  <img src="Liveleek-logo.png" alt="Liveleek" width="672">
</p>

## Build from source on Windows

This checkout pins Rust `1.98.1` in `rust-toolchain.toml`. Use Windows 10/11 x64, Visual Studio 2022 C++ Build Tools, the Windows SDK, and `dxc.exe` as described in the upstream README's build section and [`CONTRIBUTING.md`](CONTRIBUTING.md). Some runtime SDK files and upscaler components are distributed separately and are not included in this source archive. Do not add proprietary SDK DLLs, game files, caches, or compiled output to the source repository.

From the repository root in PowerShell:

```powershell
cargo test --workspace
cargo check --workspace --features diagnostics
cargo build --release -p larp
```

The executable is emitted under `target\\release\\larp.exe`; shader replacements and runtime files must be available as documented in the upstream README's **Building from Source** section and the setup guide. A successful compile is not the same as an in-game compatibility test. Record the exact GPU, driver, operating system, profile, settings, and whether the game was actually tested when publishing a build.

## Put the source on GitHub

The source ZIP is a snapshot and does **not** contain `.git` history. To preserve ancestry and make future updates easier, use the original checkout rather than uploading the ZIP as a new repository:

1. Sign in to GitHub and [create a fork](https://docs.github.com/en/pull-requests/how-tos/work-with-forks/fork-a-repo) of [`larpcity/larp`](https://github.com/larpcity/larp) under your account.
2. In your existing checkout, add your fork as a remote (replace `<your-user>`):

   ```powershell
   git remote add liveleek https://github.com/<your-user>/larp.git
   git push -u liveleek koala-85
   ```

3. Open your GitHub fork and confirm the `koala-85` branch and commit `98f8f263` are present. Keep your work on that branch; pushing it does not change LarpCity's repository. If you want a separate repository named `Liveleek`, create an empty repository and follow GitHub's instructions for pushing an existing repository, preserving the existing `.git` directory and commit history.
4. Add a release only after deciding which files are allowed to be redistributed. Publish source and checksums separately from any runtime package, include the applicable GPL license and notices, and do not upload game files or proprietary runtime components. GitHub's instructions for [pushing an existing local repository](https://docs.github.com/en/migrations/importing-source-code/using-the-command-line-to-import-source-code/adding-locally-hosted-code-to-github) cover the separate-repository route.

To build a source archive from a checkout later:

```powershell
git archive --format=zip --output Liveleek-source.zip koala-85
Get-FileHash .\Liveleek-source.zip -Algorithm SHA256
```

## Attribution and legal notes

This is an unofficial community project. It is not affiliated with or endorsed by the game publisher, Microsoft, NVIDIA, AMD, or the upstream projects. Users must supply their own legally obtained game files. Preserve `LICENSE`, third-party notices, and source attribution. Review the licenses of any third-party runtime files separately; this source archive intentionally does not bundle them.

For upstream usage and contribution guidance see [`README-LarpCity.md`](README-LarpCity.md) and [`CONTRIBUTING.md`](CONTRIBUTING.md).


gary
