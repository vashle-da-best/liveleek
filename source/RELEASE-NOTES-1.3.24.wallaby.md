# Liveleek 1.3.24.wallaby

Windows x64 release. Changes since **1.3.12.kangaroo**, including everything in 1.3.14.kangaroo. Builds 1.3.15 to 1.3.23 were test builds and were not published.

## Main changes

- **Mip uploads no longer run on the frame.** Mip uploads now run on a dedicated thread and send through a dedicated copy queue. The submission thread no longer records them or waits on a lock for them. In the test runs, the worst mip-recording spike fell from 31 ms of a 54 ms frame (1.3.17) to 2.7 ms (1.3.19). In the latest RT-on test session (1.3.23), no gameplay frame took 100 ms or longer. The worst frame took 93 ms, and no measured window contained a spike. Sessions were short and on one PC, so wider testing is still needed.
- **Starvation is handled by frame age.** If the mip stream falls behind, a frame takes over its work only after that work has waited four presented frames or 500 ms. In 1.3.21 this fallback ran 1,343 times in six minutes. In the 1.3.23 test session it ran once.
- **Hitch reports show where the time went.** With `LARP_HITCH_LOG=1`, each hitch line splits the submission's preparation by stage. It includes texture send, mip uploads, and command list creation and reuse. The **hitch log is now off by default**. Turn it on only when you want to diagnose stutter.
- **Setup 2.0 is a standalone installer.** It is attached to the release and downloads the latest release itself. The Setup and update sections below explain how it works, including updates for older installs.
- **Launcher updates work as advertised.** The launcher no longer shows the outdated "Package replacement is disabled" message on **Updates**. **Apply update** installs an UPDATE ZIP after checking its SHA-256.

## Install or update with Setup

Download **Install-Liveleek.exe** (or the FULL ZIP, which includes it) and run it. Setup checks GitHub for the latest release, downloads its FULL ZIP, and installs it only after the download matches GitHub's published SHA-256.

1. **Welcome** shows which release Setup will install and whether Liveleek is already installed. Confirm that you will use **your own rip of the game, made from a copy you own**. Liveleek does not include, download or link to game files.
2. **Folders**: choose your game folder and the Liveleek folder. Setup suggests `<game folder>/Liveleek` and warns before it replaces a newer build.
3. **Extras**: Setup always installs the **Microsoft Edge WebView2 Runtime** and the **Microsoft Visual C++ x64 runtime** when they are missing, because Liveleek needs both. You accept Microsoft's [WebView2](https://developer.microsoft.com/microsoft-edge/api/eula/webview2) and [Visual C++ runtime](https://visualstudio.microsoft.com/license-terms/vs2022-cruntime/) license terms on this step. DLSS and SDL3 remain optional. Setup checks Microsoft's signatures or pinned hashes on every download.
4. **Install** copies Liveleek, backs up any files it replaces, and keeps your settings, controls, saves, caches, logs and DLSS files.

**Setup can update an existing install too.** Point it at the install, and it updates the files in place. Use Setup if your build predates the launcher's automatic updates, if the launcher cannot update itself, or if it opens in the classic window because WebView2 is missing. Setup installs WebView2 as part of the update.

**If GitHub is down**, choose **Use a release file…** on the Welcome step. The release file is a small `liveleek-release.json` that lists mirror downloads. Setup accepts it only if the Liveleek developer's key signed it, so a fake file is refused. See [installer/RELEASE-FILE.md](installer/RELEASE-FILE.md) and, for forks that sign their own releases, [installer/SIGNING.md](installer/SIGNING.md).

## Launcher updates

Liveleek checks GitHub's latest release at startup, as in 1.3.14. Install, skip or defer the offered update. The launcher downloads the **UPDATE** ZIP, checks it against the published SHA-256 and GitHub's digest, applies it, and reopens. To update by hand, close the game, open **Updates → Apply update**, and choose the UPDATE ZIP with its SHA-256. Earlier Photino builds can use the **UPDATER** ZIP, or simply run Setup. See the [launcher guide](docs/liveleek-launcher.md).

## Runtime changes

- **1.3.13** sets the hitch log's threshold to 45 ms and 1.2 times the running usual.
- **1.3.14** keeps GPU copies of title memory in separate card heaps, and starts reclaiming memory within 256 MiB of the Windows VRAM budget.
- **1.3.15** times every stage of the submit path in all builds (`LARP_PREP_ZONES`, on), and hitch lines name the stages that ran most over their usual time.
- **1.3.16** and **1.3.17** split texture send and mip uploads into timed parts.
- Six tests that sometimes failed alongside others now pass reliably: 21 full-suite runs in a row passed. Only test code changed.
- **1.3.18** records independent mip uploads on copy lists and sends them on the copy queue (`LARP_MIP_COPY_QUEUE`, on). Helper recording threads are kept between batches instead of started per batch. One submission records at most 256 mip copies (`LARP_MIP_COPY_CAP`).
- **1.3.19** adds the mip stream (`LARP_MIP_STREAM`, on), a dedicated thread that records mip uploads.
- **1.3.20** gathers stream batches (`LARP_MIP_STREAM_GATHER_MS`, 16 ms), corrects resource states when uploads are published, and times the small-send path that is actually in use.
- **1.3.21** gives the mip stream its own copy queue and fence, the same pattern Intel's Sampler Feedback Streaming sample and The Division use. One rule decides which work belongs to the stream. The stream sends at most one batch per presented frame (`LARP_MIP_STREAM_PER_FRAME`, on). This fixes a test-build stall in which textures stayed grey.
- **1.3.22** replaces the count-based fallback with frame-age aging (`LARP_MIP_STREAM_BACKSTOP_FRAMES`, 4).
- **1.3.23** runs the thread that resets finished command lists at normal priority instead of above the title's render threads (`LARP_LAND_PRIORITY`, 0). Hitch lines now count the command lists created and the reset lists kept ready.
- **1.3.24** turns the hitch log off by default. Set `LARP_HITCH_LOG=1` to turn it on.

Every new switch is listed in [docs/environment-variables.md](docs/environment-variables.md) and on the launcher's **Advanced** page. To compare against the older path, set `LARP_MIP_STREAM=0` or `LARP_MIP_COPY_QUEUE=0`.

## Verification and known issues

- The runtime's library tests pass: 1081 tests, three runs in a row. The launcher's and Setup's offline self-tests pass. These cover update metadata, checksums, signed release files (tampered, unsigned, untrusted and forged files are refused), ZIP checks, and fresh and in-place installs.
- Performance was measured in short RT-on sessions on one PC. Other cards, especially the RTX 3060 and 3060 Ti, need wider testing. Ray Reconstruction remains optional.
- Setup's full flow (download, Microsoft runtimes, shortcuts) still needs a run on a clean PC. Use a short install path where Windows enforces the legacy path-length limit.
