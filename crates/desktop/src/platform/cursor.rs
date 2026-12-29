//! Hiding the pointer over fullscreen video until the mouse moves. On macOS
//! AppKit does all of it. Windows only clears the pointer, and asks the window
//! for it again whenever something changes beneath it, with the mouse at rest:
//! a tooltip that goes, the video's own window. GPUI answers by showing it, and
//! does not tell of a move that was none, so the answer is given here first.

#[cfg(windows)]
pub use windows_pointer::{hide_until_moved, watch};

#[cfg(windows)]
mod windows_pointer {
    use std::cell::Cell;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, HTCLIENT, SetCursor, WM_NCDESTROY, WM_SETCURSOR,
    };

    const ID: usize = 1;

    thread_local! {
        /// Where the pointer was hidden, until it is seen elsewhere. Inside,
        /// none where Windows does not say.
        static HIDDEN: Cell<Option<Option<POINT>>> = const { Cell::new(None) };
    }

    fn position() -> Option<POINT> {
        let mut at = POINT::default();
        // SAFETY: Writes into the local it is given.
        unsafe { GetCursorPos(&mut at) }.ok().map(|()| at)
    }

    pub fn hide_until_moved() {
        HIDDEN.set(Some(position()));
        // SAFETY: Takes no pointers; `None` clears the pointer.
        unsafe { SetCursor(None) };
    }

    /// Keep the pointer hidden over `window`, one of this thread's, for as
    /// long as the mouse rests.
    pub fn watch(window: HWND) {
        // SAFETY: Our own window, on its own thread. The procedure holds
        // nothing and is taken off again as the window goes.
        if !unsafe { SetWindowSubclass(window, Some(procedure), ID, 0) }.as_bool() {
            log::warn!("The pointer may come back over fullscreen video");
        }
    }

    fn still_hidden() -> bool {
        let still = HIDDEN.get().is_some_and(|at| at == position());
        if !still {
            HIDDEN.set(None);
        }
        still
    }

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        // SAFETY: Called by Windows on the window's thread, with its own
        // arguments, which go on as they came.
        unsafe {
            match message {
                WM_SETCURSOR if (lparam.0 & 0xffff) as u32 == HTCLIENT && still_hidden() => {
                    SetCursor(None);
                    return LRESULT(1);
                }
                WM_NCDESTROY => {
                    let _ = RemoveWindowSubclass(window, Some(procedure), ID);
                }
                _ => {}
            }
            DefSubclassProc(window, message, wparam, lparam)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetCursor, IDC_ARROW, LoadCursorW, SendMessageW,
            WINDOW_EX_STYLE, WINDOW_STYLE,
        };
        use windows::core::w;

        /// Windows asks for the pointer again with the mouse at rest. The
        /// window is never shown, and the pointer over other programs is
        /// theirs.
        #[test]
        fn a_hidden_pointer_stays_hidden_until_the_mouse_moves() {
            // SAFETY: A window of this thread, destroyed below.
            unsafe {
                let window = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    None,
                    WINDOW_STYLE::default(),
                    0,
                    0,
                    10,
                    10,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                watch(window);
                let arrow = LoadCursorW(None, IDC_ARROW).unwrap();
                let ask = || {
                    // What GPUI shows when it is asked.
                    SetCursor(Some(arrow));
                    let lparam = LPARAM(HTCLIENT as isize);
                    SendMessageW(
                        window,
                        WM_SETCURSOR,
                        Some(WPARAM(window.0 as usize)),
                        Some(lparam),
                    );
                    GetCursor().is_invalid()
                };
                assert!(!ask(), "in sight before");
                // Tried again when the mouse is used just then.
                let kept = (0..20).any(|_| {
                    hide_until_moved();
                    ask()
                });
                assert!(kept, "asked for while it rests");
                HIDDEN.set(Some(Some(POINT { x: -9999, y: -9999 })));
                assert!(!ask(), "it was moved");
                assert!(HIDDEN.get().is_none());
                DestroyWindow(window).unwrap();
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub fn hide_until_moved() {
    objc2_app_kit::NSCursor::setHiddenUntilMouseMoves(true);
}
