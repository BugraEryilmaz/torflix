//! Local, seekable input via libmpv's stream_cb.h. One regular file per player.
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

#[repr(C)]
struct Stream {
    cookie: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, *mut u8, u64) -> i64,
    seek: unsafe extern "C" fn(*mut c_void, i64) -> i64,
    size: unsafe extern "C" fn(*mut c_void) -> i64,
    close: unsafe extern "C" fn(*mut c_void),
    cancel: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[cfg_attr(windows, link(name = "libmpv-2", kind = "raw-dylib"))]
unsafe extern "C" {
    fn mpv_stream_cb_add_ro(
        ctx: *mut c_void,
        protocol: *const c_char,
        data: *mut c_void,
        open: unsafe extern "C" fn(*mut c_void, *const c_char, *mut Stream) -> c_int,
    ) -> c_int;
}

pub const URI: &str = "torflix://local";

// The player holds this allocation through mpv_terminate_destroy. The single
// open transfers ownership of the file to the cookie until libmpv closes it.
pub unsafe fn register(ctx: *mut c_void, source: &Mutex<Option<File>>) -> i32 {
    unsafe {
        mpv_stream_cb_add_ro(
            ctx,
            c"torflix".as_ptr(),
            std::ptr::from_ref(source).cast_mut().cast(),
            open,
        )
    }
}

unsafe extern "C" fn open(data: *mut c_void, uri: *const c_char, out: *mut Stream) -> c_int {
    if unsafe { CStr::from_ptr(uri) }.to_bytes() != URI.as_bytes() {
        return -13;
    }
    let source = unsafe { &*data.cast::<Mutex<Option<File>>>() };
    let Some(file) = source.lock().ok().and_then(|mut f| f.take()) else {
        return -13;
    };
    unsafe {
        out.write(Stream {
            cookie: Box::into_raw(Box::new(file)).cast(),
            read,
            seek,
            size,
            close,
            cancel: None,
        });
    }
    0
}

// mpv serializes these callbacks for each stream. Local reads have no
// peer wait to interrupt. No callback calls back into the player.
unsafe extern "C" fn read(cookie: *mut c_void, buffer: *mut u8, len: u64) -> i64 {
    if len == 0 {
        return 0;
    }
    let file = unsafe { &*cookie.cast::<File>() };
    let count = len.min(1024 * 1024) as usize;
    // Read::read requires initialized storage, unlike the C destination.
    let bytes = unsafe {
        buffer.write_bytes(0, count);
        std::slice::from_raw_parts_mut(buffer, count)
    };
    (&*file).read(bytes).map_or(-1, |n| n as i64)
}

unsafe extern "C" fn seek(cookie: *mut c_void, offset: i64) -> i64 {
    if offset < 0 {
        return -1;
    }
    let mut file = unsafe { &*cookie.cast::<File>() };
    file.seek(SeekFrom::Start(offset as u64))
        .map_or(-1, |n| n as i64)
}

unsafe extern "C" fn size(cookie: *mut c_void) -> i64 {
    unsafe { &*cookie.cast::<File>() }
        .metadata()
        .map_or(-1, |m| m.len() as i64)
}

unsafe extern "C" fn close(cookie: *mut c_void) {
    unsafe { drop(Box::from_raw(cookie.cast::<File>())) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn one_open_can_read_the_tail_then_seek_back_to_the_header() {
        let bytes = include_bytes!("../Cargo.toml");
        let source = Mutex::new(Some(File::open("Cargo.toml").unwrap()));
        let data = std::ptr::from_ref(&source).cast_mut().cast();
        let mut out = MaybeUninit::uninit();
        // Mirror mpv's callback lifetime with one stream and initialized output
        // only after a successful open. Other URIs must not consume the file.
        unsafe {
            assert_eq!(
                open(data, c"torflix://other".as_ptr(), out.as_mut_ptr()),
                -13
            );
            assert_eq!(open(data, c"torflix://local".as_ptr(), out.as_mut_ptr()), 0);
            let s = out.assume_init_ref();
            let len = bytes.len() as i64;
            let mut buf = [0; 8];
            assert_eq!((s.size)(s.cookie), len);
            assert_eq!((s.seek)(s.cookie, len - 3), len - 3);
            assert_eq!((s.read)(s.cookie, buf.as_mut_ptr(), 8), 3);
            assert_eq!(&buf[..3], &bytes[bytes.len() - 3..]);
            assert_eq!((s.read)(s.cookie, buf.as_mut_ptr(), 8), 0);
            assert_eq!((s.seek)(s.cookie, -1), -1);
            assert_eq!((s.seek)(s.cookie, 0), 0);
            assert_eq!((s.read)(s.cookie, buf.as_mut_ptr(), 8), 8);
            assert_eq!(buf, bytes[..8]);
            (s.close)(s.cookie);
            assert_eq!(
                open(data, c"torflix://local".as_ptr(), out.as_mut_ptr()),
                -13
            );
        }
    }
}
