# Liveleek 1.2.98.koala

This release keeps the NVIDIA NGX frame-generation path as the normal runtime. The Streamline experiment from the previous test is not enabled by the launcher profile.

## Changes since 1.2.95.koala

- Updated the bundled runtime and launcher to the 1.2.97-based Liveleek tree.
- Kept the low-memory NVIDIA texture, streaming, detile, descriptor, and pipeline changes from the 1.2.95–1.2.97 line.
- Retained controller navigation, cache-location controls, update verification, frame-generation selection, and the phone-audio DSP option.
- Added the Streamline integration to the source tree as an opt-in path. The shipped profile leaves it disabled because the Streamline route showed out-of-order presents and repeated frame-generation resets on the RTX 5070 test route.
- Added a reproducible GPU timing comparison script for NGX and Streamline frame-generation backends.

## Default frame-generation path

The normal launcher uses Liveleek's NGX path. Do not set `LARP_FG_BACKEND=streamline` for normal play. The saved profile remains at 4x frame generation, RT on, 3440x1440, and DLSS Performance for the current test machine.

## Optional NVIDIA Streamline files

Streamline DLLs are not redistributed in this package. Obtain a signed production runtime from the official [NVIDIA-RTX/Streamline releases](https://github.com/NVIDIA-RTX/Streamline/releases), then place these files together in `Liveleek/bin/streamline/`:

```text
sl.interposer.dll
sl.common.dll
sl.dlss_g.dll
sl.reflex.dll
sl.pcl.dll
nvngx_dlssg.dll
```

Set `LARP_STREAMLINE_DIR` to that folder and set `LARP_FG_BACKEND=streamline` only for a deliberate comparison. Keep `LARP_STREAMLINE_VERIFY=1` so the interposer's NVIDIA signature is checked. The launcher and normal profile do not set these variables.

## Update and verification

Close the game before applying the update. Use the Liveleek Updates page, select the update ZIP, and enter the SHA-256 value in the adjacent `.sha256` file. The updater verifies every payload file and backs up replaced files before applying them.
