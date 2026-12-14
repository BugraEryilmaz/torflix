//! Hiding the pointer over fullscreen video. It comes back as soon as the
//! mouse moves: on Windows GPUI sets the cursor again on the next
//! `WM_SETCURSOR`, and on macOS AppKit does it.

#[cfg(windows)]
pub fn hide_until_moved() {
    use windows::Win32::UI::WindowsAndMessaging::SetCursor;
    // Takes no pointers; `None` clears the cursor until it is set again.
    unsafe { SetCursor(None) };
}

#[cfg(target_os = "macos")]
pub fn hide_until_moved() {
    objc2_app_kit::NSCursor::setHiddenUntilMouseMoves(true);
}
