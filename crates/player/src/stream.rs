//! Seekable input via libmpv's stream_cb.h. Each load opens the input that
//! is pending at the time; a quality switch places the next one first.
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

pub const URI: &str = "torflix://source";

/// The URI of the `n`th load. Each load opens the input pending at the time.
pub fn uri(n: u64) -> String {
    if n == 0 {
        URI.to_owned()
    } else {
        format!("{URI}/{n}")
    }
}

fn ours(uri: &[u8]) -> bool {
    let Some(rest) = uri.strip_prefix(URI.as_bytes()) else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix(b"/")
            .is_some_and(|n| !n.is_empty() && n.iter().all(u8::is_ascii_digit))
}

pub trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// One seekable media file. Reads may block until their bytes are verified.
pub struct Source {
    /// File name, which selects the demuxer.
    pub name: String,
    pub size: u64,
    pub reader: Box<dyn ReadSeek>,
    /// Wakes a blocked read. It must not block, may run on any thread and must
    /// stay in effect, so a read that starts afterwards fails too.
    pub interrupt: Box<dyn Fn() + Send + Sync>,
    /// The transfer, sampled with each snapshot. The argument says whether
    /// the player is short of data: it has not started, or it paused to
    /// buffer.
    pub status: Box<dyn Fn(bool) -> Progress + Send>,
}

/// A video on the web, which libmpv reads by itself: the addresses of two
/// HLS playlists, one of the picture and one of the sound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Web {
    pub video: String,
    pub audio: String,
    /// The browser it is asked for as.
    pub agent: String,
    /// It is given up on once nothing has come for this long.
    pub patience: Duration,
}

/// What a session plays first.
pub enum Media {
    Source(Source),
    Web(Web),
}

impl From<Source> for Media {
    fn from(source: Source) -> Self {
        Self::Source(source)
    }
}

impl From<Web> for Media {
    fn from(web: Web) -> Self {
        Self::Web(web)
    }
}

/// How a stream's transfer goes, sampled with each snapshot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    /// Every figure, for the Details panel.
    pub detail: String,
    /// A few plain words for the viewer while it waits, such as
    /// "12 peers · 4.2 Mbit/s". Empty when there is nothing to wait for.
    pub summary: String,
}

impl From<&str> for Progress {
    fn from(detail: &str) -> Self {
        Self {
            detail: detail.into(),
            summary: String::new(),
        }
    }
}

impl Source {
    pub fn file(path: &Path) -> std::io::Result<Self> {
        let file = File::open(path)?;
        Ok(Self {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into(),
            size: file.metadata()?.len(),
            reader: Box::new(file),
            // Local reads finish without waiting on peers.
            interrupt: Box::new(|| {}),
            status: Box::new(|_| "Local file".into()),
        })
    }
}

/// Why the last read or seek of an input failed, until it reads again.
/// libmpv ends a file whose read fails as if it played to the end.
pub type ReadFailure = Arc<Mutex<Option<String>>>;

/// What libmpv opens: everything except the status sampler.
pub struct Input {
    pub size: u64,
    pub reader: Box<dyn ReadSeek>,
    pub interrupt: Box<dyn Fn() + Send + Sync>,
    pub failed: ReadFailure,
}

// mpv serializes read, seek, size and close for one stream. Cancel arrives
// from another thread, so it touches only the flag and the interrupt and
// never the reader lock that a blocked read holds.
struct Cookie {
    size: u64,
    reader: Mutex<Box<dyn ReadSeek>>,
    cancelled: AtomicBool,
    interrupt: Box<dyn Fn() + Send + Sync>,
    failed: ReadFailure,
}

impl Cookie {
    /// Note a failed read or seek. libmpv's own cancel is a stop, not a
    /// failure.
    fn fail(&self, error: &std::io::Error) {
        if !self.cancelled.load(Ordering::Acquire) {
            *self.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(error.to_string());
        }
    }
}

// The player holds this allocation through mpv_terminate_destroy. Each open
// transfers ownership of the pending input to its cookie until libmpv
// closes it.
pub unsafe fn register(ctx: *mut c_void, input: &Mutex<Option<Input>>) -> i32 {
    unsafe {
        mpv_stream_cb_add_ro(
            ctx,
            c"torflix".as_ptr(),
            std::ptr::from_ref(input).cast_mut().cast(),
            open,
        )
    }
}

unsafe extern "C" fn open(data: *mut c_void, uri: *const c_char, out: *mut Stream) -> c_int {
    if !ours(unsafe { CStr::from_ptr(uri) }.to_bytes()) {
        return -13;
    }
    let input = unsafe { &*data.cast::<Mutex<Option<Input>>>() };
    let Some(input) = input.lock().ok().and_then(|mut i| i.take()) else {
        return -13;
    };
    let cookie = Cookie {
        size: input.size,
        reader: Mutex::new(input.reader),
        cancelled: AtomicBool::new(false),
        interrupt: input.interrupt,
        failed: input.failed,
    };
    unsafe {
        out.write(Stream {
            cookie: Box::into_raw(Box::new(cookie)).cast(),
            read,
            seek,
            size,
            close,
            cancel: Some(cancel),
        });
    }
    0
}

unsafe fn cookie<'a>(cookie: *mut c_void) -> &'a Cookie {
    unsafe { &*cookie.cast::<Cookie>() }
}

// No callback calls back into the player.
unsafe extern "C" fn read(cookie: *mut c_void, buffer: *mut u8, len: u64) -> i64 {
    let cookie = unsafe { self::cookie(cookie) };
    if cookie.cancelled.load(Ordering::Acquire) {
        return -1;
    }
    if len == 0 {
        return 0;
    }
    let count = len.min(1024 * 1024) as usize;
    // Read::read requires initialized storage, unlike the C destination.
    let bytes = unsafe {
        buffer.write_bytes(0, count);
        std::slice::from_raw_parts_mut(buffer, count)
    };
    let Ok(mut reader) = cookie.reader.lock() else {
        return -1;
    };
    match reader.read(bytes) {
        Ok(n) => {
            if n > 0 {
                *cookie.failed.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            n as i64
        }
        Err(e) => {
            cookie.fail(&e);
            -1
        }
    }
}

unsafe extern "C" fn seek(cookie: *mut c_void, offset: i64) -> i64 {
    let cookie = unsafe { self::cookie(cookie) };
    if offset < 0 || cookie.cancelled.load(Ordering::Acquire) {
        return -1;
    }
    let Ok(mut reader) = cookie.reader.lock() else {
        return -1;
    };
    match reader.seek(SeekFrom::Start(offset as u64)) {
        Ok(n) => n as i64,
        Err(e) => {
            cookie.fail(&e);
            -1
        }
    }
}

unsafe extern "C" fn size(cookie: *mut c_void) -> i64 {
    unsafe { self::cookie(cookie) }.size as i64
}

unsafe extern "C" fn cancel(cookie: *mut c_void) {
    let cookie = unsafe { self::cookie(cookie) };
    cookie.cancelled.store(true, Ordering::Release);
    (cookie.interrupt)();
}

unsafe extern "C" fn close(cookie: *mut c_void) {
    unsafe { drop(Box::from_raw(cookie.cast::<Cookie>())) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;
    use std::sync::{Arc, Condvar};
    use std::time::{Duration, Instant};

    fn input(source: Source) -> Mutex<Option<Input>> {
        input_failing(source, ReadFailure::default())
    }

    fn input_failing(source: Source, failed: ReadFailure) -> Mutex<Option<Input>> {
        Mutex::new(Some(Input {
            size: source.size,
            reader: source.reader,
            interrupt: source.interrupt,
            failed,
        }))
    }

    #[test]
    fn one_open_can_read_the_tail_then_seek_back_to_the_header() {
        let bytes = include_bytes!("../Cargo.toml");
        let source = input(Source::file(Path::new("Cargo.toml")).unwrap());
        let data = std::ptr::from_ref(&source).cast_mut().cast();
        let mut out = MaybeUninit::uninit();
        // Mirror mpv's callback lifetime with one stream and initialized output
        // only after a successful open. Other URIs must not consume the input.
        unsafe {
            assert_eq!(
                open(data, c"torflix://other".as_ptr(), out.as_mut_ptr()),
                -13
            );
            assert_eq!(
                open(data, c"torflix://source".as_ptr(), out.as_mut_ptr()),
                0
            );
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
                open(data, c"torflix://source".as_ptr(), out.as_mut_ptr()),
                -13
            );
        }
        // A switch places the next input, which the next load opens.
        let next = Source::file(Path::new("Cargo.toml")).unwrap();
        *source.lock().unwrap() = Some(Input {
            size: next.size,
            reader: next.reader,
            interrupt: next.interrupt,
            failed: ReadFailure::default(),
        });
        unsafe {
            assert_eq!(
                open(data, c"torflix://source/x".as_ptr(), out.as_mut_ptr()),
                -13
            );
            assert_eq!(
                open(data, c"torflix://source/2".as_ptr(), out.as_mut_ptr()),
                0
            );
            let s = out.assume_init_ref();
            let mut buf = [0; 8];
            assert_eq!((s.read)(s.cookie, buf.as_mut_ptr(), 8), 8);
            assert_eq!(buf, bytes[..8]);
            (s.close)(s.cookie);
        }
        assert_eq!(uri(0), URI);
        assert_eq!(uri(3), "torflix://source/3");
    }

    /// Blocks every read until interrupted, like a torrent with no peers.
    struct Stalled(Arc<(Mutex<bool>, Condvar)>);

    impl Read for Stalled {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            let (lock, wake) = &*self.0;
            let wait = Duration::from_secs(10);
            let (_guard, timeout) = wake
                .wait_timeout_while(lock.lock().unwrap(), wait, |stop| !*stop)
                .unwrap();
            // A timeout looks like EOF, which the test rejects.
            if timeout.timed_out() {
                Ok(0)
            } else {
                Err(std::io::ErrorKind::Interrupted.into())
            }
        }
    }

    impl Seek for Stalled {
        fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
            Ok(0)
        }
    }

    #[test]
    fn cancel_releases_a_blocked_read_and_fails_later_calls() {
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let wake = state.clone();
        let failed = ReadFailure::default();
        let source = input_failing(
            Source {
                name: "stalled.mkv".into(),
                size: 100,
                reader: Box::new(Stalled(state)),
                interrupt: Box::new(move || {
                    *wake.0.lock().unwrap() = true;
                    wake.1.notify_all();
                }),
                status: Box::new(|_| Progress::default()),
            },
            failed.clone(),
        );
        let data = std::ptr::from_ref(&source).cast_mut().cast();
        let mut out = MaybeUninit::uninit();
        unsafe {
            assert_eq!(
                open(data, c"torflix://source".as_ptr(), out.as_mut_ptr()),
                0
            );
        }
        let s = unsafe { out.assume_init() };
        let cookie = s.cookie as usize;
        let started = Instant::now();
        let blocked = std::thread::spawn(move || {
            let mut buf = [0; 8];
            unsafe { (s.read)(cookie as *mut c_void, buf.as_mut_ptr(), 8) }
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(!blocked.is_finished());
        unsafe { (s.cancel.unwrap())(cookie as *mut c_void) };
        assert_eq!(blocked.join().unwrap(), -1);
        assert!(started.elapsed() < Duration::from_secs(5));
        let mut buf = [0; 8];
        unsafe {
            let cookie = cookie as *mut c_void;
            assert_eq!((s.read)(cookie, buf.as_mut_ptr(), 8), -1);
            assert_eq!((s.seek)(cookie, 0), -1);
            (s.close)(cookie);
        }
        // Stopped by libmpv itself: nothing failed.
        assert_eq!(*failed.lock().unwrap(), None);
    }

    /// Fails its reads while `failing` is set, like a torrent whose read the
    /// app interrupted.
    struct Flaky(Arc<AtomicBool>);

    impl Read for Flaky {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.load(Ordering::Acquire) {
                Err(std::io::Error::other("torrent read cancelled"))
            } else {
                buf.fill(1);
                Ok(buf.len())
            }
        }
    }

    impl Seek for Flaky {
        fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
            match position {
                SeekFrom::Start(n) => Ok(n),
                _ => Ok(0),
            }
        }
    }

    #[test]
    fn a_failed_read_is_kept_until_the_next_read_succeeds() {
        let failing = Arc::new(AtomicBool::new(false));
        let failed = ReadFailure::default();
        let source = input_failing(
            Source {
                name: "flaky.mkv".into(),
                size: 100,
                reader: Box::new(Flaky(failing.clone())),
                interrupt: Box::new(|| {}),
                status: Box::new(|_| Progress::default()),
            },
            failed.clone(),
        );
        let data = std::ptr::from_ref(&source).cast_mut().cast();
        let mut out = MaybeUninit::uninit();
        unsafe {
            assert_eq!(
                open(data, c"torflix://source".as_ptr(), out.as_mut_ptr()),
                0
            );
            let s = out.assume_init_ref();
            let mut buf = [0; 8];
            assert_eq!((s.read)(s.cookie, buf.as_mut_ptr(), 8), 8);
            assert_eq!(*failed.lock().unwrap(), None);
            // libmpv reads this as the end of the file; the player must not.
            failing.store(true, Ordering::Release);
            assert_eq!((s.read)(s.cookie, buf.as_mut_ptr(), 8), -1);
            assert_eq!(
                failed.lock().unwrap().as_deref(),
                Some("torrent read cancelled")
            );
            failing.store(false, Ordering::Release);
            assert_eq!((s.read)(s.cookie, buf.as_mut_ptr(), 8), 8);
            assert_eq!(*failed.lock().unwrap(), None);
            (s.close)(s.cookie);
        }
    }
}
