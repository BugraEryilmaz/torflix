# Vendored crates

## gpui_renderer_d3d11 0.3.0

GPUI's Direct3D 11 renderer for Windows, copied unchanged from crates.io except for one line in `src/directx_renderer.rs`: `DirectComposition::new` creates its target with `CreateTargetForHwnd(hwnd, true)` instead of `false`. That puts GPUI's visual tree above the window's child windows. libmpv presents video into a child window, so with the upstream setting nothing GPUI draws can cover the video; with this change the player's controls and panels are drawn over it, and the video shows through wherever GPUI leaves the window transparent.

The workspace's `[patch.crates-io]` points at this copy. When GPUI is upgraded, copy the new release here and reapply the change, or drop the copy if GPUI gains an option for it.
