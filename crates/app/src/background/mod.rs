//! Background work while Torflix runs, with the window open, minimized or
//! hidden in the tray: refreshing followed series' schedules, checking
//! feeds, searching for newly aired episodes and preparing the start of the
//! next one. Quitting stops it all. Nothing runs between launches.
//!
//! Jobs live in the database, one per key, so a restart picks up where the
//! last run left off and nothing is checked twice at once. A coordinator
//! thread claims due jobs into two lanes: one for schedule, feed and source
//! checks, and one for transfers, which runs one preparation at a time. The
//! transfer lane gives way to playback and downloads: they hold a
//! [`Foreground`] guard, which stops a running preparation and keeps new
//! ones from starting. One preparation may run beside a playing episode:
//! that of the episode after it, while the player is well ahead of the
//! picture (see [`Ahead`]).
//!
//! This module has no interface. The window sends [`Command`]s and applies
//! [`Event`]s, and tests drive it without a window.

mod ahead;
mod follow;
mod live;
mod prepare;
pub mod readiness;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use torflix_core::catalog::{CatalogEpisode, CatalogTitle};
use torflix_core::policy::follow::LOOKUP_EVERY_MS;
use torflix_core::policy::jobs::{Job, LEASE_MS, TRANSFER_LEASE_MS, jitter};
use torflix_core::{DeviceSettings, ProfileId, WorkId};
use torflix_providers::Http;
use torflix_providers::search::{Event as SearchEvent, Request};
use torflix_store::{SavedCatalog, Store, now_ms};
use torflix_torrent::Cancel;

use crate::Config;
use crate::platform::notify::Notifier;

pub use ahead::Ahead;
pub use live::Live;

/// The coordinator looks at the queue at least this often.
const TICK: Duration = Duration::from_secs(30);
/// How often a job that runs has the coordinator look for a fullscreen app,
/// so a game that starts has the line and the drive soon.
const LOOK: Duration = Duration::from_secs(2);
/// A wall clock gap this long between ticks means the computer slept.
const WAKE_GAP_MS: i64 = 3 * 60_000;
/// Overdue jobs found at startup or on waking start within this long. Each
/// lane runs one job at a time, so they never start together anyway: the
/// spread only keeps the first of them off the app's own first seconds.
const STARTUP_SPREAD_MS: i64 = 5_000;
/// Playback waits at most this long for a preparation to let go.
const YIELD_WAIT: Duration = Duration::from_secs(10);
/// Quitting waits at most this long for a transfer that was told to stop, and
/// for a film. What a transfer had written by then is checked again when it
/// is used next, as after a crash.
pub fn quit_wait() -> Duration {
    Duration::from_secs(if cfg!(any(test, feature = "testing")) {
        4
    } else {
        10
    })
}
/// How long a search waits for the preparation it stopped to leave the
/// transfers before it reads the starts of sources. Longer than playback
/// waits: nobody is watching, a preparation that stops still counts what
/// its turn left in the cache, which takes seconds for a large start, and a
/// source taken without reading its start is often one nobody sends, which
/// costs the episode a minute.
const SEARCH_YIELD_WAIT: Duration = Duration::from_secs(40);

/// Where catalog details and sources come from. The app uses TMDB, TVmaze
/// and the enabled source providers. Tests substitute their own.
pub trait Providers: Send + Sync {
    /// Look a saved title up again.
    fn lookup(&self, saved: &SavedCatalog) -> Result<(CatalogTitle, Vec<CatalogEpisode>), String>;
    /// Ask every enabled source provider, except those in `skip`, and
    /// return what each reported.
    fn search(&self, request: &Request, skip: &[String]) -> Vec<SearchEvent>;
    /// Torznab and feed labels, most trusted first.
    fn trusted(&self) -> Vec<String> {
        Vec::new()
    }
    /// The labels of the viewer's feeds.
    fn feeds(&self) -> Vec<String>;
    /// The item titles of a feed if it changed since `etag` or `modified`,
    /// with the values to send next time. `Ok(None)` when unchanged.
    #[allow(clippy::type_complexity)]
    fn feed(
        &self,
        label: &str,
        etag: Option<&str>,
        modified: Option<&str>,
    ) -> Result<Option<(Vec<String>, Option<String>, Option<String>)>, String>;
}

/// What background work tells the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Follows, finds, plans or jobs changed: readiness may have.
    Changed,
    /// A library title was added for an episode.
    Library(WorkId),
    /// Episodes that were wanted have a source: their downloads are queued.
    Downloads,
    /// A preparation fetched `done` of `total` bytes.
    Progress {
        info_hash: String,
        file: usize,
        done: u64,
        total: u64,
        rate_bps: u64,
    },
}

pub enum Command {
    /// Follows, marks, history or preferences changed.
    Reconcile,
    /// The cache may have lost prepared data.
    Recheck,
    /// Device settings changed: pause, limits, transfers allowed.
    Device(DeviceSettings),
    /// The playing episode can spare the line: look at the queue.
    Wake,
    /// The episode is over whose next one this is the search for.
    Passed(Option<Job>),
    /// A lane finished its job.
    Done {
        transfers: bool,
    },
    /// A download finished. Its owners hear of it if they want to.
    Downloaded {
        id: i64,
        /// The library title it is of.
        work: Option<WorkId>,
        owners: Vec<ProfileId>,
        title: String,
    },
    Quit(async_channel::Sender<()>),
}

/// What every job may use.
#[derive(Clone)]
pub struct Env {
    pub store: Store,
    pub providers: Arc<dyn Providers>,
    pub notifier: Arc<dyn Notifier>,
    pub http: Arc<Http>,
    pub config: Config,
    pub device: DeviceSettings,
    /// The profile on screen, read when a notification is shown.
    pub active: Arc<Mutex<Option<ProfileId>>>,
    pub events: async_channel::Sender<Event>,
    shared: Arc<Shared>,
    /// Whether the computer runs on battery.
    battery: fn() -> Option<bool>,
}

impl Env {
    fn changed(&self) {
        let _ = self.events.try_send(Event::Changed);
    }

    /// Background transfers may run now, as far as the settings go.
    fn transfers_wanted(&self) -> bool {
        !self.device.background_paused
            && self.transfers_allowed()
            && !self.shared.fullscreen.load(Ordering::Acquire)
            && !(self.device.pause_on_battery && (self.battery)() == Some(true))
    }

    /// Take the transfers for a search that reads the starts of the
    /// sources it finds, the way playback takes them: a running
    /// preparation stops first and none starts meanwhile. Nothing when
    /// transfers may not run, or playback or a download has them.
    pub fn measure(&self, cancel: &Cancel) -> Option<Measuring> {
        if !self.transfers_wanted() {
            return None;
        }
        self.shared.measure(cancel)
    }

    /// Torrent transfers may run: the viewer allowed them, or the command
    /// line named peers.
    pub fn transfers_allowed(&self) -> bool {
        self.device.torrents_allowed || !self.config.peers.is_empty()
    }

    /// Show a notification. A profile not on screen gets a generic text,
    /// since others may share the screen.
    fn notify(&self, profile: ProfileId, title: &str, body: &str) {
        if *self.active.lock().unwrap() == Some(profile) {
            self.notifier.show(title, body);
        } else {
            self.notifier
                .show("Torflix", "There is something new for another profile");
        }
    }
}

/// How a job ended.
pub enum Outcome {
    /// Run again at this time, or never.
    Done(Option<i64>),
    /// Failed. Run again after `delay(attempts)`.
    Retry(String, fn(u32) -> i64),
    /// Given back without counting an attempt.
    Yield(i64, Option<String>),
}

#[derive(Default)]
struct Gate {
    /// Playback and downloads holding a [`Foreground`] guard.
    foreground: u32,
    /// The running preparation.
    transfer: Option<Cancel>,
    /// A search that is reading the starts of sources.
    measuring: Option<Cancel>,
    /// What plays, once it is time to see to the episode after it.
    watching: Option<ahead::Watching>,
}

/// What the transfer lane may run now.
enum Lane {
    Any,
    /// Only the start of the episode after the one that plays.
    Next(Job),
    Closed,
}

impl Gate {
    fn lane(&self) -> Lane {
        match (self.foreground, &self.watching) {
            _ if self.measuring.is_some() => Lane::Closed,
            (0, _) => Lane::Any,
            // Playback holds the only guard: no download, and no search of
            // the viewer's, needs the line too.
            (1, Some(watching)) if watching.spare => match &watching.job {
                Some(job) => Lane::Next(job.clone()),
                None => Lane::Closed,
            },
            _ => Lane::Closed,
        }
    }
}

#[derive(Default)]
struct Shared {
    gate: Mutex<Gate>,
    changed: Condvar,
    /// The running preparation is a start that does not play yet.
    starting: AtomicBool,
    /// A fullscreen app holds the transfers, as the coordinator last saw.
    fullscreen: AtomicBool,
    /// How long each start's swarm has stayed silent over its turns so far,
    /// by job key. Gone once the swarm answers or is given up.
    silence: Mutex<HashMap<String, Duration>>,
    /// A start made ready while the episode before it played, until that
    /// one's viewer has gone on to it.
    held: Mutex<Option<ahead::Held>>,
}

impl Shared {
    /// Stop the running preparation, if any.
    fn cancel_transfer(&self) {
        if let Some(cancel) = &self.gate.lock().unwrap().transfer {
            cancel.cancel();
        }
    }

    /// Stop a search that is reading the starts of sources, if any. It goes
    /// on without reading them.
    fn cancel_measuring(&self) {
        if let Some(cancel) = &self.gate.lock().unwrap().measuring {
            cancel.cancel();
        }
    }

    /// What plays, once the episode after it is to be seen to.
    fn watching(&self) -> Option<ahead::Watching> {
        self.gate.lock().unwrap().watching.clone()
    }

    /// Playback or a download has the transfers.
    fn playing(&self) -> bool {
        self.gate.lock().unwrap().foreground > 0
    }

    /// Hold the cache still for a moment, when nothing uses it: playback, a
    /// download and a preparation wait until what this returns is dropped.
    /// None while one of them, or a search that reads sources, is at work.
    fn quiet(self: &Arc<Self>) -> Option<Measuring> {
        let mut gate = self.gate.lock().unwrap();
        if gate.foreground > 0 || gate.transfer.is_some() || gate.measuring.is_some() {
            return None;
        }
        let cancel = Cancel::new();
        gate.measuring = Some(cancel.clone());
        Some(Measuring {
            shared: self.clone(),
            cancel,
        })
    }

    /// The preparation of the episode after `work` and the search for its
    /// source, as planned now. What waited for a later try had its new one.
    fn planned_next(&self, work: WorkId, job: Option<Job>, search: Option<Job>) {
        if let Some(watching) = &mut self.gate.lock().unwrap().watching
            && watching.work == work
        {
            watching.job = job;
            watching.search = search;
            watching.first = false;
        }
    }

    /// How long the swarm of the start `key` has stayed silent so far.
    pub fn silent_for(&self, key: &str) -> Duration {
        self.silence
            .lock()
            .unwrap()
            .get(key)
            .copied()
            .unwrap_or_default()
    }

    /// The start `key` has had no answer for `silent` in all, or `None`: it
    /// answered, or was given up.
    pub fn set_silent(&self, key: &str, silent: Option<Duration>) {
        let mut silence = self.silence.lock().unwrap();
        match silent {
            Some(silent) => silence.insert(key.to_owned(), silent),
            None => silence.remove(key),
        };
    }

    /// The starts whose swarms have not answered yet.
    fn silent(&self) -> Vec<String> {
        self.silence.lock().unwrap().keys().cloned().collect()
    }

    fn measure(self: &Arc<Self>, cancel: &Cancel) -> Option<Measuring> {
        let mut gate = self.gate.lock().unwrap();
        if gate.foreground > 0 || gate.measuring.is_some() {
            return None;
        }
        // Playback stops the reading alone, not every check with it.
        let cancel = cancel.child();
        // From here on no other preparation starts.
        gate.measuring = Some(cancel.clone());
        // A start that does not play yet finishes its turn first: it is
        // seconds from playing or from being given up, and the search
        // reads right after it.
        let patience = Instant::now() + prepare::start_wait();
        while gate.transfer.is_some()
            && self.starting.load(Ordering::Acquire)
            && Instant::now() < patience
        {
            if gate.foreground > 0 || cancel.is_cancelled() {
                gate.measuring = None;
                drop(gate);
                self.changed.notify_all();
                return None;
            }
            gate = self
                .changed
                .wait_timeout(gate, Duration::from_millis(100))
                .unwrap()
                .0;
        }
        if let Some(transfer) = &gate.transfer {
            transfer.cancel();
        }
        let until = Instant::now() + SEARCH_YIELD_WAIT;
        while gate.transfer.is_some() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || gate.foreground > 0 {
                gate.measuring = None;
                drop(gate);
                self.changed.notify_all();
                return None;
            }
            gate = self.changed.wait_timeout(gate, left).unwrap().0;
        }
        Some(Measuring {
            shared: self.clone(),
            cancel,
        })
    }
}

/// Held by a search while it reads the starts of sources. No preparation
/// runs meanwhile, and playback ends it through `cancel` before it starts.
pub struct Measuring {
    shared: Arc<Shared>,
    pub cancel: Cancel,
}

impl Drop for Measuring {
    fn drop(&mut self) {
        self.shared.gate.lock().unwrap().measuring = None;
        self.shared.changed.notify_all();
    }
}

/// Held by playback and downloads. While any is held no preparation runs,
/// but for the one that [`Ahead`] lets through.
pub struct Foreground {
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
}

impl Shared {
    /// Wait, for at most a few seconds, until a running preparation, or a
    /// search reading the starts of sources, has stopped, so that two
    /// engines never write the same cache entry. Blocks: call it on a
    /// worker.
    fn alone(&self) {
        let mut gate = self.gate.lock().unwrap();
        let until = Instant::now() + YIELD_WAIT;
        while gate.transfer.is_some() || gate.measuring.is_some() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                log::warn!("A preparation did not stop in time for playback");
                break;
            }
            gate = self.changed.wait_timeout(gate, left).unwrap().0;
        }
    }
}

/// Waits until the transfers a [`Foreground`] holds have stopped. Whoever
/// opens a torrent for playback calls it first, however long the session
/// has gone on: it may have begun with a file.
#[derive(Clone, Default)]
pub struct Alone(Option<Arc<Shared>>);

impl Alone {
    /// Blocks: call it on a worker.
    pub fn wait(&self) {
        if let Some(shared) = &self.0 {
            shared.alone();
        }
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        let mut gate = self.shared.gate.lock().unwrap();
        gate.foreground = gate.foreground.saturating_sub(1);
        drop(gate);
        // Playback may have evicted or filled the cache.
        let _ = self.commands.send(Command::Recheck);
        let _ = self.commands.send(Command::Reconcile);
    }
}

/// A handle to the running background work. Clones share it.
#[derive(Clone)]
pub struct Background {
    commands: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    events: async_channel::Receiver<Event>,
    active: Arc<Mutex<Option<ProfileId>>>,
}

/// Maintenance the checks lane runs before any job.
#[derive(Default)]
struct Pending {
    recover: bool,
    refresh: bool,
    recheck: bool,
    reconcile: bool,
}

impl Pending {
    fn any(&self) -> bool {
        self.recover || self.refresh || self.recheck || self.reconcile
    }
}

pub struct Setup {
    pub store: Store,
    pub providers: Arc<dyn Providers>,
    pub notifier: Arc<dyn Notifier>,
    pub http: Arc<Http>,
    pub config: Config,
    pub device: DeviceSettings,
    pub profile: Option<ProfileId>,
    /// Whether the computer runs on battery.
    pub battery: fn() -> Option<bool>,
    /// Whether a game or another app is fullscreen. Asked only while the
    /// viewer wants that to hold transfers.
    pub fullscreen: fn() -> bool,
}

impl Background {
    /// Recover what the last run left, then run due work until [`stop`].
    ///
    /// [`stop`]: Background::stop
    pub fn start(setup: Setup) -> Self {
        let (commands, receive) = mpsc::channel();
        let (send, events) = async_channel::unbounded();
        let shared = Arc::new(Shared::default());
        let active = Arc::new(Mutex::new(setup.profile));
        let env = Env {
            store: setup.store,
            providers: setup.providers,
            notifier: setup.notifier,
            http: setup.http,
            config: setup.config,
            device: setup.device,
            active: active.clone(),
            events: send,
            shared: shared.clone(),
            battery: setup.battery,
        };
        let coordinator = Coordinator {
            env,
            shared: shared.clone(),
            commands: commands.clone(),
            fullscreen: setup.fullscreen,
        };
        std::thread::Builder::new()
            .name("torflix-background".into())
            .spawn(move || coordinator.run(receive))
            .expect("spawn the background coordinator");
        Self {
            commands,
            shared,
            events,
            active,
        }
    }

    /// The profile on screen. Notifications for others stay generic. Set
    /// before the switch shows, so no notification lands on the wrong one.
    pub fn set_profile(&self, profile: Option<ProfileId>) {
        *self.active.lock().unwrap() = profile;
    }

    /// A fullscreen app holds background transfers.
    pub fn held_by_fullscreen(&self) -> bool {
        self.shared.fullscreen.load(Ordering::Acquire)
    }

    pub fn events(&self) -> async_channel::Receiver<Event> {
        self.events.clone()
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Hold background transfers for playback or a download, and wait for
    /// the ones that run: two engines never write the same cache entry.
    pub fn foreground(&self) -> Foreground {
        let held = self.hold();
        self.shared.alone();
        held
    }

    /// See [`Alone`].
    pub fn alone(&self) -> Alone {
        Alone(Some(self.shared.clone()))
    }

    /// Hold background transfers. A running one is told to stop, and may go
    /// on for a moment.
    pub fn hold(&self) -> Foreground {
        let mut gate = self.shared.gate.lock().unwrap();
        gate.foreground += 1;
        for cancel in gate.transfer.iter().chain(&gate.measuring) {
            cancel.cancel();
        }
        Foreground {
            shared: self.shared.clone(),
            commands: self.commands.clone(),
        }
    }

    /// Stop polling and transfers. Resolves once no job runs.
    pub fn stop(&self) -> impl Future<Output = ()> + use<> {
        let (done, wait) = async_channel::bounded(1);
        self.shared.cancel_transfer();
        let _ = self.commands.send(Command::Quit(done));
        async move {
            let _ = wait.recv().await;
        }
    }
}

struct Coordinator {
    env: Env,
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    fullscreen: fn() -> bool,
}

impl Coordinator {
    /// See whether a fullscreen app holds the transfers, if the viewer wants
    /// that and any could run.
    fn look(&self) {
        let device = &self.env.device;
        let holds = device.pause_on_fullscreen
            && !device.background_paused
            && self.env.transfers_allowed()
            && (self.fullscreen)();
        if self.shared.fullscreen.swap(holds, Ordering::AcqRel) != holds {
            log::info!(
                "{}",
                match holds {
                    true => "Background transfers wait: an app is fullscreen",
                    false => "Background transfers go on: no app is fullscreen",
                }
            );
            self.env.changed();
        }
    }

    fn run(mut self, receive: mpsc::Receiver<Command>) {
        let mut checking = false;
        // The search the checks lane runs, if it is one.
        let mut looking: Option<Job> = None;
        let mut transferring = false;
        // Who waits for the end, and until when.
        let mut quit: Option<(async_channel::Sender<()>, Instant)> = None;
        let mut checks_cancel = Cancel::new();
        let mut pending = Pending {
            recover: true,
            recheck: true,
            reconcile: true,
            refresh: false,
        };
        let mut last_tick = now_ms();
        loop {
            let wait = match &quit {
                Some((_, until)) => until.saturating_duration_since(Instant::now()),
                None => self.wait(checking, transferring, &pending),
            };
            let command = match receive.recv_timeout(wait) {
                Ok(command) => Some(command),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            match command {
                None => {}
                Some(Command::Reconcile) => pending.reconcile = true,
                Some(Command::Recheck) => pending.recheck = true,
                Some(Command::Wake) => {}
                Some(Command::Passed(next)) => {
                    // Searched for because of what played: it stops, and
                    // starts over only if a follow wants it too.
                    if looking.is_some() && looking == next {
                        checks_cancel.cancel();
                        checks_cancel = Cancel::new();
                    }
                }
                Some(Command::Device(device)) => {
                    self.env.device = device;
                    if !self.env.transfers_wanted() {
                        self.shared.cancel_transfer();
                    }
                    // A check in flight stops before it announces or
                    // fetches a torrent.
                    if self.env.device.background_paused || !self.env.transfers_allowed() {
                        checks_cancel.cancel();
                        checks_cancel = Cancel::new();
                    }
                    pending.reconcile = true;
                }
                Some(Command::Done { transfers }) => {
                    if transfers {
                        transferring = false;
                    } else {
                        (checking, looking) = (false, None);
                    }
                }
                Some(Command::Downloaded {
                    id,
                    work,
                    owners,
                    title,
                }) => {
                    let env = self.env.clone();
                    std::thread::spawn(move || downloaded(&env, id, work, &owners, &title));
                }
                Some(Command::Quit(done)) => {
                    checks_cancel.cancel();
                    self.shared.cancel_transfer();
                    quit = Some((done, Instant::now() + quit_wait()));
                }
            }
            // Quitting waits for the transfer, which writes the cache, but
            // not for good. A check left running is released at the next
            // start.
            if let Some((done, until)) = &quit {
                let late = transferring && Instant::now() >= *until;
                if late {
                    log::warn!("A preparation did not stop in time for quitting");
                }
                if !transferring || late {
                    log::info!("Background work stopped");
                    let _ = done.try_send(());
                    return;
                }
                continue;
            }
            let now = now_ms();
            if now - last_tick > WAKE_GAP_MS {
                log::info!("Woke after {} min", (now - last_tick) / 60_000);
                pending.recover = true;
                pending.refresh = true;
                pending.recheck = true;
                pending.reconcile = true;
            }
            last_tick = now;
            self.shared.release_held(&self.commands);
            self.look();
            if self.env.device.background_paused {
                // Cache bookkeeping, such as after Clear media cache, still
                // runs.
                if !checking && pending.recheck {
                    pending.recheck = false;
                    self.maintain(Pending {
                        recheck: true,
                        ..Pending::default()
                    });
                    checking = true;
                }
                continue;
            }
            // Unplugging the charger and a fullscreen app stop a running
            // preparation. Playback and a search that reads sources stop it
            // themselves.
            if transferring && !self.env.transfers_wanted() {
                self.shared.cancel_transfer();
            }
            if self.shared.fullscreen.load(Ordering::Acquire) {
                self.shared.cancel_measuring();
            }
            if !checking {
                checking = if pending.any() {
                    self.maintain(std::mem::take(&mut pending));
                    true
                } else {
                    looking = self.claim(false, &checks_cancel);
                    looking.is_some()
                };
            }
            if !transferring && self.transfers_ok() {
                transferring = self.claim(true, &Cancel::new()).is_some();
            }
        }
    }

    /// How long to sleep before looking at the queue again.
    fn wait(&self, checking: bool, transferring: bool, pending: &Pending) -> Duration {
        if self.env.device.background_paused {
            return TICK;
        }
        if !checking && pending.any() {
            return Duration::ZERO;
        }
        let longest = match self.env.device.pause_on_fullscreen && (checking || transferring) {
            true => LOOK,
            false => TICK,
        };
        let mut soonest: Option<i64> = None;
        for (transfers, busy) in [(false, checking), (true, transferring)] {
            if busy || (transfers && !self.transfers_ok()) {
                continue;
            }
            let next = match transfers.then(|| self.shared.gate.lock().unwrap().lane()) {
                Some(Lane::Closed) => continue,
                Some(Lane::Next(job)) => Some(job),
                Some(Lane::Any) | None => None,
            };
            let due = self.env.store.run_blocking(move |r| match next {
                Some(job) => Ok(r
                    .queued_job(&job)?
                    .filter(|queued| !queued.running)
                    .map(|queued| queued.next_ms)),
                None => r.next_due(transfers),
            });
            if let Ok(Some(due)) = due {
                soonest = Some(soonest.map_or(due, |s| s.min(due)));
            }
        }
        match soonest {
            Some(due) => {
                Duration::from_millis((due - now_ms()).clamp(0, longest.as_millis() as i64) as u64)
            }
            None => longest,
        }
    }

    fn transfers_ok(&self) -> bool {
        self.env.transfers_wanted()
            && !matches!(self.shared.gate.lock().unwrap().lane(), Lane::Closed)
    }

    /// Run maintenance on the checks lane.
    fn maintain(&self, pending: Pending) {
        let env = self.env.clone();
        let commands = self.commands.clone();
        std::thread::spawn(move || {
            let now = now_ms();
            if pending.recover {
                match env.store.run_blocking(move |r| {
                    r.recover_jobs(now, LOOKUP_EVERY_MS, |k| jitter(k, STARTUP_SPREAD_MS))
                }) {
                    Ok(0) => {}
                    Ok(n) => log::info!("{n} background jobs were due"),
                    Err(e) => log::warn!("Cannot recover background jobs: {e:#}"),
                }
            }
            if pending.refresh {
                follow::refresh_all(&env);
            }
            if pending.recheck {
                prepare::recheck(&env);
            }
            if pending.reconcile
                && let Err(e) = follow::reconcile(&env)
            {
                log::warn!("Cannot plan background work: {e:#}");
            }
            env.changed();
            let _ = commands.send(Command::Done { transfers: false });
        });
    }

    /// Claim the most urgent due job of a lane and run it on a worker.
    /// Returns it.
    fn claim(&self, transfers: bool, cancel: &Cancel) -> Option<Job> {
        let lease = if transfers {
            TRANSFER_LEASE_MS
        } else {
            LEASE_MS
        };
        // A transfer registers before it claims, under the lock playback
        // takes, so playback either waits for it or keeps it from starting.
        let mut next = None;
        let mut playing = None;
        let cancel = if transfers {
            let mut gate = self.shared.gate.lock().unwrap();
            match gate.lane() {
                Lane::Closed => return None,
                Lane::Next(job) => {
                    next = Some(job);
                    playing = gate.watching.as_ref().and_then(|w| w.playing());
                }
                Lane::Any => {}
            }
            let cancel = Cancel::new();
            gate.transfer = Some(cancel.clone());
            cancel
        } else {
            cancel.clone()
        };
        let companion = prepare::Companion {
            next: next.is_some(),
            playing,
        };
        // A start whose swarm has not answered yet goes behind the others
        // on their first source.
        let behind = if transfers {
            self.shared.silent()
        } else {
            Vec::new()
        };
        let claimed = self.env.store.run_blocking(move |r| match next {
            Some(job) => Ok(r.take_job(&job, now_ms(), lease)?.then_some(job)),
            None => Ok(r
                .claim(transfers, now_ms(), lease, &behind, follow::SILENT_BEHIND)?
                .map(|claimed| claimed.job)),
        });
        let job = match claimed {
            Ok(job) => job,
            Err(e) => {
                log::warn!("Cannot read the background queue: {e:#}");
                None
            }
        };
        let Some(job) = job else {
            if transfers {
                // What plays may stop from here on: its engine is let go of
                // first.
                drop(companion);
                self.shared.gate.lock().unwrap().transfer = None;
                self.shared.changed.notify_all();
            }
            return None;
        };
        let claimed = job.clone();
        let env = self.env.clone();
        let commands = self.commands.clone();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let outcome = run(&env, &job, companion, &cancel);
            // A start that failed may need another source, and one that is
            // all here may let the episode after it begin: plan again once
            // that is recorded.
            let replan = transfers && !matches!(outcome, Outcome::Yield(..));
            let saved = env.store.run_blocking({
                let job = job.clone();
                move |r| {
                    match outcome {
                        Outcome::Done(next) => r.finish_job(&job, next)?,
                        Outcome::Retry(error, delay) => {
                            log::info!("{} will retry: {error}", job.kind());
                            r.fail_job(&job, &error, delay)?;
                        }
                        Outcome::Yield(next, why) => r.yield_job(&job, next, why.as_deref())?,
                    }
                    Ok(())
                }
            });
            if let Err(e) = saved {
                log::warn!("Cannot save a background job: {e:#}");
            }
            if transfers {
                shared.gate.lock().unwrap().transfer = None;
                shared.changed.notify_all();
            }
            env.changed();
            if replan {
                let _ = commands.send(Command::Reconcile);
            }
            let _ = commands.send(Command::Done { transfers });
        });
        Some(claimed)
    }
}

/// Notify the owners of a finished download that want it, once each.
/// Its library title is kept with the notice, which can outlive the download.
fn downloaded(env: &Env, id: i64, work: Option<WorkId>, owners: &[ProfileId], title: &str) {
    let key = match work {
        Some(work) => format!("download:{id}:{}", work.0),
        None => format!("download:{id}"),
    };
    let headline = format!("Downloaded: {title}");
    let body = "It plays without the network";
    let (owners, saved) = (owners.to_vec(), headline.clone());
    let fresh = env.store.run_blocking(move |r| {
        let mut fresh = Vec::new();
        for owner in owners {
            if r.profile_settings(owner)?.notify_downloads
                && r.notify(owner, &key, "download", &saved, body)?
            {
                fresh.push(owner);
            }
        }
        Ok(fresh)
    });
    match fresh {
        Ok(fresh) => {
            for owner in fresh {
                env.notify(owner, &headline, body);
            }
            env.changed();
        }
        Err(e) => log::warn!("Cannot record a finished download: {e:#}"),
    }
}

fn run(env: &Env, job: &Job, companion: prepare::Companion, cancel: &Cancel) -> Outcome {
    match job {
        Job::Schedule(catalog) => follow::schedule(env, *catalog),
        Job::Lookup {
            catalog,
            season,
            number,
        } => follow::lookup(env, *catalog, (*season, *number), cancel),
        Job::Feed(label) => follow::feed(env, label),
        Job::Prepare { info_hash, file } => {
            prepare::prepare(env, info_hash, *file, companion, cancel)
        }
    }
}

#[cfg(test)]
mod tests;
