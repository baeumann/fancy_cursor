# Rubber Ring Cursor — native OBS source

This folder contains the native `libobs` source-module implementation. It appears in OBS as **Rubber Ring Cursor** and renders an RGBA cursor ring directly into the scene. The module does not create a colored background and does not require a Chroma Key filter.

## Data path

1. `rubber_ring.service` captures desktop pointer coordinates using `pynput` (or accepts them from the main Rubber Ring app at `POST /v1/position`).
2. The service forwards `x,y` over UDP to `127.0.0.1:8767`.
3. The OBS source receives those coordinates and maps them from the configured desktop-monitor rectangle into the OBS source canvas.
4. OBS composites the source using its own graphics pipeline.

Only one native source instance should bind to UDP port `8767` at a time. Use the Browser Source for multiple independent overlays or when the full particle/toast visual layer set is required.

## Build

Requires the OBS Studio `libobs` development SDK and CMake 3.20+.

```bash
cmake -S . -B build -DCMAKE_PREFIX_PATH="/path/to/obs-sdk"
cmake --build build --config Release
```

The SDK must export the `libobs` CMake package and `OBS::libobs` target. The plugin has not been compiled in this environment because the OBS SDK is not present here; build and load-test it against the exact OBS versions you distribute against before publishing it as a stable binary.

## OBS source settings

- **OBS canvas width/height:** set to the OBS base canvas resolution.
- **Monitor desktop X/Y:** the monitor's origin in virtual-desktop coordinates. Negative values are valid for monitors left/above the primary display.
- **Monitor width/height:** physical desktop resolution used by the cursor coordinate source.
- **Scale / ring color:** the visual size and tint of the source.

For this initial native implementation, the ring itself is rendered natively. The transparent Browser Source provides the richer lag, click ripple, particle trail and notification presentation. Both can coexist, but do not add both to the same scene unless you intentionally want a double ring.
