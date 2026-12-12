# Phase 0D GPUI and player probe

This is the fourth experiment in the [roadmap](roadmap.md). The desktop binary opens a GPUI Home view with poster shelves. Choosing a card with an input plays it in the same window: libmpv presents into a native surface that GPUI lays out, with GPUI controls beside it. The [playback](playback-probe.md) and [streaming](streaming-probe.md) probes now run through this window.

## Versions

- Rust 1.100.1, pinned in `rust-toolchain.toml`. Plain `cargo` picks it up.
- `gpui` and `gpui_platform` `=0.3.0` from crates.io, the first release with AccessKit accessibility. The exact pin is in `crates/desktop/Cargo.toml`. Tests add the `test-support` feature.
- libmpv as in the [playback probe](playback-probe.md).

## Build and run

Build as in the [playback probe](playback-probe.md), then:

```powershell
cargo build --release --locked
Copy-Item target/libmpv/libmpv-2.dll target/release/
./target/release/torflix-desktop.exe target/hdr-bars.mkv target/sdr-full.mkv
```

Each argument becomes a playable card at the start of Continue Watching. Every other card is a sample with procedural artwork and no source. These options support the checks below:

| Option | Effect |
| --- | --- |
| `--play` | Play the first input at once and quit when it ends, with exit code 1 on failure. Skips the tray. Timed runs use this. |
| `--background` | Open without activating the app or taking keyboard focus |
| `--samples N` | Cards in the Recommended shelf, 2000 by default |
| `--artwork-delay MS` | Longest simulated artwork delay, 1500 by default. Cards show a placeholder until their art arrives. |
| `--no-tray` | Closing the window quits instead of hiding to the tray |
| `--bench-scroll SECONDS` | Scroll the largest shelf every frame, print frame pacing and quit |

Set `TORFLIX_MPV_LOG` to a file path to keep libmpv's log, which records the swapchain and colorspace it chose.

## Keys

On Home, arrows move between cards and shelves. Up and Down keep the screen column. Home and End jump within a shelf, Tab and Shift+Tab move between shelves, Enter or Space plays, and C returns to a running session. On the player page the [0A controls](playback-probe.md#controls) apply, and also:

| Key | Action |
| --- | --- |
| F, Escape, double click | Toggle the app window's fullscreen, leave it |
| I | Show or hide framing and diagnostics beside the video |
| H or Backspace | Return to Home while the title keeps playing. Its card shows live progress. |
| Q | Stop and return focus to the card. Playing it again resumes unless 95% was watched. |

In fullscreen the control bar hides three seconds after the last key or mouse move. Any key or mouse move brings it back, and the video shrinks to make room for it.

## Native window handoff

libmpv keeps its own swapchain, so HDR output never passes through GPUI's SDR renderer. GPUI lays out an element and keeps a native surface over it. `crates/desktop/src/video.rs` holds the code for each platform.

- **Windows.** The app creates a child `HWND` with `WS_DISABLED` inside GPUI's window and passes it to mpv as `wid`. mpv creates its swapchain on that child. GPUI 0.3.0 creates its DirectComposition target with `topmost = false`, so its content composites below child windows. GPUI cannot draw over the video, so the controls take their own space instead of floating over it. Windows routes mouse input from a disabled child to its parent, so the GPUI window keeps keyboard focus and receives every click. mpv runs with `input-vo-keyboard=no`, `input-cursor=no` and `cursor-autohide=no`. A canvas in the video element moves the child with `SetWindowPos` when its device-pixel bounds change, and it is hidden whenever Home is showing.
- **macOS: does not embed yet.** The app creates an `NSView` with a layer, wraps it in GPUI's `NativeView` and passes it to mpv as `wid`. GPUI composites a native view beneath its content and hides it whenever the element is not painted. Homebrew mpv 0.41 ignores `wid` with its macvk context: `config()` in `video/out/mac_common.swift` always builds and orders front its own window, and the 0.41 manual documents `wid` only for X11, win32 and Android. The video therefore still opens in a separate window. The diagnostics look for the `CAMetalLayer` inside the host view, find none and show `Metal output unknown`.
- **Linux.** Not implemented. On X11 a child window would work as on Windows. Wayland has no foreign child windows, so it needs a subsurface or libmpv's render API in a GPUI surface. The app reports that playback is unavailable.

Fullscreen belongs to the app window in every case. mpv's own fullscreen, window title, geometry and key bindings are off.

## Checks without a desktop

`cargo test --workspace --locked` runs GPUI's test platform in process. It opens no real window, takes no focus and simulates keys, resizes, fullscreen and screen reader activation. The tests in `crates/desktop/src/home/tests.rs` check:

- Arrows, Home, End, Tab and Shift+Tab, including column-preserving Up and Down and staying put past either end.
- At 520, 1280 and 3440 pixels wide the selected card stays fully in view.
- The AccessKit tree names every shelf, labels each card with its whole title and progress, and holds tens of cards for a 2000-card shelf rather than all of them.
- Player keys reach libmpv in order, F toggles the window's fullscreen without reaching libmpv, the bar hides after three quiet seconds and returns on any key, and focus stays on the player throughout.
- The player page exposes the toolbar, its buttons, the position and the framing panel to screen readers.
- Live progress reaches the card while Home is showing. When a session ends in fullscreen, the window leaves fullscreen and focus returns to the played card.

GPUI and libmpv output still need a real display for HDR, input routing through the native surface, tray restoration and frame pacing.

## Evidence and limits

All on Windows 11 Education build 26300 with an RTX 4070 Ti and a Dell AW3423DW at 3440×1440, 120 Hz, HDR on.

- **Scroll.** A release `--bench-scroll 15` moved 24 pixels per frame through 2000 cards for 1,801 frames. Frame interval p50 8.34 ms, p95 8.75, p99 9.38, max 13.44. Building the elements took 0.08 ms at p50 and 0.28 at most. Only 38 posters were decoded because loads for cards that left the viewport were cancelled. At most 160 decoded posters are kept, and evicted images are dropped from the GPU atlas.
- **Idle.** Release Home with nothing playing used 1.30–1.46% of one core, an 86 MB working set and 129 MB private memory. Hidden to the tray it used 0.31% of one core. Rendering stopped 1.5 seconds after launch. The remaining cost is GPUI's Windows vsync thread invalidating the window every frame. One run, not reproduced, measured 5.96% and 256 MB.
- **Resize.** Requested sizes applied exactly, the 420×480 minimum held at 150% scaling, and narrow and 3440-pixel layouts kept titles clamped to two lines with an ellipsis.
- **Accessibility.** UI Automation saw the Home region, shelf headings, the status line, scroll buttons and one list per shelf with its items labelled by full title and progress. Selection was exposed through the active descendant, so a screen reader followed arrows and Tab.
- **Tray.** Closing the window hid it and kept the process running. Clicking the icon restored the window with keyboard focus, and its menu quit cleanly. Windows 11 places a new icon in the overflow area. On Linux the tray is unavailable and closing quits.
- **Windows HDR output passes with the embedded surface.** A release `--play --background` run of the HDR pattern opened the window without taking focus. mpv's log shows a flip-model swapchain on the child window in R10G10B10A2 with `RGB_FULL_G2084_NONE_P2020`, sized 1920×1182, the video area above the bar at 150% scaling. Every sample of a 30-second run read `DXGI PQ / BT.2020 · 10 bpc · 1060 nit peak` with zero output and decoder drops. A Windows Graphics Capture of the whole app window in FP16 scRGB read the pattern patches as 0.0001, 0.0018, 0.041, 1.25, 2.54, 5.01 and 12.19. That is about 100, 203, 401 and 975 cd/m² for the four bright patches, matching the separate-window capture in the [playback probe](playback-probe.md#evidence-and-limits). GPUI's control bar in the same frame peaked at 3.0, SDR white at the system's 240 cd/m² SDR level. The SDR pattern played into the same PQ target with zero drops. No second window existed.
- **Player, separate-window version.** Before the video moved into the app window, the card updated live, Q returned focus to the card, resume restarted at the recorded position and fullscreen and Escape restored the window. The headless tests now cover the same flow.
- **Hand checks on Windows pass.** With the video embedded, a person at the machine played from Home, used the bar buttons and the details panel over the video area, entered fullscreen with F and a double click, saw the bar hide after three seconds and return on mouse movement, left with Escape, and kept keyboard control without clicking. H and C moved between Home and the player with live progress on the card, Stop returned focus to the card, playing again resumed, and the tray restored the window. The run stayed at `DXGI PQ / BT.2020` with zero drops.
- **macOS, M2 Air, macOS 27.3, built-in display at 60 Hz, Homebrew mpv 0.41.0.** The change builds after one import fix, and clippy and all tests pass. HDR played for 35 s with zero output and decoder drops, and mpv's log shows a `CAMetalLayer` in `bgr10a2Unorm` and `ITUR_2100_PQ` with HDR active and 2.00× screen headroom. SDR played for 20 s with zero drops into `ITUR_709` with EDR off. Both played in a second 1920×1080 mpv window, not in the app window, as explained above. mpv's window may also activate the app despite `--background`, because `focus-on` defaults to `open`. Idle Home used 0.0% CPU and a 112 MB footprint. The scroll bench ran at a steady 30 fps on the 60 Hz display, frame interval p50 33.33 ms and max 64.88 ms, while building the elements took at most 0.39 ms. That run was started with `--background`, and the cause of the 30 fps cap was not found.
- **Not yet verified.** Display changes and monitor disconnect with the embedded surface. Linux has not been built with this change. Cross-checking from Windows fails because native dependencies need each platform's C toolchain.
- GPUI 0.3.0 panics if `request_animation_frame` is called while a window is being built. `App::hide` does nothing on Windows, so the tray hides the `HWND` directly.
