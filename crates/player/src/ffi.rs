//! The subset of libmpv client.h used by the playback worker.
//! All handle calls, including teardown, stay on that worker.
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::{ptr, sync::Mutex};

use crate::pictures::Picture;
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

#[repr(C)]
struct Hook {
    name: *const c_char,
    id: u64,
}

/// `mpv_node`, for the reply of a command that has one.
#[repr(C)]
struct Node {
    value: Value,
    format: c_int,
}

#[repr(C)]
union Value {
    int64: i64,
    list: *const NodeList,
    bytes: *const ByteArray,
}

#[repr(C)]
struct NodeList {
    num: c_int,
    values: *const Node,
    keys: *const *const c_char,
}

#[repr(C)]
struct ByteArray {
    data: *const u8,
    size: usize,
}

/// `mpv_format`s of a [`Node`].
const FORMAT_INT64: c_int = 4;
const FORMAT_NODE_MAP: c_int = 8;
const FORMAT_BYTE_ARRAY: c_int = 9;

#[cfg_attr(windows, link(name = "libmpv-2", kind = "raw-dylib"))]
#[cfg_attr(not(windows), link(name = "mpv"))]
unsafe extern "C" {
    fn mpv_create() -> *mut c_void;
    fn mpv_initialize(ctx: *mut c_void) -> c_int;
    fn mpv_terminate_destroy(ctx: *mut c_void);
    fn mpv_error_string(code: c_int) -> *const c_char;
    fn mpv_set_option_string(ctx: *mut c_void, key: *const c_char, value: *const c_char) -> c_int;
    fn mpv_command(ctx: *mut c_void, args: *const *const c_char) -> c_int;
    fn mpv_command_async(ctx: *mut c_void, userdata: u64, args: *const *const c_char) -> c_int;
    fn mpv_command_ret(ctx: *mut c_void, args: *const *const c_char, result: *mut Node) -> c_int;
    fn mpv_free_node_contents(node: *mut Node);
    fn mpv_get_property_string(ctx: *mut c_void, name: *const c_char) -> *mut c_char;
    fn mpv_free(data: *mut c_void);
    fn mpv_hook_add(ctx: *mut c_void, userdata: u64, name: *const c_char, priority: c_int)
    -> c_int;
    fn mpv_hook_continue(ctx: *mut c_void, id: u64) -> c_int;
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
    /// The current file's tracks are known and none is decoded yet. It waits
    /// for [`Mpv::go_on`] with this, after [`Mpv::hold_files`].
    Held(u64),
    /// What came of [`Mpv::command_later`].
    Reply(Result<(), String>),
    /// The current file was opened and its tracks are known.
    Loaded,
    /// A seek began.
    Seek,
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
    pub fn new(input: Option<Input>, options: &[(&str, &str)]) -> Result<Self, String> {
        let handle = unsafe { mpv_create() };
        if handle.is_null() {
            return Err("Could not create libmpv".into());
        }
        let mpv = Self(handle, Box::new(Mutex::new(input)));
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

    /// Hold each file from now on before anything of it is decoded.
    pub fn hold_files(&self) -> Result<(), String> {
        check(unsafe { mpv_hook_add(self.0, 0, c"on_preloaded".as_ptr(), 0) })
    }

    /// Let a held file go on.
    pub fn go_on(&self, held: u64) -> Result<(), String> {
        check(unsafe { mpv_hook_continue(self.0, held) })
    }

    pub fn command(&self, args: &[&str]) -> Result<(), String> {
        // mpv_command consumes this null-terminated array before returning.
        let strings: Vec<_> = args.iter().map(|s| CString::new(*s).unwrap()).collect();
        let mut pointers: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        pointers.push(ptr::null());
        check(unsafe { mpv_command(self.0, pointers.as_ptr()) })
            .map_err(|e| format!("{}: {e}", args[0]))
    }

    /// A command that may wait on the network. [`Update::Reply`] says when it
    /// is done, and destroying the player ends it before that.
    pub fn command_later(&self, args: &[&str]) -> Result<(), String> {
        // mpv_command_async copies the array before returning.
        let strings: Vec<_> = args.iter().map(|s| CString::new(*s).unwrap()).collect();
        let mut pointers: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        pointers.push(ptr::null());
        check(unsafe { mpv_command_async(self.0, 0, pointers.as_ptr()) })
            .map_err(|e| format!("{}: {e}", args[0]))
    }

    /// The frame being shown, as the filters left it.
    pub fn frame(&self) -> Result<Picture, String> {
        self.screenshot(c"video")
    }

    /// `of` the video, or of the window with all that is done to it there.
    pub fn screenshot(&self, of: &CStr) -> Result<Picture, String> {
        let args = [c"screenshot-raw".as_ptr(), of.as_ptr(), ptr::null()];
        let mut reply = Node {
            value: Value { int64: 0 },
            format: 0,
        };
        check(unsafe { mpv_command_ret(self.0, args.as_ptr(), &mut reply) })
            .map_err(|e| format!("screenshot-raw: {e}"))?;
        // libmpv filled the reply in, and it stays until it is freed below.
        let picture = unsafe { picture(&reply) };
        unsafe { mpv_free_node_contents(&mut reply) };
        picture.ok_or_else(|| "screenshot-raw: not a picture".into())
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
            5 => Update::Reply(check(event.error)),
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
            20 => Update::Seek,
            21 => Update::Restart,
            25 => Update::Held(unsafe { &*event.data.cast::<Hook>() }.id),
            _ => Update::Other,
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        unsafe { mpv_terminate_destroy(self.0) };
    }
}

/// The picture in a reply of `screenshot-raw`: a map with its size, `bgr0`
/// rows and how many bytes apart they start.
///
/// # Safety
///
/// `reply` must be as libmpv filled it in, and not freed yet.
unsafe fn picture(reply: &Node) -> Option<Picture> {
    if reply.format != FORMAT_NODE_MAP {
        return None;
    }
    let list = unsafe { &*reply.value.list };
    let find = |name: &CStr, format: c_int| {
        (0..usize::try_from(list.num).ok()?)
            .find(|i| unsafe { CStr::from_ptr(*list.keys.add(*i)) } == name)
            .map(|i| unsafe { &*list.values.add(i) })
            .filter(|node| node.format == format)
    };
    let number = |name| {
        let node = find(name, FORMAT_INT64)?;
        usize::try_from(unsafe { node.value.int64 }).ok()
    };
    let (width, height, stride) = (number(c"w")?, number(c"h")?, number(c"stride")?);
    let bytes = unsafe { &*find(c"data", FORMAT_BYTE_ARRAY)?.value.bytes };
    let row = width.checked_mul(4)?;
    // The last row may end with its last pixel.
    let needed = stride
        .checked_mul(height.checked_sub(1)?)?
        .checked_add(row)?;
    if width == 0 || stride < row || bytes.size < needed {
        return None;
    }
    let data = unsafe { std::slice::from_raw_parts(bytes.data, bytes.size) };
    let mut bgra = Vec::with_capacity(row * height);
    for line in data.chunks(stride).take(height) {
        bgra.extend_from_slice(&line[..row]);
    }
    // The fourth byte of `bgr0` means nothing.
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    Some(Picture {
        width: width as u32,
        height: height as u32,
        bgra,
    })
}
