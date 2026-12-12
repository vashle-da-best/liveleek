# Optional Streamline runtime

Liveleek uses its built-in NVIDIA NGX frame-generation path by default. Streamline is an optional comparison backend and is not shipped in the repository or release archives.

Download a signed production Windows x64 runtime from the official [NVIDIA-RTX/Streamline releases](https://github.com/NVIDIA-RTX/Streamline/releases). Place the following files in one folder next to `larp.exe`, normally `Liveleek/bin/streamline/`.

```text
sl.interposer.dll
sl.common.dll
sl.dlss_g.dll
sl.reflex.dll
sl.pcl.dll
nvngx_dlssg.dll
```

Set `LARP_STREAMLINE_DIR` to that folder and `LARP_FG_BACKEND=streamline` for a comparison run. Keep `LARP_STREAMLINE_VERIFY=1` so Liveleek checks the NVIDIA Authenticode signature on the interposer. The launcher profile does not set either variable.

The Streamline backend requires a supported NVIDIA driver, hardware GPU scheduling, and valid depth, motion-vector, camera, and frame-token tags. If those inputs are missing or presents arrive out of order, Streamline can disable generated frames while the NGX path remains available.
