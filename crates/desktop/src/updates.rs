//! New versions of Torflix from GitHub Releases. See docs/updates.md.
//!
//! A worker thread checks once a day (or when asked), downloads the
//! package for this computer into a private folder, yielding to playback,
//! and reports to Settings. Nothing is installed while Torflix runs: when
//! the viewer chooses to install (Restart to update, or the offer Home shows
//! at the next start), the quit hands the staged package to the helper, which
//! replaces the application after Torflix exits. A plain quit, a crash or
//! hiding to the tray never installs anything.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use semver::Version;
use torflix_core::UpdateMode;
use torflix_update::install::{self, Action, Installation, Plan};
use torflix_update::manifest::{TrustedKey, parse_keys};
use torflix_update::state::{self, Startup, State};
use torflix_update::{Available, Checked, Error, Source, Staged, TARGET, check, now_ms, stage};

use crate::platform::paths::Paths;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: Duration = Duration::from_secs(24 * 3600);
/// The first wait after a failed check; it doubles up to [`DAY`].
const RETRY: Duration = Duration::from_secs(15 * 60);
/// While a video plays, the download waits this long after each 64 KiB.
const PLAYING_PAUSE: Duration = Duration::from_millis(100);

/// The keys this build trusts, set when it is built.
fn trusted_keys() -> Result<Vec<TrustedKey>, String> {
    parse_keys(option_env!("TORFLIX_UPDATE_KEYS").unwrap_or(""))
}

fn source() -> Source {
    Source {
        api: std::env::var("TORFLIX_UPDATE_API")
            .ok()
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| "https://api.github.com".into()),
        repo: option_env!("TORFLIX_RELEASE_REPO")
            .unwrap_or("BugraEryilmaz/torflix")
            .into(),
    }
}

/// A failed check or download, in the viewer's words: what it means and
/// what happens next.
pub(crate) fn failed_status(error: &Error) -> Status {
    let why = match error {
        Error::Offline(_) => {
            "Torflix could not reach GitHub. Check the connection; it tries again by itself."
        }
        Error::RateLimited(_) => {
            "GitHub asked Torflix to wait before it checks again. It goes on by itself."
        }
        Error::Rejected(_) => {
            "The new version is not one Torflix can install, so this one stays. It checks again \
             tomorrow."
        }
        Error::Damaged(_) => {
            "The download arrived damaged and was thrown away. Check now to download it again."
        }
        Error::NoSpace { .. } => {
            "There is not enough free space for the new version. Free some, then check now."
        }
        Error::Io(_) => {
            "Torflix could not save the new version on this computer. Check now to try again."
        }
    };
    Status::Failed {
        why,
        detail: error.to_string(),
    }
}

fn updates_dir(data: &Path) -> PathBuf {
    data.join("updates")
}

/// What Settings shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// This copy cannot update itself; why.
    Unavailable(String),
    /// Nothing to do. `checked_ms` is the last successful check.
    Idle {
        checked_ms: Option<i64>,
    },
    Checking,
    /// What failed, in the viewer's words, and the error itself.
    Failed {
        why: &'static str,
        detail: String,
    },
    /// A newer version waits for the viewer to download it.
    Available(Available),
    Downloading {
        version: String,
        done: u64,
        total: u64,
    },
    /// Downloaded and checked; installs when the viewer chooses to.
    Ready(Staged),
}

enum Command {
    Check,
    Download,
    Mode(UpdateMode),
}

/// The update worker.
pub struct Updater {
    commands: std::sync::mpsc::Sender<Command>,
    events: async_channel::Receiver<Status>,
    playing: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    installation: Installation,
    data: PathBuf,
    /// Arguments that start Torflix again as it was started.
    args: Vec<String>,
}

/// The arguments that start Torflix with the data folder it is using now.
pub fn relaunch_args(data_dir: Option<&Path>) -> Vec<String> {
    match data_dir {
        Some(dir) => vec!["--data-dir".into(), dir.to_string_lossy().into_owned()],
        None => Vec::new(),
    }
}

/// Why this copy cannot update itself, if it cannot.
pub fn unavailable() -> Option<String> {
    match trusted_keys() {
        Ok(keys) if keys.is_empty() => {
            return Some("This build has no update key, so it cannot verify new versions.".into());
        }
        Err(e) => return Some(format!("This build's update key is invalid: {e}")),
        Ok(_) => {}
    }
    let exe = std::env::current_exe().ok()?;
    install::installation(&exe).err().map(|e| match e {
        Error::Rejected(why) => format!("{}.", capitalize(&why)),
        other => other.to_string(),
    })
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

impl Updater {
    /// Start the worker, or say why this copy cannot update itself.
    pub fn start(paths: &Paths, mode: UpdateMode, args: Vec<String>) -> Result<Updater, String> {
        if let Some(why) = unavailable() {
            return Err(why);
        }
        let keys = trusted_keys()?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let installation = install::installation(&exe).map_err(|e| e.to_string())?;
        // The data folder would be swapped out with the application.
        if install::managed(&installation, &paths.data) {
            return Err("Torflix's data folder is inside the application folder, so it cannot update itself. Keep the data elsewhere.".into());
        }
        let current = Version::parse(VERSION).map_err(|e| e.to_string())?;
        let (commands, receive) = std::sync::mpsc::channel();
        let (send, events) = async_channel::unbounded();
        let playing = Arc::new(AtomicBool::new(false));
        let stopping = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            data: paths.data.clone(),
            keys,
            current,
            mode,
            send,
            playing: playing.clone(),
            stopping: stopping.clone(),
            etag: None,
            available: None,
        };
        std::thread::Builder::new()
            .name("updates".into())
            .spawn(move || worker.run(receive))
            .map_err(|e| e.to_string())?;
        Ok(Updater {
            commands,
            events,
            playing,
            stopping,
            installation,
            data: paths.data.clone(),
            args,
        })
    }

    pub fn events(&self) -> async_channel::Receiver<Status> {
        self.events.clone()
    }

    pub fn check(&self) {
        let _ = self.commands.send(Command::Check);
    }

    pub fn download(&self) {
        let _ = self.commands.send(Command::Download);
    }

    pub fn set_mode(&self, mode: UpdateMode) {
        let _ = self.commands.send(Command::Mode(mode));
    }

    /// Downloads slow down while a video plays.
    pub fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Relaxed);
    }

    /// Stop downloading. Called as Torflix quits.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }

    /// Hand the staged package to the helper, to install once Torflix has
    /// exited. Call only on a normal quit, after the database is closed.
    pub fn install_on_exit(&self, staged: &Staged, relaunch: bool) -> Result<(), String> {
        let plan = Plan {
            action: Action::Install {
                package: staged.path.clone(),
                size: staged.size,
                sha256: staged.sha256.clone(),
                version: staged.version.clone(),
            },
            wait_pid: Some(std::process::id()),
            install_dir: self.installation.dir.clone(),
            exe: self.installation.exe.clone(),
            data_dir: self.data.clone(),
            relaunch,
            args: self.args.clone(),
        };
        install::launch(&install::helper(&self.installation.dir), &plan).map_err(|e| e.to_string())
    }
}

struct Worker {
    data: PathBuf,
    keys: Vec<TrustedKey>,
    current: Version,
    mode: UpdateMode,
    send: async_channel::Sender<Status>,
    playing: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    etag: Option<String>,
    /// The newer version last found, while it is not staged.
    available: Option<Available>,
}

impl Worker {
    fn report(&self, status: Status) {
        let _ = self.send.send_blocking(status);
    }

    fn run(mut self, commands: std::sync::mpsc::Receiver<Command>) {
        let dir = updates_dir(&self.data);
        let state = State::load(&dir);
        let staged_root = dir.join("staged");
        // A package staged earlier still installs if it is newer and intact.
        // Partial downloads stay, to resume.
        match state.staged.clone() {
            Some(staged)
                if Version::parse(&staged.version).is_ok_and(|v| v > self.current)
                    && !state.failed.contains(&staged.version)
                    && torflix_update::stage::verified(&staged).unwrap_or(false) =>
            {
                torflix_update::stage::clean(&staged_root, Some(&staged.version));
                self.report(Status::Ready(staged));
            }
            Some(_) => {
                let _ = State::update(&dir, |state| state.staged = None);
                torflix_update::stage::clean(&staged_root, None);
                self.report(Status::Idle {
                    checked_ms: state.checked_ms,
                });
            }
            None => self.report(Status::Idle {
                checked_ms: state.checked_ms,
            }),
        }
        let mut retry = RETRY;
        let mut due = match state.checked_ms {
            Some(at) => {
                let since = Duration::from_millis((now_ms() - at).max(0) as u64);
                Instant::now() + DAY.saturating_sub(since)
            }
            None => Instant::now(),
        };
        loop {
            let wait = if self.mode == UpdateMode::Manual || State::load(&dir).staged.is_some() {
                DAY
            } else {
                due.saturating_duration_since(Instant::now())
            };
            let command = match commands.recv_timeout(wait) {
                Ok(command) => Some(command),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            };
            if self.stopping.load(Ordering::Relaxed) {
                return;
            }
            let download = match command {
                Some(Command::Mode(mode)) => {
                    self.mode = mode;
                    continue;
                }
                Some(Command::Download) => true,
                Some(Command::Check) => false,
                None if self.mode == UpdateMode::Manual => continue,
                None if State::load(&dir).staged.is_some() => continue,
                None => false,
            };
            let outcome = if download {
                self.download(&dir)
            } else {
                self.check(&dir)
            };
            due = Instant::now()
                + match outcome {
                    Ok(()) => {
                        retry = RETRY;
                        DAY
                    }
                    Err(Error::RateLimited(seconds)) => Duration::from_secs(seconds.max(60)),
                    Err(Error::Offline(_)) => {
                        let wait = retry;
                        retry = (retry * 2).min(DAY);
                        wait
                    }
                    Err(_) => DAY,
                };
        }
    }

    fn check(&mut self, dir: &Path) -> Result<(), Error> {
        self.report(Status::Checking);
        let failed = State::load(dir).failed;
        let result = torflix_update::check::client().and_then(|http| {
            check(
                &http,
                &source(),
                &self.current,
                &TARGET,
                &self.keys,
                self.etag.as_deref(),
                &failed,
            )
        });
        let checked = match result {
            Ok((checked, etag)) => {
                self.etag = etag;
                checked
            }
            Err(e) => {
                log::warn!("Update check failed: {e}");
                self.report(failed_status(&e));
                return Err(e);
            }
        };
        let checked_ms = Some(now_ms());
        let _ = State::update(dir, |state| state.checked_ms = checked_ms);
        match checked {
            Checked::UpToDate => {
                self.available = None;
                self.report(Status::Idle { checked_ms });
                Ok(())
            }
            Checked::Unchanged => match self.available.clone() {
                Some(available) => self.offer(dir, available),
                None => {
                    self.report(Status::Idle { checked_ms });
                    Ok(())
                }
            },
            Checked::Available(available) => {
                let available = *available;
                log::info!("Torflix {} is available", available.version);
                self.available = Some(available.clone());
                self.offer(dir, available)
            }
        }
    }

    /// Download a newer version now in automatic mode, else offer it.
    fn offer(&mut self, dir: &Path, available: Available) -> Result<(), Error> {
        if self.mode == UpdateMode::Automatic {
            self.download(dir)
        } else {
            self.report(Status::Available(available));
            Ok(())
        }
    }

    fn download(&mut self, dir: &Path) -> Result<(), Error> {
        let Some(available) = self.available.clone() else {
            return self.check(dir);
        };
        match self.stage(dir, &available) {
            Ok(staged) => {
                log::info!("Torflix {} is ready to install", staged.version);
                self.available = None;
                self.report(Status::Ready(staged));
                Ok(())
            }
            Err(e) => {
                log::warn!("Update download failed: {e}");
                self.report(failed_status(&e));
                Err(e)
            }
        }
    }

    fn stage(&mut self, dir: &Path, available: &Available) -> Result<Staged, Error> {
        let root = dir.join("staged");
        std::fs::create_dir_all(&root)?;
        let free = torflix_torrent::free_space(&root).unwrap_or(u64::MAX);
        let total = available.asset.size;
        let version = available.version.clone();
        self.report(Status::Downloading {
            version: version.clone(),
            done: 0,
            total,
        });
        let mut reported = 0;
        let (playing, stopping, send) = (
            self.playing.clone(),
            self.stopping.clone(),
            self.send.clone(),
        );
        let mut pace = |done: u64| {
            if stopping.load(Ordering::Relaxed) {
                return false;
            }
            if playing.load(Ordering::Relaxed) {
                std::thread::sleep(PLAYING_PAUSE);
            }
            if done - reported >= total / 100 || done == total {
                reported = done;
                let _ = send.send_blocking(Status::Downloading {
                    version: version.clone(),
                    done,
                    total,
                });
            }
            true
        };
        let staged = torflix_update::check::client()
            .and_then(|http| stage(&http, available, &root, free, &mut pace))?;
        State::update(dir, |state| state.staged = Some(staged.clone()))?;
        torflix_update::stage::clean(&root, Some(&staged.version));
        Ok(staged)
    }
}

/// Count this start of a new version, rolling it back if it keeps failing.
/// Returns whether this version is on trial and needs [`confirm`]. A `hidden`
/// start draws nothing that could confirm it, so it is not counted.
pub fn startup(paths: &Paths, args: &[String], hidden: bool) -> bool {
    if hidden {
        return state::on_trial(&paths.data, VERSION);
    }
    match state::startup(&paths.data, VERSION, args) {
        Startup::Normal => false,
        Startup::Trial { version } => {
            log::info!("Trying Torflix {version}");
            true
        }
        Startup::Recover(plan) => {
            recover(plan);
            false
        }
    }
}

/// Torflix cannot open its database: if a new version is on trial, put the
/// previous one back. Exits if recovery starts.
pub fn recover_after_failure(paths: &Paths, args: &[String]) {
    if let Some(plan) = state::pending_recovery(&paths.data, args) {
        recover(plan);
    }
}

/// Start the helper to restore the previous version, then exit.
fn recover(plan: Plan) {
    log::error!("This version failed to start; restoring the previous one");
    let helper = std::env::current_exe()
        .ok()
        .and_then(|exe| install::installation(&exe).ok())
        .map(|installation| install::helper(&installation.dir));
    match helper.map(|helper| install::launch(&helper, &plan)) {
        Some(Ok(())) => {
            log::logger().flush();
            std::process::exit(0);
        }
        Some(Err(e)) => log::error!("Cannot restore the previous version: {e}"),
        None => log::error!("Cannot find the update helper to restore the previous version"),
    }
}

/// The new version opened its database and drew its window.
pub fn confirm(data: &Path) {
    match state::confirm(data) {
        Ok(()) => log::info!("Torflix {VERSION} confirmed"),
        Err(e) => log::warn!("Cannot confirm the update: {e}"),
    }
}
