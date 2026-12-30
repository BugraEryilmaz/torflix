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

/// Keeps the computer from falling asleep by itself for as long as it is
/// kept: a phone plays a film from it. The screen may go dark.
pub struct Awake(#[allow(dead_code)] Option<awake::Request>);

impl Awake {
    pub fn new() -> Self {
        let request = awake::Request::new();
        if request.is_none() {
            log::warn!("Cannot keep the computer awake");
        }
        Self(request)
    }
}

impl Default for Awake {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "macos")]
mod awake {
    use std::ffi::{CStr, c_char, c_void};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            kind: *const c_void,
            level: u32,
            name: *const c_void,
            id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
        fn CFStringCreateWithCString(
            allocator: *const c_void,
            text: *const c_char,
            encoding: u32,
        ) -> *const c_void;
    }
    const UTF8: u32 = 0x0800_0100;
    const ON: u32 = 255;

    pub struct Request(u32);

    impl Request {
        pub fn new() -> Option<Self> {
            let string = |text: &CStr| {
                // SAFETY: the text ends with a zero and is copied.
                unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) }
            };
            let kind = string(c"PreventUserIdleSystemSleep");
            let name = string(c"A phone plays a film from Torflix");
            if kind.is_null() || name.is_null() {
                return None;
            }
            let mut id = 0;
            // SAFETY: both strings are valid, and released once each.
            let result = unsafe {
                let result = IOPMAssertionCreateWithName(kind, ON, name, &mut id);
                CFRelease(kind);
                CFRelease(name);
                result
            };
            (result == 0).then_some(Self(id))
        }
    }

    impl Drop for Request {
        fn drop(&mut self) {
            // SAFETY: the assertion was made above and is released once.
            unsafe { IOPMAssertionRelease(self.0) };
        }
    }
}

#[cfg(windows)]
mod awake {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Power::{
        PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
    };
    use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
    use windows::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };
    use windows::core::PWSTR;

    pub struct Request(HANDLE);

    // SAFETY: the handle may be closed on any thread.
    unsafe impl Send for Request {}
    unsafe impl Sync for Request {}

    impl Request {
        pub fn new() -> Option<Self> {
            let mut why: Vec<u16> = "A phone plays a film from Torflix\0"
                .encode_utf16()
                .collect();
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: PWSTR(why.as_mut_ptr()),
                },
            };
            // SAFETY: the text lives through the call, which copies it.
            unsafe {
                let request = Self(PowerCreateRequest(&context).ok()?);
                PowerSetRequest(request.0, PowerRequestSystemRequired).ok()?;
                Some(request)
            }
        }
    }

    impl Drop for Request {
        /// Which ends the request too.
        fn drop(&mut self) {
            // SAFETY: the handle is this one's own.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// The phone app keeps itself awake while it plays.
#[cfg(not(any(windows, target_os = "macos")))]
mod awake {
    pub struct Request;

    impl Request {
        pub fn new() -> Option<Self> {
            Some(Self)
        }
    }
}

#[cfg(test)]
mod tests {
    /// The system takes the request, and it can be made more than once.
    #[test]
    fn the_computer_can_be_kept_awake() {
        let one = super::awake::Request::new();
        let two = super::awake::Request::new();
        assert!(one.is_some() && two.is_some());
    }
}
