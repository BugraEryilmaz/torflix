//! Whether the computer runs on battery, so preparation can wait for mains
//! power. `None` when it cannot be told, which counts as mains power.

#[cfg(windows)]
pub fn on_battery() -> Option<bool> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut status = SYSTEM_POWER_STATUS::default();
    // Writes the status into the struct it is given.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    match status.ACLineStatus {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
pub fn on_battery() -> Option<bool> {
    use std::ffi::{CStr, c_char, c_void};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> *const c_void;
        fn IOPSGetProvidingPowerSourceType(snapshot: *const c_void) -> *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
        fn CFStringGetCString(
            string: *const c_void,
            buffer: *mut c_char,
            size: isize,
            encoding: u32,
        ) -> u8;
    }
    const UTF8: u32 = 0x0800_0100;
    // The snapshot is ours to release. The type string belongs to it and
    // is read before the release.
    unsafe {
        let snapshot = IOPSCopyPowerSourcesInfo();
        if snapshot.is_null() {
            return None;
        }
        let kind = IOPSGetProvidingPowerSourceType(snapshot);
        let mut buffer = [0 as c_char; 64];
        let read = !kind.is_null()
            && CFStringGetCString(kind, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) != 0;
        let text = read.then(|| {
            CStr::from_ptr(buffer.as_ptr())
                .to_string_lossy()
                .into_owned()
        });
        CFRelease(snapshot);
        match text.as_deref() {
            Some("Battery Power") => Some(true),
            Some("AC Power") | Some("UPS Power") => Some(false),
            _ => None,
        }
    }
}

/// The phone's own app asks the system and pauses the work itself.
#[cfg(target_os = "ios")]
pub fn on_battery() -> Option<bool> {
    None
}
