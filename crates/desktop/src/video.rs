//! The native surface libmpv presents into, inside the app window.
//!
//! libmpv keeps its own swapchain, so HDR output never passes through GPUI's
//! SDR renderer. GPUI only lays out the video element and keeps the native
//! surface on top of it.
//!
//! - Windows: a disabled child HWND. GPUI composites its DirectComposition
//!   visual below child windows, so nothing GPUI draws can cover the video.
//!   The player keeps its controls beside the video. Because the child is
//!   disabled, Windows sends its mouse input to the GPUI window, which also
//!   keeps keyboard focus.
//! - macOS: an `NSView` attached with GPUI's `NativeView`, which composites
//!   it beneath GPUI content. Upstream libmpv ignores `wid` on macOS and opens
//!   its own window, so this needs libmpv built with
//!   `tools/mpv-macos/wid-embedding.patch`.
//! - Linux: not implemented yet.

#[cfg(windows)]
pub use windows_host::Host;

#[cfg(target_os = "macos")]
pub use mac_host::Host;

#[cfg(not(any(windows, target_os = "macos")))]
pub use other::Host;

#[cfg(not(any(windows, target_os = "macos")))]
mod other {
    use gpui::{AnyElement, App, IntoElement, Window};

    pub struct Host;

    impl Host {
        pub fn new(_: &mut Window, _: &mut App) -> Result<Self, String> {
            Err("Embedded video is not implemented on this platform yet".into())
        }
        pub fn id(&self) -> i64 {
            0
        }
        pub fn element(self: &std::rc::Rc<Self>) -> AnyElement {
            gpui::Empty.into_any_element()
        }
        pub fn hide(&self) {}
    }
}

#[cfg(windows)]
mod windows_host {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{AnyElement, App, Bounds, IntoElement, Pixels, Styled, Window, canvas};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SW_HIDE, SWP_NOACTIVATE,
        SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WNDCLASSW,
        WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DISABLED,
    };
    use windows::core::w;

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // Nothing to handle: mpv adds its own child and paints it.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    pub struct Host {
        hwnd: HWND,
        /// Last position and size in device pixels, while shown.
        placed: Cell<Option<(i32, i32, i32, i32)>>,
    }

    impl Host {
        pub fn new(window: &mut Window, _: &mut App) -> Result<Self, String> {
            let parent = match HasWindowHandle::window_handle(window)
                .map_err(|e| e.to_string())?
                .as_raw()
            {
                RawWindowHandle::Win32(handle) => HWND(handle.hwnd.get() as *mut _),
                _ => return Err("The app window has no HWND".into()),
            };
            let class = w!("TorflixVideo");
            // Registering twice fails harmlessly with the class still usable.
            // SAFETY: Plain Win32 calls on the thread that owns the parent.
            let hwnd = unsafe {
                let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                    ..Default::default()
                });
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    None,
                    WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_DISABLED,
                    0,
                    0,
                    0,
                    0,
                    Some(parent),
                    None,
                    Some(instance.into()),
                    None,
                )
                .map_err(|e| e.to_string())?
            };
            Ok(Self {
                hwnd,
                placed: Cell::new(None),
            })
        }

        /// The value for mpv's `wid` option.
        pub fn id(&self) -> i64 {
            self.hwnd.0 as i64
        }

        fn place(&self, bounds: Bounds<Pixels>, scale: f32) {
            let device = |v: Pixels| (f32::from(v) * scale).round() as i32;
            let rect = (
                device(bounds.origin.x),
                device(bounds.origin.y),
                device(bounds.size.width).max(1),
                device(bounds.size.height).max(1),
            );
            if self.placed.replace(Some(rect)) == Some(rect) {
                return;
            }
            // SAFETY: Our own child window, on its owning thread.
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    rect.0,
                    rect.1,
                    rect.2,
                    rect.3,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                )
            };
        }

        /// Hide the surface when its element is not painted.
        pub fn hide(&self) {
            if self.placed.take().is_some() {
                // SAFETY: As above.
                let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            }
        }

        /// Fills its parent and keeps the native surface over it.
        pub fn element(self: &Rc<Self>) -> AnyElement {
            let host = self.clone();
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| host.place(bounds, window.scale_factor()),
            )
            .size_full()
            .into_any_element()
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            // SAFETY: As above. libmpv has destroyed its own child by now.
            let _ = unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

#[cfg(target_os = "macos")]
mod mac_host {
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gpui::{AnyElement, App, IntoElement, NativeView, Window, rgb};
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly, Message};
    use objc2_app_kit::{NSView, NSWindowOcclusionState};
    use objc2_core_foundation::CGRect;
    use objc2_core_graphics::CGColorSpace;
    use objc2_quartz_core::CAMetalLayer;

    pub struct Host {
        view: Retained<NSView>,
        native: NativeView,
        /// Since when a visible EDR video layer has had no headroom.
        stuck_since: Cell<Option<Instant>>,
        /// The video layer EDR was last requested again for, kept alive so
        /// a later layer can never reuse its address.
        renewed: RefCell<Option<Retained<CAMetalLayer>>>,
    }

    impl Host {
        pub fn new(window: &mut Window, cx: &mut App) -> Result<Self, String> {
            let mtm = MainThreadMarker::new().ok_or("Not on the main thread")?;
            let view = NSView::initWithFrame(NSView::alloc(mtm), CGRect::default());
            view.setWantsLayer(true);
            // SAFETY: A new view in no hierarchy. GPUI owns its frame from now on.
            let native = unsafe { NativeView::new(NonNull::from(&*view).cast(), window, cx) }
                .map_err(|e| format!("{e:#}"))?;
            native.set_background(rgb(0x000000), cx);
            Ok(Self {
                view,
                native,
                stuck_since: Cell::new(None),
                renewed: RefCell::new(None),
            })
        }

        /// The value for mpv's `wid` option.
        pub fn id(&self) -> i64 {
            Retained::as_ptr(&self.view) as i64
        }

        /// GPUI hides a native view whenever its element is not painted.
        pub fn hide(&self) {}

        /// The player covers this with an occluding element, so GPUI keeps
        /// the mouse and mpv's view never takes input or keyboard focus.
        pub fn element(self: &Rc<Self>) -> AnyElement {
            self.native.clone().into_any_element()
        }

        /// The Metal layer mpv's macvk context added inside the host view.
        pub fn video_layer(&self) -> Option<Retained<CAMetalLayer>> {
            fn find(view: &NSView) -> Option<Retained<CAMetalLayer>> {
                if let Some(layer) = view.layer().and_then(|l| l.downcast::<CAMetalLayer>().ok()) {
                    return Some(layer);
                }
                view.subviews().to_vec().iter().find_map(|v| find(v))
            }
            find(&self.view)
        }

        /// macOS sometimes never grants headroom to the embedded layer's EDR
        /// request, in about four runs in ten on the M2 Air. Asking once more
        /// after a second without headroom fixed every such run. Only once per
        /// layer, because no headroom is also correct at low brightness.
        fn renew_edr(
            &self,
            layer: &CAMetalLayer,
            current: f64,
            potential: f64,
            window: &objc2_app_kit::NSWindow,
        ) {
            let renewed = self
                .renewed
                .borrow()
                .as_deref()
                .is_some_and(|r| std::ptr::eq(r, layer));
            let stuck = layer.wantsExtendedDynamicRangeContent()
                && potential > 1.0
                && current <= 1.0
                && !renewed
                && !self.view.isHiddenOrHasHiddenAncestor()
                && window
                    .occlusionState()
                    .contains(NSWindowOcclusionState::Visible);
            if !stuck {
                self.stuck_since.set(None);
                return;
            }
            let now = Instant::now();
            match self.stuck_since.get() {
                None => self.stuck_since.set(Some(now)),
                Some(since) if now - since >= Duration::from_secs(1) => {
                    layer.setWantsExtendedDynamicRangeContent(false);
                    layer.setWantsExtendedDynamicRangeContent(true);
                    *self.renewed.borrow_mut() = Some(layer.retain());
                    self.stuck_since.set(None);
                    eprintln!("Requested EDR headroom again for the video layer");
                }
                Some(_) => {}
            }
        }

        /// The output of the embedded video layer, never GPUI's own SDR Metal
        /// layer. Both the screen and its current headroom can change while
        /// playing.
        pub fn display(&self) -> Option<String> {
            let layer = self.video_layer()?;
            let window = self.view.window()?;
            let screen = window.screen()?;
            let current = screen.maximumExtendedDynamicRangeColorComponentValue();
            let potential = screen.maximumPotentialExtendedDynamicRangeColorComponentValue();
            self.renew_edr(&layer, current, potential, &window);
            let space = CGColorSpace::name(layer.colorspace().as_deref())?.to_string();
            let space = space.strip_prefix("kCGColorSpace").unwrap_or(&space);
            let edr = if !layer.wantsExtendedDynamicRangeContent() {
                "off"
            } else if current <= 1.0 {
                "on, no headroom"
            } else {
                "on"
            };
            let metadata = if layer.EDRMetadata().is_some() {
                "present"
            } else {
                "absent"
            };
            // Metal pixel format identifiers are stable across SDK versions.
            let format = match layer.pixelFormat().0 {
                80 | 81 => "BGRA8",
                90 => "RGB10A2",
                94 => "BGR10A2",
                115 => "RGBA16F",
                _ => "unknown format",
            };
            Some(format!(
                "Metal {space}  ·  {format}  ·  EDR {edr}\nHeadroom {current:.2}× of {potential:.2}×  ·  Metadata {metadata}"
            ))
        }
    }
}
