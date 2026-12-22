//! Whether the system asks apps to keep still: Windows' "Animation effects"
//! and macOS's "Reduce motion".

#[cfg(windows)]
pub fn reduced() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut animates = windows::core::BOOL(1);
    // Writes the setting into the BOOL it is given.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animates).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !animates.as_bool()
}

#[cfg(target_os = "macos")]
pub fn reduced() -> bool {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: both are plain getters of AppKit's shared workspace, read on
    // the main thread the interface runs on.
    unsafe {
        let workspace: Option<Retained<AnyObject>> =
            msg_send![class!(NSWorkspace), sharedWorkspace];
        workspace.is_some_and(|w| msg_send![&*w, accessibilityDisplayShouldReduceMotion])
    }
}
