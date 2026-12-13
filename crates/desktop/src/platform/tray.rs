//! The tray icon, and hiding the window to it. Windows and macOS only:
//! tray-icon needs a GTK main loop on Linux, which GPUI does not run, so
//! Linux keeps the window in the taskbar and closing it quits.

use gpui::{App, Window};

// Only the tray sends these, and Linux has none.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub enum Command {
    Show,
    Quit,
}

#[cfg(any(windows, target_os = "macos"))]
#[allow(unused_imports)]
pub use imp::Tray;

#[cfg(not(any(windows, target_os = "macos")))]
pub struct Tray;

#[cfg(not(any(windows, target_os = "macos")))]
pub fn install(_: async_channel::Sender<Command>) -> Result<Tray, String> {
    Err("No tray on this platform".into())
}

#[cfg(any(windows, target_os = "macos"))]
pub use imp::install;

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use std::sync::Arc;

    use image::imageops::FilterType;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    use super::Command;

    pub type Tray = tray_icon::TrayIcon;

    /// Call on the main thread once the app is running. Tray and menu
    /// events arrive on the main thread and are forwarded without polling.
    pub fn install(send: async_channel::Sender<Command>) -> Result<Tray, String> {
        let error = |e: &dyn std::fmt::Display| e.to_string();
        let master = image::load_from_memory_with_format(
            include_bytes!("../../../../assets/torflix.png"),
            image::ImageFormat::Png,
        )
        .map_err(|e| error(&e))?
        .into_rgba8();
        let icon = image::imageops::resize(&master, 64, 64, FilterType::Triangle);
        let icon = Icon::from_rgba(icon.into_raw(), 64, 64).map_err(|e| error(&e))?;
        let show = MenuItem::with_id("show", "Show Torflix", true, None);
        let quit = MenuItem::with_id("quit", "Quit Torflix", true, None);
        let menu = Menu::with_items(&[&show, &PredefinedMenuItem::separator(), &quit])
            .map_err(|e| error(&e))?;
        let menu_send = send.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let command = if event.id == "quit" {
                Command::Quit
            } else {
                Command::Show
            };
            let _ = menu_send.try_send(command);
        })));
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = send.try_send(Command::Show);
            }
        }));
        TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("Torflix")
            .with_icon(icon)
            .build()
            .map_err(|e| error(&e))
    }
}

#[cfg(windows)]
fn hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(windows::Win32::Foundation::HWND(
            handle.hwnd.get() as *mut std::ffi::c_void
        )),
        _ => None,
    }
}

/// GPUI has no way to hide one window on Windows, so use the HWND directly.
pub fn hide(window: &mut Window, cx: &mut App) {
    #[cfg(windows)]
    if let Some(hwnd) = hwnd(window) {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
        // The handle belongs to this live window on this, its owning thread.
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
    #[cfg(target_os = "macos")]
    cx.hide();
    let _ = (window, cx);
}

pub fn show(window: &mut Window, cx: &mut App) {
    #[cfg(windows)]
    if let Some(hwnd) = hwnd(window) {
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };
        // As above. A tray click allows this process to take the foreground.
        unsafe {
            let minimized = IsIconic(hwnd).as_bool();
            let _ = ShowWindow(hwnd, if minimized { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(hwnd);
        }
    }
    #[cfg(target_os = "macos")]
    cx.activate(true);
    let _ = cx;
    window.activate_window();
}
