# Phase 0A local playback probe

This is the first experiment in the [roadmap](roadmap.md). Run one trusted local MKV or MP4 per launch. GPUI 0.2.2 owns the controls and the main event loop. A worker creates a linked libmpv client, opens a native gpu-next window and sends snapshots to GPUI. Closing either window, pressing Q or reaching EOF ends the session. There is no player subprocess or HTTP server.

## Build and run

Use Rust 1.98.1 with Cargo and a native toolchain. From the repository root, generate two original test patterns with Python 3 and FFmpeg with libx265, or supply your own file. The generator overwrites the two named files under the ignored build directory.

```sh
python3 tools/patterns.py
```

On Windows use `python` or `py`. For x64 MSVC install the Visual Studio C++ build tools and Windows SDK. The Rust raw DLL import requires no import library. Extract the [x86-64 development archive](https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z) into `target/libmpv`. The tested archive has SHA-256 `9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5`.

```powershell
cargo +1.98.1 build --locked
Copy-Item target/libmpv/libmpv-2.dll target/debug/
./target/debug/torflix-desktop.exe target/hdr-bars.mkv
```

On Apple silicon use Command Line Tools and Homebrew mpv with libmpv and macvk support. GPUI compiles Metal shaders at runtime. Point the linker directly at the native library.

```sh
export LIBRARY_PATH="$(brew --prefix mpv)/lib${LIBRARY_PATH:+:$LIBRARY_PATH}"
cargo +1.98.1 build --locked
otool -L target/debug/torflix-desktop
./target/debug/torflix-desktop target/hdr-bars.mkv
```

These are development paths. A Windows distribution would place the matching DLL beside the executable. A Mac bundle would need the dylib and its dependencies under `Contents/Frameworks` with matching install names and signatures. Neither packaging nor redistribution is part of this probe.

Run `cargo +1.98.1 fmt --check`, `cargo +1.98.1 clippy --workspace --all-targets --locked -- -D warnings` and `cargo +1.98.1 test --workspace --locked`. Keep native playback checks separate from unit tests.

## Controls

| Control | Action |
| --- | --- |
| Space, Left or Right | Pause or resume, seek ten seconds backward or forward |
| F, Escape, Q | Toggle fullscreen, return to windowed playback, quit |
| 1, 2 | Fit or Fill, preserving crop and clearing zoom and pan. Fill may clip the picture. |
| B | Set the 3840×2160 example crop of 276 rows at each end. This is a manual preset. |
| Edge buttons | Trim or restore four source pixels at a time on each edge |
| = and −, W A S D | Zoom by tenths of a doubling, pan by 5% steps |
| Up, Down | Raise or lower embedded text subtitles in 5% steps |
| R | Reset crop, Fit, zoom, pan and subtitle position |

The [mpv output controls](https://mpv.io/manual/master/#options-video-crop) apply crop before fit without a software video filter. Check the 3840×1608 picture on a 3440×1440 viewport. After B it should occupy about 3439×1440. Check R on the full-frame 16:9 source to make sure real picture content is preserved.

## Reproduce the measurements

Both fixtures repeat a four-second sequence for ten minutes at 24 fps. A line travels left to right each second with a quiet tick at the left edge. Check subtitle readability and timing. The patterns are simple synthetic content, so also use a licensed high-motion source before judging sustained decoder load.

- `target/hdr-bars.mkv` uses HEVC Main 10, BT.2020 and PQ. It includes HDR10 metadata, encoded bars and neutral patches near black and at approximately 100, 203, 400 and 1000 cd/m².
- `target/sdr-full.mkv` uses a full-height BT.709 staircase. Compare it on the same display and on an SDR display.
- To check tail reads, remux with `ffmpeg -i target/sdr-full.mkv -t 45 -c:v copy -c:a aac -c:s mov_text target/end-index.mp4`. Seek in both directions and quit while paused.

Redirect stdout to a local file for half-second samples. Compare elapsed playback time, A/V offset, video output and decoder drop counts at the start and end. Source and renderer target are separate readings. A PQ target is **not proof of physical HDR**. Check active OS color mode and swapchain signaling, then inspect the pattern on the panel. Keep OS settings unchanged.

## Evidence and limits

- Windows 11 Education build 26300, DWM, RTX 4070 Ti driver 32.0.16.1692, Dell AW3423DW at 3440×1440 and 119 Hz. DxDiag reported active HDR and DXGI RGB full G2084 P2020. D3D11VA and gpu-next reported a BT.2020/PQ target for both PQ and SDR input. Tested the generated MKVs, tail-index MP4, seeking, pause, fullscreen, crop, Fit, Fill, zoom, pan, caption lift, reset and close.
- Both Windows patterns reached EOF after ten minutes. Across 1,087 valid HDR samples and 1,168 SDR samples libmpv reported zero video output and decoder drops. Median reported A/V offset was 0.012 ms in the first minute and 0.011 ms in the last for HDR, and 0.010 ms in both for SDR. These are player counters, not a measurement of panel or speaker latency. The SDR source played with the display still in HDR mode.
- Commit `8cf27af` repeated both ten-minute runs. Each reached EOF with exit code 0 after 1,108 samples and zero video output and decoder drops. Median A/V offset was 0.010 ms in the first and last minute for HDR, and 0.009 ms and 0.010 ms for SDR. Peak reported offset was 0.075 ms and 0.766 ms. Every sample read `DXGI PQ / BT.2020 · 10 bpc · 1060 nit peak` from the output that holds the video window.
- **Windows HDR output passes.** A Windows Graphics Capture of the playback window in FP16 scRGB read the HDR pattern patches as 0.0001, 0.0017, 0.04, 1.24, 2.54, 4.97 and 12.15. At 80 cd/m² per scRGB unit these are about 99, 203, 398 and 972 cd/m² for the four bright patches. DWM therefore receives values far above SDR white, and the output is in PQ. The D3D11 and Vulkan contexts gave the same steps. D3D11 stays the default because Vulkan needed `d3d11va-copy`. The panel's own luminance was not measured.
- Fullscreen framing on the same panel was checked from FP16 captures. The HDR pattern at Fit showed the 16:9 frame with its bars. B produced a picture covering rows 0 to 1439 and ending at column 3438, inclusive, matching the expected 3439×1440. Subtitle lift raised the caption by 5% and it stayed on screen. R restored the original frame exactly. On a real 16:9 BT.709 scene, Fit spanned columns 440 to 2999 inclusive, Fill covered the whole panel and R returned to Fit.
- M2 MacBook Air, macOS 27.3, built-in 2880×1864 display, Homebrew mpv 0.41.0. GPUI started the main event loop before libmpv created its macvk surface. Both 4K Main 10 sources used VideoToolbox and gpu-next. Three 20-second extracts played to completion with zero decoder drops and clean exits. The first HDR run reported 16 video output drops in the first 1.3 seconds. The HDR repeat and SDR run reported none.
- **Mac HDR remains open.** The HDR source targeted BT.709 gamma 2.2 and the SDR source targeted BT.709 BT.1886. Both are SDR targets. The OS reported two windows, but screen capture was unavailable for visual inspection. Check macvk color signaling and EDR headroom, repeat cold starts and run both full-length patterns before accepting this path.
- Still open for 0A are calibrated black and highlight checks, display changes, disconnect, sleep and wake, an SDR-only display, alternative native adapters and full reference-system acceptance. Do not mark the milestone passed from these measurements.
- The read-only callback transfers a single file handle to libmpv. Only local reads are implemented. It has no peer waits, torrent verification, cancellation of stalled network reads, cache or prefetch. Those belong to 0B. Provider evaluation and the Home view remain in 0C and 0D.
