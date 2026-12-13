//! The subset of libmpv client.h used by the playback worker.
//! All handle calls, including teardown, stay on that worker.
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::{ptr, sync::Mutex};

use crate::stream::Input;

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
    playlist_entry_id: i64,
}

#[repr(C)]
struct StartFile {
    playlist_entry_id: i64,
}

#[cfg_attr(windows, link(name = "libmpv-2", kind = "raw-dylib"))]
#[cfg_attr(not(windows), link(name = "mpv"))]
unsafe extern "C" {
    fn mpv_create() -> *mut c_void;
    fn mpv_initialize(ctx: *mut c_void) -> c_int;
    fn mpv_terminate_destroy(ctx: *mut c_void);
    fn mpv_error_string(code: c_int) -> *const c_char;
    fn mpv_set_option_string(ctx: *mut c_void, key: *const c_char, value: *const c_char) -> c_int;
    fn mpv_command(ctx: *mut c_void, args: *const *const c_char) -> c_int;
    fn mpv_get_property_string(ctx: *mut c_void, name: *const c_char) -> *mut c_char;
    fn mpv_free(data: *mut c_void);
    fn mpv_wait_event(ctx: *mut c_void, timeout: f64) -> *const Event;
}

/// `mpv_end_file_reason`: the file played to its end.
pub const END_EOF: i32 = 0;

pub enum Update {
    Idle,
    /// The player is shutting down.
    Close,
    /// A playlist entry began loading.
    Start(i64),
    /// A playlist entry ended. `error` is set when it failed.
    End {
        entry: i64,
        reason: i32,
        error: Option<String>,
    },
    /// The current file was opened and its tracks are known.
    Loaded,
    /// Playback (re)started after loading or seeking: a frame is ready.
    Restart,
    Other,
}

pub struct Mpv(*mut c_void, Box<Mutex<Option<Input>>>);

fn error_text(code: i32) -> String {
    // libmpv owns this static, nul-terminated error description.
    unsafe { CStr::from_ptr(mpv_error_string(code)) }
        .to_string_lossy()
        .into_owned()
}

fn check(code: i32) -> Result<(), String> {
    if code < 0 {
        Err(error_text(code))
    } else {
        Ok(())
    }
}

impl Mpv {
    pub fn new(input: Input, options: &[(&str, &str)]) -> Result<Self, String> {
        let handle = unsafe { mpv_create() };
        if handle.is_null() {
            return Err("Could not create libmpv".into());
        }
        let mpv = Self(handle, Box::new(Mutex::new(Some(input))));
        for &(key, value) in options {
            let name = CString::new(key).unwrap();
            let value = CString::new(value).unwrap();
            check(unsafe { mpv_set_option_string(handle, name.as_ptr(), value.as_ptr()) })
                .map_err(|e| format!("{key}: {e}"))?;
        }
        check(unsafe { mpv_initialize(handle) })?;
        check(unsafe { crate::stream::register(handle, &mpv.1) })?;
        Ok(mpv)
    }

    /// The input the next `torflix://source` load opens.
    pub fn set_input(&self, input: Input) {
        *self.1.lock().unwrap_or_else(|e| e.into_inner()) = Some(input);
    }

    pub fn command(&self, args: &[&str]) -> Result<(), String> {
        // mpv_command consumes this null-terminated array before returning.
        let strings: Vec<_> = args.iter().map(|s| CString::new(*s).unwrap()).collect();
        let mut pointers: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        pointers.push(ptr::null());
        check(unsafe { mpv_command(self.0, pointers.as_ptr()) })
            .map_err(|e| format!("{}: {e}", args[0]))
    }

    pub fn get(&self, name: &str) -> String {
        let key = CString::new(name).unwrap();
        let data = unsafe { mpv_get_property_string(self.0, key.as_ptr()) };
        if data.is_null() {
            return "—".into();
        }
        let value = unsafe { CStr::from_ptr(data) }
            .to_string_lossy()
            .into_owned();
        unsafe { mpv_free(data.cast()) };
        value
    }

    pub fn poll(&self) -> Update {
        // libmpv owns the event and its typed payload until the next wait.
        let event = unsafe { &*mpv_wait_event(self.0, 0.02) };
        match event.id {
            0 => Update::Idle,
            1 => Update::Close,
            6 => {
                let start = unsafe { &*event.data.cast::<StartFile>() };
                Update::Start(start.playlist_entry_id)
            }
            7 => {
                let end = unsafe { &*event.data.cast::<EndFile>() };
                Update::End {
                    entry: end.playlist_entry_id,
                    reason: end.reason,
                    error: (end.error < 0).then(|| error_text(end.error)),
                }
            }
            8 => Update::Loaded,
            21 => Update::Restart,
            _ => Update::Other,
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        unsafe { mpv_terminate_destroy(self.0) };
    }
}
