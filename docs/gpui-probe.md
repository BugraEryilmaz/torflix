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

On macOS, upstream libmpv cannot embed its video (see [below](#native-window-handoff)), so build the patched libmpv first. `tools/mpv-macos/build.sh` downloads mpv 0.42.0, checks its SHA-256, applies `tools/mpv-macos/wid-embedding.patch` and a small fix for sound that fails to start (`audio-unit.patch`), and installs libmpv into `target/libmpv-mac`. It needs Command Line Tools with a working Swift compiler and Homebrew's `meson`, `ninja`, `pkgconf` and the mpv formula's dependencies. Extra arguments go to `meson setup`. A Command Line Tools install with a stale `usr/include/swift/module.modulemap` fails every Swift build with `redefinition of module 'SwiftBridging'`. A clang VFS overlay that maps that file to an empty one, passed with `-Dswift-flags=-vfsoverlay … -Xcc -ivfsoverlay -Xcc …`, avoids it without changing system files.

```sh
tools/mpv-macos/build.sh
LIBRARY_PATH="$PWD/target/libmpv-mac/lib" cargo build --release --locked
otool -L target/release/torflix-desktop
./target/release/torflix-desktop target/hdr-bars.mkv target/sdr-full.mkv
```

Each argument becomes a playable card at the start of Continue Watching. Every other card is a sample with procedural artwork and no source. These options support the checks below:

| Option | Effect |
| --- | --- |
| `--play` | Play the first input at once and quit when it ends, with exit code 1 on failure. Skips the tray. Timed runs use this, with `--profile NAME`. |
| `--background` | Open without activating the app or taking keyboard focus |
| `--samples N` | Add generated shelves with N cards in Recommended. Off by default. The measurements below used 2000. |
| `--artwork-delay MS` | Longest simulated artwork delay, 1500 by default. Cards show a placeholder until their art arrives. |
| `--no-tray` | Closing the window quits instead of hiding to the tray |
| `--bench-scroll SECONDS` | Scroll the largest shelf every frame, print frame pacing and quit |
| `--bench-of WHAT` | With it: `home` or `activity` scrolls that page up and down, `activity-tab` scrolls Activity once Tab went into it, `pages` opens one page after the other, `idle` counts how often each page is drawn while nothing happens |

Set `TORFLIX_MPV_LOG` to a file path to keep libmpv's log, which records the swapchain and colorspace it chose.

## Keys

On Home, arrows move between cards and shelves. Up and Down keep the screen column. Home and End jump within a shelf, Tab and Shift+Tab move between shelves, Enter or Space plays, and C returns to a running session. [Stage 1](desktop.md#keys) adds O, P, S and M. On the player page the [0A controls](playback-probe.md#controls) apply, and also:

| Key | Action |
| --- | --- |
| F, Escape, double click | Toggle the app window's fullscreen, leave it |
| I | Show or hide framing and diagnostics over the video |
| H or Backspace | Return to Home while the title keeps playing. Its card shows live progress. |
| Q | Stop and return focus to the card. Playing it again resumes from the saved position. |

In fullscreen the control bar hides three seconds after the last key or mouse move. Any key or mouse move brings it back, and the video shrinks to make room for it.

## Native window handoff

libmpv keeps its own swapchain, so HDR output never passes through GPUI's SDR renderer. GPUI lays out an element and keeps a native surface over it. `crates/desktop/src/video.rs` holds the code for each platform.

- **Windows.** The app creates a child `HWND` with `WS_DISABLED` inside GPUI's window and passes it to mpv as `wid`. mpv creates its swapchain on that child. Upstream GPUI 0.3.0 creates its DirectComposition target with `topmost = false`, so its content composites below child windows. Torflix vendors the renderer with `topmost = true` and makes the window transparent on the player page, so the controls and panels float over the video without resizing it. Windows routes mouse input from a disabled child to its parent, so the GPUI window keeps keyboard focus and receives every click. mpv runs with `input-vo-keyboard=no`, `input-cursor=no` and `cursor-autohide=no`. A canvas in the video element moves the child with `SetWindowPos` when its device-pixel bounds change, and it is hidden whenever Home is showing.
- **macOS.** The app creates an `NSView` with a layer, wraps it in GPUI's `NativeView` and passes it to mpv as `wid`. GPUI composites a native view beneath its content and hides it whenever the element is not painted. A transparent GPUI element with an occluding hitbox covers the video, because GPUI otherwise hands a native view the mouse wherever no GPUI hitbox covers it. GPUI therefore keeps every click and mouse move, and mpv's view never takes keyboard focus. Upstream mpv, 0.42 and current `master` alike, ignores `wid` with its macvk context: `config()` in `video/out/mac_common.swift` always builds and orders front its own window. Torflix's patch makes `config()` add mpv's Metal `View` to the host view instead, forwards size, scale, screen and occlusion changes from the host window, and sizes the Vulkan swapchain from the view's bounds. With upstream libmpv the video opens in a separate window, which `focus-on=never` keeps from activating the app, and the diagnostics say the video is not embedded. The diagnostics read the `CAMetalLayer` mpv adds inside the host view, so they report the video layer rather than GPUI's SDR layer.

Fullscreen belongs to the app window in every case. mpv's own fullscreen, window title, geometry and key bindings are off.

## Checks without a desktop

`cargo test --workspace --locked` runs GPUI's test platform in process. It opens no real window, takes no focus and simulates keys, resizes, fullscreen and screen reader activation. The tests in `crates/desktop/src/home/tests.rs` check:

- Arrows, Home, End, Tab and Shift+Tab, including column-preserving Up and Down and staying put past either end.
- At 520, 1280 and 3440 pixels wide the selected card stays fully in view.
- The AccessKit tree names every shelf, labels each card with its whole title and progress, and holds tens of cards for a 2000-card shelf rather than all of them.
- Player keys reach libmpv in order, F toggles the window's fullscreen without reaching libmpv, the bar hides after three quiet seconds and returns on any key, and focus stays on the player throughout.
- The player page exposes the toolbar, its buttons, the position and the framing panel to screen readers.
- Live progress reaches the card while Home is showing. When a session ends in fullscreen, the window leaves fullscreen and focus returns to the played card.
- Mouse movement and double clicks over the video reach the player, not the native surface below.
- Widening the window at the end of a shelf renders the cards it reveals on the next frame.
- The control bar wraps and keeps every button inside the 420-pixel minimum window.

GPUI and libmpv output still need a real display for HDR, input routing through the native surface, tray restoration and frame pacing.

## Evidence and limits

All on Windows 11 Education build 26300 with an RTX 4070 Ti and a Dell AW3423DW at 3440×1440, 120 Hz, HDR on.

- **Scroll.** A release `--bench-scroll 15` scrolled the Recommended shelf of 2000 cards by 24 pixels per frame, 43,224 pixels over 1,801 frames. Frame interval p50 8.33 ms, p95 8.57, p99 8.76, max 12.36. Building the elements took 0.06 ms at p50 and 0.44 at most. Only 142 posters were decoded because loads for cards that left the viewport were cancelled. At most 160 decoded posters are kept, and evicted images are dropped from the GPU atlas. Started with `--background`, so without focus, the same bench ran at exactly 30 fps (33.33 ms).
- **Idle.** Release Home with nothing playing used 1.30–1.46% of one core, an 86 MB working set and 129 MB private memory. Hidden to the tray it used 0.31% of one core. Rendering stopped 1.5 seconds after launch. The remaining cost is GPUI's Windows vsync thread invalidating the window every frame. One run, not reproduced, measured 5.96% and 256 MB.
- **Resize.** Requested sizes applied exactly, the 420×480 minimum held at 150% scaling, and narrow and 3440-pixel layouts kept titles clamped to two lines with an ellipsis.
- **Accessibility.** UI Automation saw the Home region, shelf headings, the status line, scroll buttons and one list per shelf with its items labelled by full title and progress. Selection was exposed through the active descendant, so a screen reader followed arrows and Tab.
- **Tray.** Closing the window hid it and kept the process running. Clicking the icon restored the window with keyboard focus, and its menu quit cleanly. Windows 11 places a new icon in the overflow area.
- **Windows HDR output passes with the embedded surface.** A release `--play --background` run of the HDR pattern opened the window without taking focus. mpv's log shows a flip-model swapchain on the child window in R10G10B10A2 with `RGB_FULL_G2084_NONE_P2020`, sized 1920×1182, the video area above the bar at 150% scaling. Every sample of a 30-second run read `DXGI PQ / BT.2020 · 10 bpc · 1060 nit peak` with zero output and decoder drops. A Windows Graphics Capture of the whole app window in FP16 scRGB read the pattern patches as 0.0001, 0.0018, 0.041, 1.25, 2.54, 5.01 and 12.19. That is about 100, 203, 401 and 975 cd/m² for the four bright patches, matching the separate-window capture in the [playback probe](playback-probe.md#evidence-and-limits). GPUI's control bar in the same frame peaked at 3.0, SDR white at the system's 240 cd/m² SDR level. The SDR pattern played into the same PQ target with zero drops. No second window existed.
- **Player, separate-window version.** Before the video moved into the app window, the card updated live, Q returned focus to the card, resume restarted at the recorded position and fullscreen and Escape restored the window. The headless tests now cover the same flow.
- **Hand checks on Windows pass.** With the video embedded, a person at the machine played from Home, used the bar buttons and the details panel over the video area, entered fullscreen with F and a double click, saw the bar hide after three seconds and return on mouse movement, left with Escape, and kept keyboard control without clicking. H and C moved between Home and the player with live progress on the card, Stop returned focus to the card, playing again resumed, and the tray restored the window. The run stayed at `DXGI PQ / BT.2020` with zero drops.
- **macOS, M2 Air, macOS 27.3, built-in display at 60 Hz, mpv 0.41.0 with the patch.** The patch compiled unchanged. Torflix linked it, and fmt, clippy and all tests passed. During HDR and SDR `--play --background` runs the process had exactly one window. mpv logged `Embedded into host view`, then sized its swapchain 2560×1577 pixels, the full width of the 2560×1720 content above the 143-pixel bar. HDR played 35 s with zero output and decoder drops into a `bgr10a2Unorm` layer in `ITUR_2100_PQ` with HDR active and metadata attached, and Torflix's diagnostics read that layer inside the host view: `Metal ITUR_2100_PQ · BGR10A2 · EDR on`. SDR played 20 s with zero drops into `ITUR_709` with EDR off. In runs started after headroom had decayed, macOS sometimes granted the embedded layer no headroom: 4 of 10 stayed at 1.00× with EDR requested, and the cause is unknown. While the video is visible and an EDR layer has had no headroom for a second, Torflix now turns `wantsExtendedDynamicRangeContent` off and on, once per layer, because no headroom is also correct at low brightness. With it all 10 runs of the final build reached 2.00×, three of them after the single re-request at about 1.1 s, as did 11 of 11 runs of an earlier version. With Homebrew's unpatched mpv the same runs played in a second 1920×1080 window.
- **macOS performance.** Idle Home used 0.0–0.1% CPU and a 131 MB footprint. In front, the scroll bench moved 21,480 pixels through the Recommended shelf of 2000 cards over 895 frames: frame interval p50 16.67 ms, p95 23.09, p99 23.96, max 51.82, with element build at most 0.35 ms and 138 posters decoded. The median holds 60 Hz, but about one frame in twenty took 23 ms. That is not yet profiled. Started with `--background`, behind another window, it ran at exactly 30 fps, as on Windows without focus.
- **Not checked on macOS.** No screenshot was possible because the test process lacked Screen Recording permission, so the layout was inferred from window and swapchain sizes. Clicks over the video, fullscreen and the tray still need a hand check on the Mac.
- **Not yet verified.** Display changes and monitor disconnect with the embedded surface. Cross-checking from Windows fails because native dependencies need each platform's C toolchain.
- GPUI 0.3.0 panics if `request_animation_frame` is called while a window is being built. `App::hide` does nothing on Windows, so the tray hides the `HWND` directly.
