//! The tray icon, and hiding the window to it.

use gpui::{AnyWindowHandle, App, AsyncApp, Window};

pub enum Command {
    Show,
    /// Pause or resume background work.
    TogglePause,
    Quit,
}

pub use imp::Tray;

pub use imp::install;

mod imp {
    use std::sync::Arc;

    use image::imageops::FilterType;
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    use super::Command;

    /// The icon, kept alive while the app runs, and its pause item.
    pub struct Tray {
        _icon: tray_icon::TrayIcon,
        pause: Option<CheckMenuItem>,
    }

    impl Tray {
        /// Show whether background work is paused.
        pub fn set_paused(&self, paused: bool) {
            if let Some(pause) = &self.pause {
                pause.set_checked(paused);
            }
        }
    }

    /// Call on the main thread once the app is running. Tray and menu
    /// events arrive on the main thread and are forwarded without polling.
    /// `paused` is None when no background work runs.
    pub fn install(
        send: async_channel::Sender<Command>,
        paused: Option<bool>,
    ) -> Result<Tray, String> {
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
        let menu =
            Menu::with_items(&[&show, &PredefinedMenuItem::separator()]).map_err(|e| error(&e))?;
        let pause = paused.map(|paused| {
            CheckMenuItem::with_id("pause", "Pause background work", true, paused, None)
        });
        if let Some(pause) = &pause {
            menu.append_items(&[pause, &PredefinedMenuItem::separator()])
                .map_err(|e| error(&e))?;
        }
        menu.append(&quit).map_err(|e| error(&e))?;
        let menu_send = send.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let command = match event.id.as_ref() {
                "quit" => Command::Quit,
                "pause" => Command::TogglePause,
                _ => Command::Show,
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
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("Torflix")
            .with_icon(icon)
            .build()
            .map_err(|e| error(&e))?;
        Ok(Tray { _icon: icon, pause })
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

/// Call from a task, not from inside an update: Windows calls GPUI's window
/// procedure while the window is shown, and during an update that loses the
/// frame and the input it brings.
pub fn show(window: AnyWindowHandle, cx: &mut AsyncApp) -> anyhow::Result<()> {
    #[cfg(windows)]
    if let Some(hwnd) = window.update(cx, |_, window, _| hwnd(window))? {
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };
        // As above. A tray click allows this process to take the foreground,
        // and so does a second launch.
        unsafe {
            let minimized = IsIconic(hwnd).as_bool();
            let _ = ShowWindow(hwnd, if minimized { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(hwnd);
        }
    }
    window.update(cx, |_, window, _cx| {
        #[cfg(target_os = "macos")]
        _cx.activate(true);
        window.activate_window();
    })
}
