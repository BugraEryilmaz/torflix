//! Whether a game or another app fills a screen, so that background
//! transfers can stay out of its way.

/// Whether another app is fullscreen on any screen and still in view there.
/// Asks Windows alone, never the apps, so an app that hangs cannot hold it up.
#[cfg(windows)]
pub fn running() -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetShellWindow, SPI_GETSCREENSAVERRUNNING,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut saver = windows::core::BOOL(0);
    let mut look = Look {
        desktop: HWND::default(),
        shell: 0,
        screens: Screens::default(),
    };
    // The first writes a BOOL. The windows are gone through before the last
    // returns, on this thread, so `look` outlives every use of it.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETSCREENSAVERRUNNING,
            0,
            Some((&raw mut saver).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if saver.as_bool() {
            return false;
        }
        look.desktop = GetShellWindow();
        look.shell = process(look.desktop);
        // Stopping early counts as an error.
        let _ = EnumWindows(Some(see), LPARAM(&raw mut look as isize));
    }
    look.screens.fullscreen
}

/// Not told apart on macOS, where the setting is not offered.
#[cfg(target_os = "macos")]
pub fn running() -> bool {
    false
}

/// What the windows seen so far, the topmost first, say of each screen.
#[cfg(windows)]
#[derive(Default)]
struct Screens {
    /// Those whose topmost large window was seen. What lies under it is
    /// out of view.
    settled: Vec<isize>,
    fullscreen: bool,
}

#[cfg(windows)]
impl Screens {
    /// A window that fills this screen, all of it if `fullscreen` and else
    /// at least what the taskbar leaves.
    fn see(&mut self, screen: isize, fullscreen: bool) {
        if !self.settled.contains(&screen) {
            self.settled.push(screen);
            self.fullscreen |= fullscreen;
        }
    }
}

#[cfg(windows)]
struct Look {
    /// Under every window, until the viewer asks to see it.
    desktop: windows::Win32::Foundation::HWND,
    /// The process of the desktop, the taskbar and the window switcher.
    shell: u32,
    screens: Screens,
}

#[cfg(windows)]
fn process(window: windows::Win32::Foundation::HWND) -> u32 {
    let mut id = 0;
    // Writes the id, and nothing for a window that is gone.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(window, Some(&mut id))
    };
    id
}

#[cfg(windows)]
unsafe extern "system" fn see(
    window: windows::Win32::Foundation::HWND,
    look: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed,
        WINDOW_EX_STYLE, WINDOW_STYLE, WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT, WS_THICKFRAME,
    };
    // SAFETY: `running` passes its own `Look`, and nothing else uses it
    // while the windows are gone through. The rest only read, or write
    // into the local they are given.
    unsafe {
        let look = &mut *(look.0 as *mut Look);
        if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
            return true.into();
        }
        // Overlays, which let clicks through or never take the keyboard.
        let kind = WINDOW_EX_STYLE(GetWindowLongW(window, GWL_EXSTYLE) as u32);
        let overlay = WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
        if kind.0 & overlay.0 != 0 && window != look.desktop {
            return true.into();
        }
        let screen = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut at = RECT::default();
        if !GetMonitorInfoW(screen, &mut info).as_bool() || GetWindowRect(window, &mut at).is_err()
        {
            return true.into();
        }
        let covers = |area: RECT| {
            at.left <= area.left
                && at.top <= area.top
                && at.right >= area.right
                && at.bottom >= area.bottom
        };
        // A smaller one leaves what is under it in view.
        if !covers(info.rcWork) {
            return true.into();
        }
        // On another virtual desktop, or a store app that is suspended.
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return true.into();
        }
        // A maximized window with a frame covers a screen that has no
        // taskbar, or one that hides, as a fullscreen one does.
        let style = WINDOW_STYLE(GetWindowLongW(window, GWL_STYLE) as u32);
        let maximized = IsZoomed(window).as_bool()
            && style.0 & (WS_CAPTION | WS_THICKFRAME).0 != 0
            && info.rcWork == info.rcMonitor;
        let owner = process(window);
        let fullscreen = covers(info.rcMonitor)
            && !maximized
            && owner != look.shell
            && owner != std::process::id();
        look.screens.see(screen.0 as isize, fullscreen);
        (!look.screens.fullscreen).into()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::Screens;

    /// The windows that fill one of two screens, the topmost first, as
    /// (screen, is fullscreen).
    fn fullscreen(windows: &[(isize, bool)]) -> bool {
        let mut screens = Screens::default();
        for (screen, fullscreen) in windows {
            screens.see(*screen, *fullscreen);
        }
        screens.fullscreen
    }

    #[test]
    fn a_fullscreen_app_counts_on_any_screen_while_it_is_in_view() {
        assert!(!fullscreen(&[]));
        // A maximized window on the first screen, a game on the second.
        assert!(fullscreen(&[(1, false), (2, true)]));
        // The game is under the maximized window.
        assert!(!fullscreen(&[(1, false), (1, true), (2, false)]));
    }
}
