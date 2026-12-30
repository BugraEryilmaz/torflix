//! One playback session: starting it from the profile's history and
//! settings, opening its file or torrent, saving checkpoints while it plays,
//! applying the track policy and saving the final position before anything
//! else happens.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use gpui::{Context, SharedString, Window};
use torflix_core::policy::download::State;
use torflix_core::policy::tracks::{TrackKind, audio_tags, choose_audio, choose_subtitle};
use torflix_core::policy::watch::{Checkpoint, End, Sample, Watch};
use torflix_core::{ProfileId, WorkId};
use torflix_player::{Action, Options, Snapshot};
use torflix_store::{Applied, Store};
use torflix_torrent::Cancel;

use crate::background::Ahead;
use crate::platform::redact::Sensitive;
use crate::sources::{self, Origin};
use crate::subtitles;
use crate::torrents;
use crate::trailers;
use crate::ui::captions::{Captions, Prepared};
use crate::ui::home::{AfterStop, Page, Shell};
use crate::ui::library::{Source, Work};
use crate::ui::switching::Switcher;

/// Free space is checked this often while a torrent plays.
const SPACE_CHECK: Duration = Duration::from_secs(5);

/// Tells sessions apart, so events from one that has ended are ignored.
static SESSIONS: AtomicU64 = AtomicU64::new(1);

/// Stops torrent playback before the cache's volume falls below the floor.
pub struct SpaceGuard {
    pub folder: PathBuf,
    /// Bytes.
    pub floor: u64,
    checked: Option<Instant>,
    /// Below the floor at the last check.
    pub low: bool,
}

impl SpaceGuard {
    pub fn new(folder: PathBuf, floor: u64) -> Self {
        Self {
            folder,
            floor,
            checked: None,
            low: false,
        }
    }

    /// Whether free space has just fallen below the floor.
    fn fell(&mut self) -> bool {
        if self.checked.is_some_and(|at| at.elapsed() < SPACE_CHECK) {
            return false;
        }
        self.checked = Some(Instant::now());
        let low = torflix_torrent::free_space(&self.folder).is_ok_and(|free| free < self.floor);
        let fell = low && !self.low;
        self.low = low;
        fell
    }
}

/// Where a session's history goes.
pub struct Saving {
    pub profile: ProfileId,
    pub work: WorkId,
    /// From the history read at start. Known before the first snapshot.
    pub revision: Option<i64>,
}

/// A source measured this recently is not judged again as it starts.
const MEASURED_MS: i64 = 5 * 60_000;

pub struct Session {
    pub id: u64,
    pub actions: mpsc::Sender<Action>,
    pub state: Snapshot,
    /// The card that started it.
    pub card: u64,
    pub title: SharedString,
    pub saving: Option<Saving>,
    pub watch: Watch,
    /// The profile's track preferences were applied, or the viewer chose.
    pub tracks_chosen: bool,
    /// Ends opening early: checking cached pieces and reading sidecars.
    pub cancel: Cancel,
    /// Set while a torrent plays.
    pub space: Option<SpaceGuard>,
    /// Other sources of this title, and a switch in progress.
    pub switcher: Switcher,
    pub captions: Captions,
    /// The episode after this one, as the bar's Next button names it:
    /// "Coastline · S1 E3 · The Pier". None for a film, the last episode
    /// and one that has not aired.
    pub next: Option<String>,
    /// The next episode's card over the end credits.
    pub credits: crate::ui::autoplay::Credits,
    /// Where this one's intro and end credits are.
    pub marks: crate::ui::marks::EpisodeMarks,
    /// When playback began to wait for data, on the session's clock. None
    /// while it plays or is paused.
    pub starved_at: Option<f64>,
    /// It has shown its first picture: what comes after is not an opening.
    pub opened: bool,
    /// The viewer is seeing to a wait for data, or paused: the source is not
    /// given up over it.
    pub held: Arc<AtomicBool>,
    /// The search for black bars in the picture.
    pub bars: crate::ui::bars::Search,
    /// How much of the window the player was last told the bar covers.
    pub covered: u8,
    /// It is a trailer: YouTube's ID of it. A trailer is not viewing. With
    /// nothing in `saving` it leaves no progress or mark, counts towards no
    /// question or offer and has no next episode, and it stops where a film
    /// would play on behind another page.
    pub trailer: Option<String>,
}

/// A press of Play still being answered.
pub struct Asked {
    at: Instant,
    /// The title's other sources were read, for the way on.
    late: bool,
    /// Moves the count on, and the way on into sight, each second.
    _tick: gpui::Task<()>,
}

/// A stall this long, in seconds, offers another source: a swarm that has
/// only slowed down comes back sooner.
pub const STUCK: f64 = 12.;

/// A picture is up: the player put the file's first frame on the screen and
/// waits for nothing. A position and a length are known before that.
pub(crate) fn pictured(state: &Snapshot) -> bool {
    state.presented && state.time.is_some() && !state.starving
}

impl Session {
    /// Playback has waited so long that it may never go on by itself.
    pub fn stuck(&self) -> bool {
        self.starved_at
            .is_some_and(|since| self.state.clock - since >= STUCK)
    }

    /// A session with no player or history behind it, for tests.
    #[cfg(test)]
    pub fn fake(card: u64, title: &str, actions: mpsc::Sender<Action>) -> Self {
        let mut captions = Captions::new(&torflix_core::ProfileSettings::default());
        captions.prepared = Some(Prepared::default());
        Self {
            id: SESSIONS.fetch_add(1, Ordering::Relaxed),
            actions,
            state: Snapshot::default(),
            card,
            title: title.to_owned().into(),
            saving: None,
            watch: Watch::new(),
            tracks_chosen: true,
            cancel: Cancel::new(),
            space: None,
            switcher: Switcher::new(mpsc::channel().0),
            captions,
            next: None,
            credits: Default::default(),
            marks: Default::default(),
            starved_at: None,
            opened: false,
            held: Arc::default(),
            bars: Default::default(),
            covered: 0,
            trailer: None,
        }
    }
}

pub enum Event {
    /// History was read and playback is opening.
    Started {
        revision: i64,
    },
    /// What the library knows for subtitles and tracks.
    Prepared(Box<Prepared>),
    /// The source is open. A switch can reopen it from here.
    Opened(Origin),
    Snapshot(Box<Snapshot>),
    Ended(Result<End, String>),
}

/// Subtitle files being read while their video plays.
struct LateReading {
    /// True until each file has been handed to the player or given up.
    pending: Arc<AtomicBool>,
    cancel: Cancel,
    thread: thread::JoinHandle<()>,
}

impl LateReading {
    /// End the reading and wait for it: the engine it reads from stops next.
    fn stop(self) {
        self.cancel.cancel();
        let _ = self.thread.join();
    }
}

/// Read subtitle files that were late for the start in a thread of their
/// own, and list each in the player as it arrives.
fn read_late(
    late: torrents::LateSubtitles,
    requests: mpsc::Sender<torflix_player::Request>,
) -> LateReading {
    let pending = Arc::new(AtomicBool::new(true));
    let cancel = Cancel::new();
    let (reading, over) = (cancel.clone(), pending.clone());
    let thread = thread::spawn(move || {
        late.read(&reading, |path| {
            let _ = requests.send(torflix_player::AddSubtitle::listed(path).into());
        });
        // The player lists a file a moment after it is sent. Until then
        // nothing is looked for in its place.
        for _ in 0..20 {
            if reading.is_cancelled() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        over.store(false, Ordering::Release);
    });
    LateReading {
        pending,
        cancel,
        thread,
    }
}

impl Shell {
    /// Play was pressed: what the viewer waits is counted from here, over
    /// finding a source, preparing it and connecting, to the first picture.
    pub(crate) fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tick = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let going = this.update_in(cx, |shell, window, cx| {
                    let finding =
                        shell.handoff && (shell.session.is_none() || shell.play_after.is_some());
                    if !finding && !shell.opening() {
                        return false;
                    }
                    let late = shell.opening_wait(cx) >= STUCK && shell.session.is_some();
                    if let Some(asked) = shell.asked.as_mut()
                        && late
                        && !asked.late
                    {
                        asked.late = true;
                        shell.load_sources(window, cx);
                    }
                    cx.notify();
                    true
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        });
        self.openings += 1;
        self.discover.picking = None;
        self.asked = Some(Asked {
            at: cx.background_executor().now(),
            late: false,
            _tick: tick,
        });
    }

    /// How long ago Play was pressed for what opens now, in seconds.
    pub(crate) fn opening_wait(&self, cx: &gpui::App) -> f64 {
        let now = cx.background_executor().now();
        self.asked
            .as_ref()
            .map_or(0., |a| now.saturating_duration_since(a.at).as_secs_f64())
    }

    /// A session has just begun: its opening goes on from the press that
    /// found its source, or starts here, and the system hears of it.
    fn begun(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.handoff || self.asked.is_none() {
            self.ask(window, cx);
        }
        self.sync_media();
    }

    /// What a torrent waits for before it opens for the player.
    pub(crate) fn transfers_gone(&self) -> crate::background::Alone {
        let background = self.background.as_ref();
        background.map(|b| b.alone()).unwrap_or_default()
    }

    /// Settings that apply when the next session starts.
    fn options(&self) -> Options {
        Options {
            start: 0.,
            volume: self.settings.volume,
            muted: self.muted,
            fill: self.settings.framing == torflix_core::Framing::Fill,
            subtitle_lift: self.settings.subtitle_lift,
            subtitle_size: self.settings.subtitle_size,
            audio_languages: audio_tags(&self.settings, None),
            hardware_decoding: self.device.hardware_decoding,
            subtitle_files: Vec::new(),
            read_ahead: false,
            shaders: Some(self.paths.cache.join("shaders")),
            headless: false,
        }
    }

    pub(crate) fn play(
        &mut self,
        shelf: usize,
        item: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(work) = self.shelves.get(shelf).and_then(|s| s.works.get(item)) else {
            return;
        };
        let work = work.clone();
        self.play_card(&work, window, cx);
    }

    /// Play a card that was left partway from its beginning.
    pub(crate) fn play_from_start(
        &mut self,
        work: &Work,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.from_start = true;
        self.play_card(work, window, cx);
        self.from_start = false;
    }

    /// Play `work` in place of what plays now: the player says at once what
    /// is opening, while the other one stops and saves its place.
    pub(crate) fn play_instead(
        &mut self,
        work: &Work,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.play_after = Some((work.clone(), self.from_start));
        self.after_stop = AfterStop::Other;
        self.panel = None;
        self.navigate(Page::Player);
        self.handoff = true;
        self.holding = Some(work.title.clone());
        self.ask(window, cx);
        self.player_focus.focus(window, cx);
        self.send(Action::Quit);
        cx.notify();
    }

    /// What was playing has stopped: open the title chosen in its place,
    /// unless that was given up meanwhile.
    fn play_other(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((work, from_start)) = self.play_after.take() else {
            return;
        };
        self.from_start = from_start;
        self.play_card(&work, window, cx);
        self.from_start = false;
        if self.session.is_none() {
            self.end_handoff(window, cx);
        }
    }

    /// Play a card, or open its title page when it has no source yet.
    pub(crate) fn play_card(&mut self, work: &Work, window: &mut Window, cx: &mut Context<Self>) {
        if work.source.is_none()
            && let Some(open) = work.open.clone()
        {
            self.open_card(open, true, window, cx);
            return;
        }
        if let Some(session) = &self.session {
            if session.card == work.id {
                // The one that plays already: to its player, or from its
                // beginning where that was asked.
                if self.from_start && self.opening() {
                    self.play_instead(work, window, cx);
                } else {
                    if self.from_start {
                        self.perform(Action::SeekTo(0), window, cx);
                        self.perform(Action::Paused(false), window, cx);
                    }
                    self.show_controls(window, cx);
                }
            } else {
                self.play_instead(work, window, cx);
            }
            return;
        }
        self.autoplay = None;
        self.discover.replace = None;
        self.copy_played = self.copy_of(work);
        self.copy_asked = work.copy;
        let Some(source) = work.source.clone() else {
            self.notice = format!("“{}” is a sample card with no source", work.title).into();
            cx.notify();
            return;
        };
        // A torrent can have gone silent since it was saved: what would
        // take its place is looked for while it starts.
        if let (Source::Torrent { .. }, Some(open)) = (&source, &work.open) {
            self.search_early(open, window, cx);
        }
        #[cfg(test)]
        if let Some(actions) = self.fake_player.clone() {
            self.play_fake(work, actions, window, cx);
            return;
        }
        let host = match &self.video {
            Ok(host) => host.id(),
            Err(error) => {
                let said = format!("Torflix cannot show video on this computer: {error}");
                self.report(said, cx);
                return;
            }
        };
        let saving = match (work.work, &self.profile) {
            (Some(work), Some(profile)) => Some((profile.id, work)),
            _ => None,
        };
        let mut options = self.options();
        let from_start = self.from_start;
        let (card, title) = (work.id, work.title.clone());
        let own_file = work.copy.is_some();
        log::info!("Playing {}", Sensitive(&title));
        let (actions, receive) = mpsc::channel();
        let (switches, switch_requests) = mpsc::channel();
        let late_requests = switches.clone();
        let switcher = Switcher::new(switches);
        let keep = switcher.keep.clone();
        let (send, events) = async_channel::bounded(4);
        let store = self.store.clone();
        let config = self.config.clone();
        let device = self.device.clone();
        let limit = self.config.limit.unwrap_or(self.device.cache_limit_mib);
        let cancel = Cancel::new();
        let space = matches!(source, Source::Torrent { .. }).then(|| {
            SpaceGuard::new(
                self.config.folder(),
                self.device.free_space_floor_mib.saturating_mul(1 << 20),
            )
        });
        let opening = cancel.clone();
        let settings = self.settings.clone();
        let subtitle_cache = self.paths.cache.join("subtitles");
        let background = self.background.clone();
        let alone = self.transfers_gone();
        let held = Arc::<AtomicBool>::default();
        let watch_held = held.clone();
        let trailer = work.trailer();
        thread::spawn(move || {
            if let Source::Trailer(key) = &source {
                let _ = send.send_blocking(Event::Snapshot(Box::new(Snapshot {
                    notice: "Getting the trailer from YouTube".into(),
                    ..Default::default()
                })));
                options.read_ahead = true;
                let ended = trailers::find(key, &opening).and_then(|web| {
                    let show = |state| {
                        let _ = send.try_send(Event::Snapshot(Box::new(state)));
                    };
                    // SAFETY: as below.
                    unsafe {
                        torflix_player::play(web, &options, host, receive, switch_requests, show)
                    }
                });
                let ended = match ended {
                    Err(_) if opening.is_cancelled() => Ok(End::Stopped),
                    ended => ended,
                };
                let _ = send.send_blocking(Event::Ended(ended));
                return;
            }
            // Background transfers give way. A file on the disk need not
            // wait until they have.
            let mut foreground = background.as_ref().map(|b| b.hold());
            let mut ahead: Option<Ahead> = None;
            if let Some((profile, work)) = saving {
                match store.run_blocking(move |r| r.start_playback(profile, work)) {
                    Ok(progress) => {
                        if !from_start {
                            options.start = progress.resume_at();
                        }
                        let revision = progress.revision;
                        let _ = send.send_blocking(Event::Started { revision });
                    }
                    Err(e) => {
                        let error = format!("Cannot read this title's history: {e:#}");
                        let _ = send.send_blocking(Event::Ended(Err(error)));
                        return;
                    }
                }
            }
            let notice = |text: &str| {
                // Nothing takes the place of a copy that was asked for.
                if own_file {
                    return;
                }
                let _ = send.try_send(Event::Snapshot(Box::new(Snapshot {
                    notice: text.into(),
                    ..Default::default()
                })));
            };
            // A completed download plays from disk, without the network.
            let (prepared, source, mut subtitle_files) =
                prepare(&store, saving, source, &subtitle_cache, &notice);
            if own_file && !prepared.offline {
                let _ = send.send_blocking(Event::Ended(Err(COPY_GONE.into())));
                return;
            }
            let rules = settings.with_rule(&prepared.rule.clone().unwrap_or_default());
            options.audio_languages =
                audio_tags(&rules, prepared.context.original_language.as_deref());
            // A source measured moments ago was chosen knowing its rate.
            let runtime = prepared.runtime.filter(|_| !prepared.measured);
            let mut prepared = Some(prepared);
            let mut watch = None;
            let mut late = None;
            let opened = match source {
                Source::File(path) => {
                    let origin = Origin::File(path);
                    sources::open_origin(&origin, &config, &device, limit, &keep, &opening)
                        .map(|source| (source, origin))
                }
                Source::Torrent { info_hash, file } => {
                    notice("Connecting to people who share it, and checking what is saved");
                    // Two engines never fill the same cache entry.
                    alone.wait();
                    let hash = info_hash.clone();
                    store
                        .run_blocking(move |r| r.metainfo(&hash))
                        .map_err(|e| format!("{e:#}"))
                        .and_then(|metainfo| {
                            if let Some(prepared) = prepared.as_mut() {
                                prepared.release = release(&metainfo, file);
                            }
                            // The engine that chose it moments ago goes on
                            // with it. Any other one it left stops here.
                            let running = sources::take_over(&config.folder(), &info_hash);
                            let opened = torrents::open_on(
                                running, &metainfo, file, &config, &device, limit, &opening,
                            )?;
                            subtitle_files.extend(opened.subtitles);
                            late = opened.late;
                            // A source nobody sends, or sends too slowly to
                            // play, ends here so another can be found.
                            watch = Some(sources::watch_start(
                                opened.transfer,
                                opened.interrupt,
                                runtime,
                                device.download_bps(),
                                watch_held,
                            ));
                            options.read_ahead = true;
                            // Switch targets and rollbacks share this engine.
                            *keep.lock().unwrap() = Some((Arc::new(opened.engine), opened.cache));
                            let origin = Origin::Torrent {
                                info_hash,
                                metainfo: Arc::new(metainfo),
                                file,
                            };
                            Ok((opened.source, origin))
                        })
                }
                Source::Trailer(_) => unreachable!("played above"),
            };
            let result = opened.and_then(|(source, origin)| {
                // Subtitle files of the release that had not arrived are
                // read on while it plays, and listed as each comes.
                let reading = late.take().map(|late| read_late(late, late_requests));
                if let Some(mut prepared) = prepared.take() {
                    prepared.externals = subtitle_files.len();
                    prepared.late = reading.as_ref().map(|r| r.pending.clone());
                    let _ = send.send_blocking(Event::Prepared(Box::new(prepared)));
                }
                options.subtitle_files = subtitle_files;
                // From here on the episode after it can be seen to.
                if let Some((profile, work)) = saving {
                    ahead = foreground
                        .take()
                        .map(|held| Ahead::new(held, profile, work, keep.clone()));
                }
                let _ = send.send_blocking(Event::Opened(origin));
                // SAFETY: The host surface belongs to `Shell`, which lives as long
                // as the window. Quitting waits for this session to end first.
                let ended = unsafe {
                    torflix_player::play(
                        source,
                        &options,
                        host,
                        receive,
                        switch_requests,
                        |state| {
                            if let Some(ahead) = &mut ahead {
                                ahead.observe(&state.place());
                            }
                            let _ = send.try_send(Event::Snapshot(Box::new(state)));
                        },
                    )
                };
                // Before the engine it reads from stops.
                if let Some(reading) = reading {
                    reading.stop();
                }
                ended
            });
            let gave_up = watch.and_then(sources::StartWatch::finish);
            // Stop every transfer, release the cache entries, then return
            // idle usage to the target. What was made ready of the next
            // episode stays.
            let ready = ahead.map(|ahead| ahead.stop(&store));
            sources::release(&keep);
            if let Some(ready) = ready {
                ready.settle(&store);
            }
            drop(foreground);
            let result = match (result, gave_up) {
                // Stopping while it opened is a stop, not a failure.
                (Err(_), _) if opening.is_cancelled() => Ok(End::Stopped),
                // The watch ended it: that is why, whatever the player made
                // of its interrupted read.
                (_, Some(why)) => Err(why),
                (result, None) => result,
            };
            // libmpv is destroyed by now and has left the host surface.
            let _ = send.send_blocking(Event::Ended(result));
        });
        let id = SESSIONS.fetch_add(1, Ordering::Relaxed);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let handled = this.update_in(cx, |shell, window, cx| {
                    shell.handle_from(id, event, window, cx)
                });
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
        self.session = Some(Session {
            id,
            actions,
            state: Snapshot::default(),
            card,
            title,
            saving: saving.map(|(profile, work)| Saving {
                profile,
                work,
                revision: None,
            }),
            watch: Watch::new(),
            tracks_chosen: false,
            cancel,
            space,
            switcher,
            captions: Captions::new(&self.settings),
            next: None,
            credits: Default::default(),
            marks: Default::default(),
            starved_at: None,
            opened: false,
            held,
            bars: Default::default(),
            covered: 0,
            trailer,
        });
        self.begun(window, cx);
        if let Some(updater) = &self.updater {
            updater.set_playing(true);
        }
        self.after_stop = AfterStop::Return;
        self.notice = SharedString::default();
        self.show_controls(window, cx);
        self.find_next(window, cx);
    }

    /// Start a session with no libmpv behind it: history is read as a real
    /// one reads it, and the test plays it with snapshots.
    #[cfg(test)]
    fn play_fake(
        &mut self,
        work: &Work,
        actions: mpsc::Sender<Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut session = Session::fake(work.id, &work.title, actions);
        session.state.muted = self.options().muted;
        session.trailer = work.trailer();
        if let (Some(id), Some(profile)) = (work.work, self.profile.as_ref().map(|p| p.id)) {
            let progress = self
                .store
                .run_blocking(move |r| r.start_playback(profile, id))
                .expect("history");
            session.saving = Some(Saving {
                profile,
                work: id,
                revision: Some(progress.revision),
            });
            session.state.time = Some(match self.from_start {
                true => 0.,
                false => progress.resume_at(),
            });
        }
        self.session = Some(session);
        self.begun(window, cx);
        self.after_stop = AfterStop::Return;
        self.notice = SharedString::default();
        self.show_controls(window, cx);
        self.find_next(window, cx);
    }

    /// Quit without the player, which did not end in time. How far it came is
    /// saved as at any end.
    pub(crate) fn leave_player(&mut self, cx: &mut Context<Self>) {
        let last = self
            .session
            .as_mut()
            .and_then(|s| s.watch.finish(End::Stopped))
            .and_then(|checkpoint| self.save(checkpoint, cx));
        // Whatever still comes from it is of a session that is over.
        let Some(session) = self.session.take() else {
            return;
        };
        log::warn!("The player did not end in time for quitting");
        session.cancel.cancel();
        // The store writes it before it closes.
        if let Some(saved) = last {
            saved.detach();
        }
        self.shutdown(cx);
    }

    /// Queue a checkpoint. The store applies writes in order, so the last one
    /// queued before closing is the last one saved.
    fn save(&self, checkpoint: Checkpoint, cx: &mut Context<Self>) -> Option<gpui::Task<()>> {
        let saving = self.session.as_ref()?.saving.as_ref()?;
        let (profile, work, revision) = (saving.profile, saving.work, saving.revision?);
        // Other devices hear of a pause or stop soon; steady playback waits
        // for the regular sync.
        let nudge = !matches!(
            checkpoint.reason,
            torflix_core::policy::watch::Reason::Interval
                | torflix_core::policy::watch::Reason::Seek
        );
        let reply = self
            .store
            .run(move |r| r.checkpoint(profile, work, revision, &checkpoint));
        if nudge {
            self.sync_command(crate::sync::Command::Nudge);
        }
        Some(cx.background_executor().spawn(async move {
            match reply.await {
                Ok(Applied::Saved) => {}
                Ok(Applied::Stale) => {
                    log::info!("Ignored a checkpoint from before an explicit mark")
                }
                Err(e) => log::error!("Cannot save progress: {e:#}"),
            }
        }))
    }

    /// Apply the profile's audio and subtitle preferences once the player
    /// lists the tracks.
    fn choose_tracks(&mut self, state: &Snapshot) {
        let Some(session) = &mut self.session else {
            return;
        };
        if session.tracks_chosen
            || session.captions.prepared.is_none()
            || !state.tracks.iter().any(|t| t.kind == TrackKind::Audio)
            || !session.captions.externals_listed(state)
        {
            return;
        }
        session.tracks_chosen = true;
        let tracks = &state.tracks;
        session.captions.externals = crate::ui::captions::external_subtitles(tracks);
        let prefs = &session.captions.prefs;
        let audio = choose_audio(tracks, prefs, session.captions.original());
        let current = tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio && t.selected)
            .map(|t| t.id);
        if let Some(id) = audio.filter(|id| Some(*id) != current) {
            let _ = session.actions.send(Action::Audio(id as i32));
        }
        // Auto subtitles follow audio changes from here on.
        session.captions.awaiting = audio.or(current);
        let subtitle = choose_subtitle(tracks, audio.or(current), prefs);
        let _ = session
            .actions
            .send(Action::Subtitles(subtitle.unwrap_or(0) as i32));
    }

    /// Apply an event from session `id`. Events from a session that has
    /// already ended are dropped.
    pub(crate) fn handle_from(
        &mut self,
        id: u64,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.as_ref().map(|s| s.id) != Some(id) {
            log::debug!("Ignored an event from an ended session");
            return;
        }
        self.handle(event, window, cx);
    }

    /// Stop before the cache's volume runs out of room. Stopping also ends
    /// the transfers, and the position is saved as on any stop.
    fn guard_space(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        if session.space.as_mut().is_some_and(SpaceGuard::fell) {
            let floor = session.space.as_ref().map_or(0, |s| s.floor);
            log::warn!("Stopped: free space fell below the floor");
            self.send(Action::Quit);
            self.notice = format!(
                "Stopped: the cache drive has less than {:.1} GB free. Free some space or lower \
                 the floor in Settings, then play it again.",
                floor as f64 / 1e9
            )
            .into();
        }
    }

    pub(crate) fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Started { revision } => {
                if let Some(saving) = self.session.as_mut().and_then(|s| s.saving.as_mut()) {
                    saving.revision = Some(revision);
                }
            }
            Event::Prepared(prepared) => {
                if let Some(notice) = prepared.notice.clone() {
                    self.notice = notice.into();
                }
                // A download plays from its own drive, not the cache's.
                if prepared.offline
                    && let Some(session) = self.session.as_mut()
                {
                    session.space = None;
                }
                self.prepared(*prepared);
            }
            Event::Opened(origin) => {
                if let Some(session) = self.session.as_mut() {
                    session.switcher.origin = Some(origin);
                }
            }
            Event::Snapshot(state) => {
                let state = *state;
                #[cfg(target_os = "macos")]
                let state = Snapshot {
                    display: self
                        .video
                        .as_ref()
                        .ok()
                        .and_then(|host| host.display())
                        .unwrap_or_else(|| {
                            if state.time.is_some() {
                                // Playing, but not into the host view.
                                "Video is not embedded: this libmpv ignores wid. \
                                 Build it with tools/mpv-macos/build.sh."
                                    .into()
                            } else {
                                "Metal output unknown".into()
                            }
                        }),
                    ..state
                };
                if self.quit_after_play {
                    // Timed probe runs read these from stdout.
                    println!(
                        "{:.1} | {} | {} | {} | {} | {} | {:?} {} | {} | {}",
                        self.started.elapsed().as_secs_f64(),
                        state.position,
                        state.transfer,
                        state.source,
                        state.renderer,
                        state.timing,
                        state.framing,
                        state.notice,
                        state.mapping,
                        state.display.replace('\n', "  ")
                    );
                }
                let Some(card) = self.session.as_ref().map(|s| s.card) else {
                    return;
                };
                // Live progress on the card, even while Home is showing.
                if let Some(work) = self.card_mut(card) {
                    if let Some(time) = state.time {
                        work.played = time;
                    }
                    if state.duration.is_some() {
                        work.duration = state.duration;
                    }
                }
                if pictured(&state) && self.session.as_ref().is_some_and(|s| !s.opened) {
                    let waited = self.opening_wait(cx) * 1000.;
                    log::info!("First picture {waited:.0} ms after Play");
                    // The opening card is gone from the next frame, and that
                    // one was presented by the time another is drawn.
                    let from = std::time::Instant::now();
                    window.on_next_frame(move |window, _| {
                        window.on_next_frame(move |_, _| {
                            let shown = waited + from.elapsed().as_secs_f64() * 1000.;
                            log::info!("Picture uncovered {shown:.0} ms after Play");
                        })
                    });
                }
                self.choose_tracks(&state);
                // First, so the captions are kept for the file that plays now.
                self.follow_switch(&state, window, cx);
                self.follow_captions(&state, cx);
                self.guard_space();
                let choosing = self.panel == Some(crate::ui::controls::Panel::Sources);
                let session = self.session.as_mut().expect("checked above");
                let checkpoint = state.time.and_then(|time| {
                    session.watch.observe(Sample {
                        clock: state.clock,
                        time,
                        duration: state.duration,
                        paused: state.paused,
                    })
                });
                session.opened |= pictured(&state);
                // A pause neither starts nor ends a wait for data: the way out
                // of a source that stopped stays while the viewer thinks.
                session.starved_at = if !session.opened || !state.starving || state.time.is_none() {
                    None
                } else if state.paused {
                    session.starved_at
                } else {
                    session.starved_at.or(Some(state.clock))
                };
                // Its other sources, for the way out of a source that has
                // stopped sending. Before the first frame the press counts.
                let before = session.stuck();
                session.held.store(
                    state.paused || session.switcher.pending.is_some() || choosing,
                    Ordering::Release,
                );
                session.state = state;
                if session.stuck() && !before {
                    self.load_sources(window, cx);
                }
                if let Some(checkpoint) = checkpoint
                    && let Some(task) = self.save(checkpoint, cx)
                {
                    task.detach();
                }
                self.look_up_marks(cx);
                self.follow_intro();
                self.follow_credits(cx);
                self.sync_media();
            }
            Event::Ended(result) => {
                // Stopped during the credits to go on: this one was seen.
                let moved_on = self.session.as_ref().is_some_and(|s| s.credits.moved_on);
                let result = match result {
                    Ok(End::Stopped) if moved_on => Ok(End::Natural),
                    other => other,
                };
                let end = match &result {
                    Ok(end) => *end,
                    Err(_) => End::Stopped,
                };
                // An episode that ran out under its credits card goes on.
                let goes_on = end == End::Natural && self.continues_after_end();
                let last = self
                    .session
                    .as_mut()
                    .and_then(|s| s.watch.finish(end))
                    .and_then(|checkpoint| self.save(checkpoint, cx));
                let Some(session) = self.session.take() else {
                    return;
                };
                if let Some(updater) = &self.updater {
                    updater.set_playing(false);
                }
                // A panel was opened over this title, not over the next one.
                self.panel = None;
                self.chrome.panel_was = None;
                // A switch target still opening stops, and releases the engine.
                session.switcher.cancel.cancel();
                if let Some(pending) = &session.switcher.pending {
                    pending.cancel.cancel();
                }
                if let Err(error) = &result {
                    log::warn!("Playback failed: {error}");
                    if self.quit_after_play {
                        // Report failure to scripts, as the earlier probes did.
                        std::process::exit(1);
                    }
                    // A file is found again, a torrent replaced, both from
                    // Correct (E).
                }
                let after = if self.quitting || self.quit_after_play {
                    AfterStop::Quit
                } else {
                    std::mem::replace(&mut self.after_stop, AfterStop::Return)
                };
                // A failure is told where it happened, not skipped past.
                let onward = |after: AfterStop| {
                    matches!(after, AfterStop::Next | AfterStop::Again | AfterStop::Other)
                };
                let after = if after == AfterStop::Next && result.is_err() {
                    AfterStop::Return
                } else if after == AfterStop::Return && goes_on && result.is_ok() {
                    AfterStop::Next
                } else {
                    after
                };
                // Seen to its end without going on by itself: the next one is
                // offered here, on the screen this one was watched on.
                self.next_asks = session
                    .saving
                    .as_ref()
                    .filter(|_| {
                        after == AfterStop::Return
                            && matches!(result, Ok(End::Natural))
                            && window.is_fullscreen()
                            && self.page == Page::Player
                            && session.next.is_some()
                    })
                    .map(|s| (s.profile, s.work));
                let asks = self.next_asks.is_some();
                // Leave fullscreen and hand focus back to the card. The next
                // episode keeps the screen this one was watched on.
                // One that quits is out of sight, and stays so.
                if window.is_fullscreen() && !onward(after) && !asks && !self.quitting {
                    window.toggle_fullscreen();
                }
                // Where the viewer left the volume is where the next title
                // starts.
                if let Some(volume) = session.state.volume
                    && volume != self.settings.volume
                {
                    self.change_profile(move |s| s.volume = volume, window, cx);
                }
                // Played on activation and never showed a frame: the title
                // page tries the best release instead. A length alone is
                // only an open file, not a picture.
                let unplayed = !session.opened;
                // The next episode is found from this one's history.
                let stopped_saving = session.saving.is_some();
                // Settings or the profile picker stay open if the viewer is there.
                // Otherwise playback returns to the page it started from.
                let was_playing = self.page == Page::Player;
                // Going on to the next episode: the player stays, saying so,
                // until it opens. Anything else returns to the page it was
                // started from.
                let other = after == AfterStop::Other;
                self.handoff = asks || onward(after) && (stopped_saving || other);
                // What plays on from here is as quiet as this was.
                self.muted = (asks || onward(after)) && session.state.muted;
                if self.handoff && !other {
                    self.ask(window, cx);
                }
                self.holding = match after {
                    AfterStop::Again => Some(session.title.clone()),
                    AfterStop::Other => self.play_after.as_ref().map(|(w, _)| w.title.clone()),
                    _ => None,
                };
                self.next_up = session
                    .next
                    .clone()
                    .filter(|_| asks || after == AfterStop::Next);
                self.discover.in_player = None;
                self.sync_media();
                if was_playing && !self.handoff {
                    self.page = self.previous();
                }
                // An episode finished from a page with no place for the next
                // one's offer (Settings, say) returns Home, where it is
                // offered.
                if was_playing
                    && !asks
                    && after == AfterStop::Return
                    && matches!(result, Ok(End::Natural))
                    && session.next.is_some()
                    && !self.page.takes_offer()
                {
                    self.navigate(Page::Home);
                }
                // The offline copy was asked for, and is gone: Downloads says
                // so and finds it. Streaming instead is another choice.
                let gone = self
                    .copy_asked
                    .filter(|_| matches!(&result, Err(e) if e == COPY_GONE));
                if let (Err(error), Some(key)) = (&result, &session.trailer) {
                    self.trailer_failed(key, error, cx);
                } else if let Err(error) = &result
                    && gone.is_none()
                {
                    // Told in the words of the page it lands on: Enter and E
                    // act on Home's selected card, Play and the sources on a
                    // title's page.
                    let local = matches!(
                        self.card(session.card).and_then(|c| c.source),
                        Some(crate::ui::library::Source::File(_))
                    );
                    // Try again, and another source or the file's new place,
                    // sit beside it as buttons; a title's page lists sources.
                    let remedy = match (self.page, local) {
                        (Page::Title, false) => " Or pick another source on this page.",
                        _ => "",
                    };
                    // Its first clause names what failed; the rest is for Details.
                    let plain = sources::plain(error);
                    let said = plain
                        .split(": ")
                        .next()
                        .unwrap_or(&plain)
                        .trim_end_matches('.');
                    self.notice = format!("Playback failed: {said}.{remedy}").into();
                    self.failure = Some(crate::ui::home::Failure {
                        notice: self.notice.clone(),
                        retry: match self.copy_played {
                            Some(download) => crate::ui::home::Retry::Download(download),
                            None => crate::ui::home::Retry::Play(session.card),
                        },
                        detail: error.to_string(),
                        open: false,
                    });
                }
                if after == AfterStop::Return
                    && was_playing
                    && self.page == Page::Home
                    && let Some((shelf, item)) = self.find(session.card)
                {
                    self.select(shelf, item, window, cx);
                } else if was_playing {
                    self.restore_focus(window, cx);
                    if session.trailer.is_some() && self.page == Page::Title {
                        self.trailer_ended(window, cx);
                    }
                }
                let card = session.card;
                // Home was in front already: it stays as it is.
                let shown = was_playing.then_some(card);
                if let Some(id) = gone {
                    self.copy_gone(id, window, cx);
                } else if let Err(error) = &result
                    && (unplayed || sources::gave_up(error))
                    && after == AfterStop::Return
                    && session.trailer.is_none()
                    // A download's own file: its title's source is well.
                    && self.copy_played.is_none()
                {
                    // The title page takes it from here: where it played
                    // from, or opened for it when it played from Home.
                    if !self.saved_source_failed(card, error, window, cx) && sources::gave_up(error)
                    {
                        self.replace_source(card, error, window, cx);
                    }
                }
                if self.discover.direct == Some(card) {
                    // It played: a later failure is not a failed start.
                    self.discover.direct = None;
                }
                // A title that played to its end offers what comes next.
                let finished = match (&result, &session.saving) {
                    (Ok(End::Natural), Some(saving)) => Some(saving.work),
                    _ => None,
                };
                let stopped = session.saving.as_ref().map(|s| (s.profile, s.work));
                let last_of_it = session.next.is_none();
                // The viewer chose to watch the credits: the next episode
                // is offered at the end, not counted down to.
                let stayed = session.credits.dismissed;
                let trailer = session.trailer.is_some();
                let opening = self.openings;
                let visit = self.discover.open_epoch;
                cx.spawn_in(window, async move |this, cx| {
                    if let Some(saved) = last {
                        saved.await;
                    }
                    // The next episode may have moved on.
                    if !trailer {
                        let _ = this.update(cx, |shell, _| {
                            shell.background(crate::background::Command::Reconcile)
                        });
                    }
                    let _ = this.update_in(cx, |shell, window, cx| match after {
                        AfterStop::Quit => shell.shutdown(cx),
                        AfterStop::Switch(profile) => shell.switch_profile(profile, window, cx),
                        AfterStop::Next => {
                            shell.refresh(shown, window, cx);
                            if finished.is_some() {
                                // A finished title seeds suggestions.
                                shell.refresh_suggestions(window, cx);
                            }
                            match stopped {
                                Some((profile, work)) => {
                                    shell.play_following(profile, work, opening, window, cx)
                                }
                                None if window.is_fullscreen() => window.toggle_fullscreen(),
                                None => {}
                            }
                        }
                        AfterStop::Again => shell.play_again(card, opening, window, cx),
                        AfterStop::Other => {
                            shell.refresh(None, window, cx);
                            shell.play_other(window, cx);
                        }
                        AfterStop::Return => {
                            // Unless something else was asked for since.
                            let still = shell.openings == opening;
                            shell.refresh(shown.filter(|_| still), window, cx);
                            // A title page shows the episodes just watched.
                            if shell.page == Page::Title {
                                shell.load_following(cx);
                            }
                            // Activity says how many are left.
                            if shell.page == Page::Activity {
                                shell.reload_activity(false, cx);
                            }
                            if let Some(work) = finished {
                                if !asks {
                                    shell.offer_next(work, stayed, opening, visit, window, cx);
                                }
                                if last_of_it {
                                    shell.ask_rating(work, window, cx);
                                }
                                // A finished title seeds suggestions.
                                shell.refresh_suggestions(window, cx);
                            }
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub fn send(&self, action: Action) {
        if let Some(session) = &self.session {
            if action == Action::Quit {
                // The player may still be opening, with nothing reading actions.
                session.cancel.cancel();
            }
            let _ = session.actions.send(action);
        }
    }
}

/// The torrent file's name, to match subtitles made for this release.
fn release(metainfo: &[u8], file: usize) -> Option<String> {
    let parsed = torflix_providers::metainfo::Metainfo::parse(metainfo).ok()?;
    let (path, _) = parsed.files.get(file)?;
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    Some(name.to_owned())
}

/// How a play of a download's own file ends when the file is gone.
pub(crate) const COPY_GONE: &str = "the downloaded copy is not where it was";

/// Read what the library knows about the work: its catalog entry, this
/// series' rule, subtitles kept for it and a completed download, which
/// then plays instead of the torrent. Returns the source to open and the
/// subtitle files to hand the player.
pub(crate) fn prepare(
    store: &Store,
    saving: Option<(ProfileId, WorkId)>,
    source: Source,
    subtitle_cache: &std::path::Path,
    notice: &dyn Fn(&str),
) -> (Prepared, Source, Vec<PathBuf>) {
    let mut prepared = Prepared {
        media: match &source {
            Source::File(path) => subtitles::media_key(None, 0, Some(path)),
            Source::Torrent { info_hash, file } => {
                subtitles::media_key(Some(info_hash), *file, None)
            }
            Source::Trailer(_) => String::new(),
        },
        release: match &source {
            Source::File(path) => path.file_name().map(|n| n.to_string_lossy().into_owned()),
            Source::Torrent { .. } | Source::Trailer(_) => None,
        },
        ..Default::default()
    };
    let Some((profile, work)) = saving else {
        return (prepared, source, Vec::new());
    };
    let media = prepared.media.clone();
    let torrent = match &source {
        Source::Torrent { info_hash, file } => Some((info_hash.clone(), *file)),
        Source::File(_) | Source::Trailer(_) => None,
    };
    let library = store.run_blocking(move |r| {
        let context = r.work_context(work)?;
        let playing = match &torrent {
            Some((hash, file)) => r
                .sources(work)?
                .into_iter()
                .find(|s| s.info_hash == *hash && s.file == *file),
            None => None,
        };
        let rule = match (context.series, context.catalog_id) {
            (true, Some(series)) => r.track_rule(profile, series)?,
            _ => None,
        };
        let delays = r.subtitle_delays(&media)?;
        let matches = r.subtitle_matches(work)?;
        // Of the very file asked for, else of the one its title plays now.
        let own = match &torrent {
            Some((hash, file)) => r.download_of(hash, *file)?,
            None => None,
        };
        let download = match own.filter(|d| d.state == State::Complete) {
            Some(own) => Some(own),
            None => r.download_for_work(work)?,
        };
        Ok((context, rule, delays, matches, download, playing))
    });
    let (context, rule, delays, matches, download, playing) = match library {
        Ok(found) => found,
        Err(e) => {
            log::warn!("Cannot read subtitles and downloads for this title: {e:#}");
            return (prepared, source, Vec::new());
        }
    };
    // What this source's own length was found to be, else the catalog's,
    // else a usual one.
    prepared.runtime = playing
        .as_ref()
        .and_then(|s| s.duration_ms)
        .map(|ms| ms / 1000)
        .or(context.runtime.map(|minutes| u64::from(minutes) * 60))
        .filter(|seconds| *seconds > 0)
        .or(context.catalog_id.map(|_| match context.series {
            true => sources::EPISODE_SECONDS,
            false => sources::FILM_SECONDS,
        }));
    prepared.measured = playing
        .and_then(|s| s.verified_ms)
        .is_some_and(|at| torflix_store::now_ms() - at < MEASURED_MS);
    prepared.context = context;
    prepared.rule = rule;
    prepared.delays = delays;
    let mut files = Vec::new();
    let mut source = source;
    let mut kept_names = Vec::new();
    if let Some(download) = download.filter(|d| d.state == State::Complete) {
        let video = download.video();
        let intact =
            std::fs::metadata(&video).is_ok_and(|m| m.is_file() && m.len() == download.size);
        if intact {
            log::info!("Playing the downloaded copy");
            prepared.offline = true;
            prepared.release = Some(download.file_name.clone());
            // The file that plays, even if the card's source is stale.
            let media = subtitles::media_key(Some(&download.info_hash), download.file, None);
            if media != prepared.media {
                let key = media.clone();
                prepared.delays = store
                    .run_blocking(move |r| r.subtitle_delays(&key))
                    .unwrap_or_default();
                prepared.media = media;
            }
            for file in download.files.iter().filter(|f| f.kind == "subtitle") {
                let path = download.dir().join(&file.name);
                if path.is_file() {
                    files.push(path);
                    kept_names.push(file.name.clone());
                }
            }
            source = Source::File(video);
        } else {
            log::warn!("A completed download is missing its files");
            let id = download.id;
            let _ = store.run_blocking(move |r| {
                r.set_download_state(id, State::Missing, Some(crate::downloads::GONE))
            });
            prepared.notice =
                Some("The downloaded copy is missing, so this streams. Check Downloads.".into());
            notice("The downloaded copy is missing: streaming instead");
        }
    }
    // Subtitles kept for the work that the download does not already hold.
    let fresh: Vec<_> = matches
        .into_iter()
        .filter(|m| !kept_names.contains(&subtitles::tagged_name(&m.name, &m.language)))
        .collect();
    files.extend(subtitles::write_matches(subtitle_cache, work.0, &fresh));
    (prepared, source, files)
}
