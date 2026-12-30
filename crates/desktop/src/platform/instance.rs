//! One Torflix process per data folder. A second launch finds the lock held,
//! asks the first to show its window and exits, so two schedulers never write
//! the same database or cache. The operating system releases the lock when
//! the process ends, including after a crash.
//!
//! One that is quitting has no window any more, and may still wait for a
//! transfer to stop. It says so beside the lock, and a launch then waits for
//! it instead of asking for a window that is on its way out.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a launch waits for one that is quitting. That one has ended by
/// itself long before: see [`end_within`].
const PATIENCE: Duration = Duration::from_secs(60);
/// The longest a quit takes, whatever holds it.
pub const LONGEST_QUIT: Duration = Duration::from_secs(30);
const QUITTING: &str = "torflix.quitting";

pub struct Instance {
    _lock: File,
    shows: Option<shows::Listener>,
}

#[derive(Debug)]
pub enum Error {
    AlreadyRunning,
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning => f.write_str("Torflix is already running"),
            Self::Io(e) => write!(f, "Cannot lock the data folder: {e}"),
        }
    }
}

/// This process is on its way out: whoever starts Torflix next waits.
pub fn quitting(data: &Path) {
    let _ = File::create(data.join(QUITTING));
}

/// End the program by then if it has not ended itself. A quit waits for no
/// part of Torflix longer than that part is given, but a graphics driver or a
/// drive that stops answering can hold the window's own thread, and a Torflix
/// without a window could not be closed. The database takes no harm from it,
/// as from a crash.
pub fn end_within(limit: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        log::error!("Quitting took more than {} s: ended", limit.as_secs());
        log::logger().flush();
        // Not `exit`, which first has every library clean up, and waits for
        // the one that hangs.
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
            let _ = TerminateProcess(GetCurrentProcess(), 1);
        }
        #[cfg(target_os = "macos")]
        unsafe {
            unsafe extern "C" {
                fn _exit(status: i32) -> !;
            }
            _exit(1)
        }
    });
}

pub fn acquire(data: &Path) -> Result<Instance, Error> {
    let until = Instant::now() + PATIENCE;
    loop {
        match lock(data) {
            Err(Error::AlreadyRunning)
                if data.join(QUITTING).exists() && Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(instance) => {
                let _ = std::fs::remove_file(data.join(QUITTING));
                return Ok(instance);
            }
            Err(e) => return Err(e),
        }
    }
}

fn open_lock(data: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.join("torflix.lock"))
}

fn lock(data: &Path) -> Result<Instance, Error> {
    let file = open_lock(data).map_err(Error::Io)?;
    match file.try_lock() {
        Ok(()) => {
            // From here on a second launch is heard, even before `on_show`.
            let shows = shows::Listener::new(data, &file)
                .inspect_err(|e| log::warn!("A second launch cannot show this window: {e}"))
                .ok();
            Ok(Instance { _lock: file, shows })
        }
        Err(TryLockError::WouldBlock) => Err(Error::AlreadyRunning),
        Err(TryLockError::Error(e)) => Err(Error::Io(e)),
    }
}

impl Instance {
    /// Call `show` on a thread of its own whenever a second launch asks for
    /// the window, until it returns false.
    pub fn on_show(&mut self, show: impl Fn() -> bool + Send + 'static) {
        let Some(shows) = self.shows.take() else {
            return;
        };
        std::thread::spawn(move || while shows.wait() && show() {});
    }
}

/// Ask the process that holds this data folder's lock to show its window.
pub fn show_running(data: &Path) -> std::io::Result<()> {
    shows::request(data)
}

/// A named event, called after the lock file's identity on its volume, so it
/// is the same however the data folder's path is written and never that of
/// another data folder.
#[cfg(windows)]
mod shows {
    use std::fs::File;
    use std::io::{Error, Result};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;

    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::HSTRING;

    pub struct Listener(OwnedHandle);

    fn name(lock: &File) -> Result<HSTRING> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The handle is open, and the call fills the struct it is given.
        unsafe { GetFileInformationByHandle(HANDLE(lock.as_raw_handle()), &mut info) }?;
        Ok(HSTRING::from(format!(
            "Local\\Torflix-show-{:08x}-{:08x}{:08x}",
            info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        )))
    }

    impl Listener {
        pub fn new(_data: &Path, lock: &File) -> Result<Self> {
            // Resets itself when a wait ends. The new handle is ours to close.
            unsafe {
                let event = CreateEventW(None, false, false, &name(lock)?)?;
                Ok(Self(OwnedHandle::from_raw_handle(event.0)))
            }
        }

        /// Wait for a request. False if none can come any more.
        pub fn wait(&self) -> bool {
            // The event stays open as long as this listener.
            let waited = unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), INFINITE) };
            waited == WAIT_OBJECT_0
        }
    }

    pub fn request(data: &Path) -> Result<()> {
        let name = name(&super::open_lock(data)?)?;
        // The new handle is ours to close.
        let event = unsafe {
            let event = OpenEventW(EVENT_MODIFY_STATE, false, &name)?;
            OwnedHandle::from_raw_handle(event.0)
        };
        unsafe {
            // Only the process the viewer just started may take the
            // foreground. Pass that on before the first one tries.
            if let Err(e) = AllowSetForegroundWindow(ASFW_ANY) {
                log::warn!("The running Torflix may stay behind other windows: {e}");
            }
            SetEvent(HANDLE(event.as_raw_handle())).map_err(Error::from)
        }
    }
}

/// A socket in the data folder. Connecting is the whole request.
#[cfg(target_os = "macos")]
mod shows {
    use std::fs::File;
    use std::io::Result;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;

    pub struct Listener(UnixListener);

    impl Listener {
        pub fn new(data: &Path, _lock: &File) -> Result<Self> {
            let path = data.join("torflix.sock");
            // Left by the last process. This one holds the lock.
            let _ = std::fs::remove_file(&path);
            Ok(Self(UnixListener::bind(path)?))
        }

        /// Wait for a request. False if none can come any more.
        pub fn wait(&self) -> bool {
            self.0.accept().is_ok()
        }
    }

    pub fn request(data: &Path) -> Result<()> {
        UnixStream::connect(data.join("torflix.sock")).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_second_instance_is_refused_until_the_first_ends() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path()).unwrap();
        assert!(matches!(acquire(dir.path()), Err(Error::AlreadyRunning)));
        drop(first);
        // The program another test starts just then holds a copy of the lock
        // until it runs.
        let until = Instant::now() + Duration::from_secs(5);
        while acquire(dir.path()).is_err() {
            assert!(Instant::now() < until, "the lock is still held");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_second_launch_reaches_only_the_instance_of_its_data_folder() {
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert!(show_running(dir.path()).is_err());
        let mut first = acquire(dir.path()).unwrap();
        let mut stranger = acquire(other.path()).unwrap();
        // Asked while the first is still starting, and by another spelling.
        show_running(&dir.path().join(".")).unwrap();
        let (send, shown) = mpsc::channel();
        let to = send.clone();
        first.on_show(move || to.send("first").is_ok());
        stranger.on_show(move || send.send("stranger").is_ok());
        let wait = Duration::from_secs(10);
        assert_eq!(shown.recv_timeout(wait), Ok("first"));
        show_running(dir.path()).unwrap();
        assert_eq!(shown.recv_timeout(wait), Ok("first"));
        assert!(shown.recv_timeout(Duration::from_millis(200)).is_err());
    }

    /// This test starts itself again, as a program that never ends its quit.
    #[test]
    fn a_quit_that_hangs_ends_by_itself() {
        const HANGS: &str = "TORFLIX_TEST_HANGS";
        if std::env::var_os(HANGS).is_some() {
            end_within(Duration::from_millis(300));
            std::thread::sleep(Duration::from_secs(120));
        }
        let mut hung = std::process::Command::new(std::env::current_exe().unwrap());
        hung.args([
            "--exact",
            "platform::instance::tests::a_quit_that_hangs_ends_by_itself",
        ])
        .env(HANGS, "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows::Win32::System::Threading::CREATE_NO_WINDOW;
            hung.creation_flags(CREATE_NO_WINDOW.0);
        }
        let from = Instant::now();
        let ended = hung.status().unwrap();
        assert_eq!(ended.code(), Some(1));
        assert!(from.elapsed() < Duration::from_secs(60));
    }

    /// Started again while the last one quits, Torflix opens once it has.
    #[test]
    fn a_launch_waits_for_one_that_is_quitting() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path()).unwrap();
        quitting(dir.path());
        let ending = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(first);
        });
        let from = Instant::now();
        let second = acquire(dir.path()).unwrap();
        assert!(from.elapsed() >= Duration::from_millis(250));
        ending.join().unwrap();
        // The new one is not quitting: another is refused at once.
        let from = Instant::now();
        assert!(matches!(acquire(dir.path()), Err(Error::AlreadyRunning)));
        assert!(from.elapsed() < Duration::from_secs(5));
        // Nothing is left to wait for after a crash in the middle of it.
        quitting(dir.path());
        drop(second);
        assert!(acquire(dir.path()).is_ok());
    }
}
