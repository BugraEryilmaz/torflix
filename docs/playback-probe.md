# Phase 0A local playback probe

This is the first experiment in the [roadmap](roadmap.md). Run one trusted local MKV or MP4 per launch. GPUI owns the controls and the main event loop. A worker creates a linked libmpv client with gpu-next and sends snapshots to GPUI. Pressing Q or reaching EOF ends the session. There is no player subprocess or HTTP server.

Since [Phase 0D](gpui-probe.md) the video plays inside the app window and the app opens on Home. Pass `--play` to start the first input at once and quit when it ends, as the measurements below did. Since [stage 1](desktop.md) `--play` also needs `--profile NAME`, and `--data-dir DIR` keeps a probe's history and settings apart from everyday use. They were taken when libmpv still opened its own window.

## Build and run

Use the Rust version pinned in `rust-toolchain.toml` with Cargo and a native toolchain. From the repository root, generate two original test patterns with Python 3 and FFmpeg with libx265, or supply your own file. The generator overwrites the two named files under the ignored build directory.

```sh
python3 tools/patterns.py
```

On Windows use `python` or `py`. For x64 MSVC install the Visual Studio C++ build tools and Windows SDK. The Rust raw DLL import requires no import library. Extract the [x86-64 development archive](https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z) into `target/libmpv`. The tested archive has SHA-256 `9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5`.

```powershell
cargo build --locked
Copy-Item target/libmpv/libmpv-2.dll target/debug/
./target/debug/torflix-desktop.exe target/hdr-bars.mkv --play --profile Probe --data-dir target/probe-data
```

On Apple silicon use Command Line Tools and Homebrew mpv with libmpv and macvk support. GPUI compiles Metal shaders at runtime. Point the linker directly at the native library.

```sh
export LIBRARY_PATH="$(brew --prefix mpv)/lib${LIBRARY_PATH:+:$LIBRARY_PATH}"
cargo build --locked
otool -L target/debug/torflix-desktop
./target/debug/torflix-desktop target/hdr-bars.mkv --play --profile Probe --data-dir target/probe-data
```

These are development paths. A Windows distribution would place the matching DLL beside the executable. A Mac bundle would need the dylib and its dependencies under `Contents/Frameworks` with matching install names and signatures. Neither packaging nor redistribution is part of this probe.

Run `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --locked`. Keep native playback checks separate from unit tests.

## Controls

| Control | Action |
| --- | --- |
| Space, Left or Right | Pause or resume, seek ten seconds backward or forward |
| F, Escape, Q | Toggle fullscreen, return to windowed playback, stop |
| 1, 2 | Fit or Fill, preserving a cut and clearing zoom and pan. Fill may clip the picture. |
| B | Find black bars that are part of the picture, in a frame of any size, and [cut them away](architecture.md#finding-the-bars). Details has the same under **Cut black bars**, beside buttons for the usual picture shapes. It was a preset of 276 rows for 3840×2160 when the measurements below were made. |
| Edge buttons | Trim or restore four source pixels at a time on each edge |
| = and −, W A S D | Zoom by tenths of a doubling, pan by 5% steps |
| Up, Down, M | Volume up or down in 5% steps, sound off or on |
| Shift+Up, Shift+Down | Raise or lower embedded text subtitles in 5% steps |
| N | The next episode of a series |
| R | Reset the cut, Fit, zoom, pan and subtitle position |

The [mpv output controls](https://mpv.io/manual/master/#options-video-crop) apply crop before fit without a software video filter. Check the 3840×1608 picture on a 3440×1440 viewport. After B, and the few seconds it looks for the bars, it should occupy about 3439×1440. Check R on the full-frame 16:9 source to make sure real picture content is preserved.

## Reproduce the measurements

Both fixtures repeat a four-second sequence for ten minutes at 24 fps. A line travels left to right each second with a quiet tick at the left edge. Check subtitle readability and timing. The patterns are simple synthetic content, so also use a licensed high-motion source before judging sustained decoder load.

- `target/hdr-bars.mkv` uses HEVC Main 10, BT.2020 and PQ. It includes HDR10 metadata, encoded bars and neutral patches near black and at approximately 100, 203, 400 and 1000 cd/m².
- `target/sdr-full.mkv` uses a full-height BT.709 staircase. Compare it on the same display and on an SDR display.
- To check tail reads, remux with `ffmpeg -i target/sdr-full.mkv -t 45 -c:v copy -c:a aac -c:s mov_text target/end-index.mp4`. Seek in both directions and quit while paused.

Redirect stdout to a local file for half-second samples. Compare elapsed playback time, A/V offset, video output and decoder drop counts at the start and end. Source and renderer target are separate readings. A PQ target is **not proof of physical HDR**. Check active OS color mode and swapchain signaling, then inspect the pattern on the panel. Keep OS settings unchanged.

## Dolby Vision only

Many 2160p web releases are Dolby Vision profile 5: the picture is stored in Dolby's IPT colours, with no HDR10 version under it, and metadata (the RPU) in every frame says how to turn it into light. A player that ignores the metadata shows purple and green. libmpv reads it, and its renderer turns the picture into BT.2020 PQ before anything else, so from there on it is an ordinary HDR10 picture: shown as such on an HDR display, tone mapped on an SDR one. Torflix sends no Dolby Vision signal to a display.

`tools/dolby_vision.py` generates a profile 5 clip of 16 patches of known colour, the same patches as HDR10, the clip without its metadata and one whose metadata breaks half way. The metadata's curves are bent much further than an encoder would, so that ignoring any of them shows. They are fixtures of the player's tests ([README](../crates/player/tests/fixtures/README.md)).

| Set-up | Decoder | Rendered, against the true light | Shown, against the HDR10 copy | The same without metadata |
| --- | --- | --- | --- | --- |
| Windows 11, RTX 4070 Ti, display in HDR | D3D11VA | 1.4 cd/m² | 1.1 cd/m² | 253 of 255 off |
| The same | software | 1.4 cd/m² | 1.1 cd/m² | 253 of 255 off |
| The same, output set to SDR | D3D11VA, software | 1.4 cd/m² | 1.7 of 255 | 175 of 255 off |
| Windows Server 2025 without a GPU (WARP), SDR display | software | 1.4 cd/m² | 1.6 of 255 | 160 of 255 off |
| M2 MacBook Air, macOS, HDR layer | VideoToolbox, software | 1.6 cd/m² | 3.5 cd/m² | 350 of 1023 PQ codes off |
| The same, output set to SDR | VideoToolbox | – | 1.5 of 255 | 167 of 255 off |

These are the worst differences in any colour of the 14 patches up to 80 cd/m², or of all 16 where the unit is steps of 255. "Rendered" is libmpv's 16-bit PQ screenshot, "shown" a `PrintWindow` capture of the video window, which is 8-bit and cannot tell what is brighter than about 80 cd/m². On the Mac it is what libmpv handed to its Metal layer, read back at 10 bits. In the 16-bit screenshot the two brightest patches, of 600 and 900 cd/m², are within 5 of 1023 PQ codes of the HDR10 copy. The HDR10 copy itself is up to 4.3 cd/m² from the true light, which is libmpv's peak detection drawing it a little too dark: without that both clips are within 0.6 cd/m² on the Mac. Changing the output from HDR to SDR and back while it played, which is what a move between two displays does, gave the same figures; a move between two real displays was not tried.

What decides it is whether the metadata is in the frames: D3D11VA, VideoToolbox and software decoding all carry it. The player checks. `video-dec-params/colormatrix` reads `dolbyvision` when the metadata was there, so a file that says it is profile 5 is black from before its first frame is decoded until that frame is out and reads so. It is given up, with a message and the way to another source, when the metadata is missing from the start or after a seek, or cannot be read. A switch to such a file goes back to the one before. A frame without metadata of its own after one that had it is drawn with that one's, as FFmpeg hands it on. A file that does not say it is profile 5 and has no metadata either cannot be told from an ordinary one.

`cargo test -p torflix-player` checks all of it, on Windows the colours too, in a window that is never shown. The CI runner is a Windows service, where Direct3D gets no swapchain, so there the colours are checked through Vulkan with the same renderer, and with D3D11VA's frames copied. That leaves out Direct3D's own drawing and decoding without a copy, so run it on a desktop too when libmpv is updated.

On the Mac the display was asleep. The profile 5 clip and its HDR10 copy got the same layer (`ITUR_2100_PQ`, BGR10A2, EDR on, HDR10 metadata up to 1,000 cd/m²) and nearly the same pixels, so macOS has the same to show for both; that it does was not seen on the lit panel. To see it, play `dolby-vision.mkv` and `dolby-vision-hdr10.mkv` from the fixtures there: they should look alike, red, green, blue and cyan in the top row.

Not measured: a clip made by Dolby's own encoder, since no published one with clear terms was found, AV1 in Dolby Vision only (profile 10), and AMD and Intel graphics.

## Evidence and limits

- Windows 11 Education build 26300, DWM, RTX 4070 Ti driver 32.0.16.1692, Dell AW3423DW at 3440×1440 and 119 Hz. DxDiag reported active HDR and DXGI RGB full G2084 P2020. D3D11VA and gpu-next reported a BT.2020/PQ target for both PQ and SDR input. Tested the generated MKVs, tail-index MP4, seeking, pause, fullscreen, crop, Fit, Fill, zoom, pan, caption lift, reset and close.
- Both Windows patterns reached EOF after ten minutes. Across 1,087 valid HDR samples and 1,168 SDR samples libmpv reported zero video output and decoder drops. Median reported A/V offset was 0.012 ms in the first minute and 0.011 ms in the last for HDR, and 0.010 ms in both for SDR. These are player counters, not a measurement of panel or speaker latency. The SDR source played with the display still in HDR mode.
- Commit `8cf27af` repeated both ten-minute runs. Each reached EOF with exit code 0 after 1,108 samples and zero video output and decoder drops. Median A/V offset was 0.010 ms in the first and last minute for HDR, and 0.009 ms and 0.010 ms for SDR. Peak reported offset was 0.075 ms and 0.766 ms. Every sample read `DXGI PQ / BT.2020 · 10 bpc · 1060 nit peak` from the output that holds the video window.
- **Windows HDR output passes.** A Windows Graphics Capture of the playback window in FP16 scRGB read the HDR pattern patches as 0.0001, 0.0017, 0.04, 1.24, 2.54, 4.97 and 12.15. At 80 cd/m² per scRGB unit these are about 99, 203, 398 and 972 cd/m² for the four bright patches. DWM therefore receives values far above SDR white, and the output is in PQ. The D3D11 and Vulkan contexts gave the same steps. D3D11 stays the default because Vulkan needed `d3d11va-copy`. The panel's own luminance was not measured.
- Fullscreen framing on the same panel was checked from FP16 captures. The HDR pattern at Fit showed the 16:9 frame with its bars. B produced a picture covering rows 0 to 1439 and ending at column 3438, inclusive, matching the expected 3439×1440. Subtitle lift raised the caption by 5% and it stayed on screen. R restored the original frame exactly. On a real 16:9 BT.709 scene, Fit spanned columns 440 to 2999 inclusive, Fill covered the whole panel and R returned to Fit.
- M2 MacBook Air, macOS 27.3, built-in 2880×1864 display, Homebrew mpv 0.41.0. GPUI started the main event loop before libmpv created its macvk surface. Both 4K Main 10 sources used VideoToolbox and gpu-next. Commit `682b0c7` sent both sources to SDR targets because macvk reports no transfer to gpu-next, so `target-colorspace-hint=auto` left the layer in sRGB with EDR off.
- **macOS HDR output passes.** With `target-colorspace-hint-mode=source` the HDR pattern gets a `CAMetalLayer` in `ITUR_2100_PQ`, BGR10A2, EDR requested and HDR10 metadata attached. The SDR source stays in `ITUR_709` with EDR off. At about 50% panel brightness `NSScreen` reported 2.00× of 2.00× potential headroom for every sample of a ten-minute HDR run, with the video window visible on the active space throughout. At 0% brightness headroom was 1.00×, and macOS released it within 17 seconds of SDR playback. The controls panel shows these readings live. Panel luminance was not measured.
- Commit `f1dff8b` played both full patterns on the M2 with no input. HDR reached EOF at 600.77 s with exit code 0 and 1,166 valid samples, one video output drop at 541.4 s and no decoder drops. SDR reached EOF at 601.06 s with no drops. Median A/V offset was 0.031 and 0.029 ms in the first and last minute for HDR, and 0.028 and 0.030 ms for SDR. Peak offset after the first five seconds was 1.64 and 2.5 ms. Neither run stalled. An earlier SDR run stalled once for about 1.7 seconds with eight drops, and an earlier HDR run was disturbed by control input. Neither recurred.
- mpv 0.41 on macOS reapplies a positioned `geometry` on every video reconfigure, ignoring `auto-window-resize=no`. Before the fix, B shrank the video window from 941×529 to 941×394. Commit `ca8ad84` clears the position once the VO is configured. The window opened beside the controls in five cold starts and kept its size and a manual move through B, Fit, Fill, R, fullscreen and Escape. Caption lift moved subtitles to 95% and 90%. All five 20-second HDR cold starts had zero drops. The earlier 16 startup drops did not recur in 13 cold starts. Windows code is unchanged by this fix.
- `frame-drop-count` resets when crop changes reconfigure the video output, so do not use framing controls during a timed run.
- Still open for 0A are calibrated panel luminance and black-level measurement, moving between displays, monitor disconnect, sleep and wake, and an SDR-only display. Each test machine had one display.
- These measurements used a local file handle behind the read-only callback. The [streaming probe](streaming-probe.md) adds torrent reads, verified pieces and cancellation of stalled reads. Cache limits and prefetch remain in 0B. Provider evaluation and the Home view remain in 0C and 0D.
