//! The episode after the one that plays, made ready while it plays. The
//! playback thread says how far the episode is and how much of it is
//! buffered. Once enough of it is behind the viewer, planning looks for a
//! source of the next one (see `follow`), and its opening is prepared
//! whenever the player is well ahead of the picture (see `prepare`). The
//! playing episode comes first: the moment its buffer runs short, or
//! something else needs the line, that preparation stops.
//!
//! What plays has an engine of its own running, and a season pack may hold
//! both episodes. The next one is therefore read through that same engine:
//! two engines never write one cache entry, and the viewer's download limit
//! holds for both together.

use std::sync::Arc;
use std::time::{Duration, Instant};

use torflix_core::policy::ahead::{Sitting, Spare};
use torflix_core::policy::follow::{Number, available_from, episode_after, find};
use torflix_core::policy::jobs::Job;
use torflix_core::policy::watch::COMPLETE_AT;
use torflix_core::{ProfileId, WorkId, WorkKind};
use torflix_player::Snapshot;
use torflix_store::{CatalogLink, Repo, now_ms};
use torflix_torrent::{Cache, Engine, Entry};

use super::{Command, Foreground, Shared, YIELD_WAIT};
use crate::sources::Keep;

/// What was made ready stays in the cache this long after the episode
/// before it stopped, whatever the cache trims: the next one's countdown and
/// its start take seconds.
const HOLD: Duration = Duration::from_secs(120);

/// The next episode's preparation rests this long after the episode before
/// it stopped. Meanwhile it begins to play, or planning finds that nobody
/// wants it any more: without a rest it would go on in between.
const REST_MS: i64 = 10_000;

/// An episode that plays, once it is time to see to the one after it.
#[derive(Clone)]
pub(super) struct Watching {
    pub profile: ProfileId,
    /// What plays.
    pub work: WorkId,
    /// The engine it plays from. Empty while it plays from a file.
    keep: Keep,
    /// The player is well ahead of the picture.
    pub spare: bool,
    /// The next one's preparation, once planned.
    pub job: Option<Job>,
    /// The search for its source, once planned.
    pub search: Option<Job>,
    /// Planned for the first time: what waits for a later try is tried now.
    pub first: bool,
}

/// The episode after the one that plays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Upcoming {
    pub profile: ProfileId,
    pub catalog: i64,
    pub number: Number,
    /// What plays now.
    pub playing: WorkId,
}

/// The engine and the cache of what plays, to read the next episode with.
#[derive(Clone)]
pub(super) struct Playing {
    pub engine: Arc<Engine>,
    pub cache: Cache,
}

impl Watching {
    /// Which episode comes after it: the one the Up next card names. None
    /// for a film, after the last episode and before the next one airs.
    pub fn upcoming(&self, r: &Repo, now: i64) -> anyhow::Result<Option<Upcoming>> {
        let Some(link) = r.work_link(self.work)? else {
            return Ok(None);
        };
        let (Some(number), Some(catalog)) = (link.episode, r.catalog(link.id)?) else {
            return Ok(None);
        };
        let Some(number) = episode_after(&catalog.episodes, number) else {
            return Ok(None);
        };
        let upcoming = Upcoming {
            profile: self.profile,
            catalog: catalog.id,
            number,
            playing: self.work,
        };
        let aired = find(&catalog.episodes, number)
            .and_then(available_from)
            .is_some_and(|at| at <= now);
        // One that is here plays, whatever is known of when it aired.
        Ok((aired || r.work_for(&upcoming.link())?.is_some()).then_some(upcoming))
    }

    pub fn playing(&self) -> Option<Playing> {
        let keep = self.keep.lock().unwrap();
        keep.as_ref().map(|(engine, cache)| Playing {
            engine: engine.clone(),
            cache: cache.clone(),
        })
    }
}

/// Keeps a prepared start in the cache for a moment.
pub(super) struct Held {
    pub entry: Entry,
    pub cache: Cache,
    pub until: Instant,
}

/// The playback thread's side: what it tells of the episode it plays.
/// Dropping it leaves the next episode to following again.
pub struct Ahead {
    foreground: Foreground,
    watching: Watching,
    sitting: Sitting,
    spare: Spare,
    begun: bool,
    /// It plays from a file, and needs no line.
    from_file: bool,
    /// The viewer is at its end.
    over: bool,
}

impl Ahead {
    /// `work` plays for `profile` from the engine in `keep`, while
    /// `foreground` holds the transfers for it.
    pub fn new(foreground: Foreground, profile: ProfileId, work: WorkId, keep: Keep) -> Self {
        Self {
            foreground,
            watching: Watching {
                profile,
                work,
                keep,
                spare: false,
                job: None,
                search: None,
                first: true,
            },
            sitting: Sitting::default(),
            spare: Spare::default(),
            begun: false,
            from_file: false,
            over: false,
        }
    }

    /// The player reported where it is, about twice a second.
    pub fn observe(&mut self, state: &Snapshot) {
        // Before its first picture it may still be on its way to where the
        // viewer left it.
        let place = state.time.zip(state.duration).filter(|_| state.presented);
        if let Some((time, all)) = place {
            self.over = all > 0. && time / all >= COMPLETE_AT;
        }
        if !self.begun && place.is_some_and(|(time, all)| self.sitting.observe(time, all)) {
            self.begun = true;
            self.foreground.shared.gate.lock().unwrap().watching = Some(self.watching.clone());
            self.tell(Command::Reconcile);
        }
        if !self.begun {
            return;
        }
        // Taken while an engine is made, for a source the viewer switches to:
        // this one plays on, and the player must not wait for that.
        if let Ok(keep) = self.watching.keep.try_lock() {
            self.from_file = keep.is_none();
        }
        let spare = match place {
            Some(_) if self.from_file => true,
            Some((time, all)) if !state.starving => {
                let ahead = state.buffered.map_or(0., |to| to - time);
                self.spare.observe(ahead, all - time, state.buffer_full)
            }
            _ => {
                self.spare.lost();
                false
            }
        };
        if spare == self.watching.spare {
            return;
        }
        self.watching.spare = spare;
        let mut gate = self.foreground.shared.gate.lock().unwrap();
        if let Some(watching) = &mut gate.watching {
            watching.spare = spare;
        }
        if !spare && let Some(transfer) = &gate.transfer {
            transfer.cancel();
        }
        drop(gate);
        if spare {
            self.tell(Command::Wake);
        }
    }

    fn tell(&self, command: Command) {
        let _ = self.foreground.commands.send(command);
    }

    /// Playback is over, and its engine about to stop: nothing uses it any
    /// more when this returns. What was made ready of the next episode is
    /// kept from the trim that follows, and given back for [`Ready::settle`].
    /// An episode that is over makes room before anything that is prepared.
    pub fn stop(self, store: &torflix_store::Store) -> Ready {
        let shared = self.foreground.shared.clone();
        let mut gate = shared.gate.lock().unwrap();
        let (job, search) = match gate.watching.take() {
            Some(watching) => (watching.job, watching.search),
            None => (None, None),
        };
        // The search for the next one is not wanted from here either: the
        // page that opens it looks by itself.
        self.tell(Command::Passed(search));
        if let Some(transfer) = &gate.transfer {
            transfer.cancel();
        }
        let until = Instant::now() + YIELD_WAIT;
        while gate.transfer.is_some() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                log::warn!("The next episode's preparation did not stop in time");
                break;
            }
            gate = shared.changed.wait_timeout(gate, left).unwrap().0;
        }
        let stopped = gate.transfer.is_none();
        drop(gate);
        let over = self.over.then_some(self.watching.work);
        let playing = self.watching.playing();
        if let Some(Playing { cache, .. }) = &playing {
            super::prepare::rank(store, cache.root(), over);
        }
        let held = match (&job, playing) {
            (Some(Job::Prepare { info_hash, .. }), Some(playing)) if stopped => {
                let entry = Cache::hold(playing.cache.root(), info_hash);
                entry.map(|entry| (entry, playing.cache))
            }
            _ => None,
        };
        Ready {
            shared,
            commands: self.foreground.commands.clone(),
            work: self.watching.work,
            over: self.over,
            job,
            held,
            _foreground: self.foreground,
        }
    }
}

/// What was made ready of the next episode, once this one stopped.
pub struct Ready {
    shared: Arc<Shared>,
    commands: std::sync::mpsc::Sender<Command>,
    /// What played, and whether to its end.
    work: WorkId,
    over: bool,
    /// The next one's preparation, and what it has in the cache.
    job: Option<Job>,
    held: Option<(Entry, Cache)>,
    _foreground: Foreground,
}

impl Ready {
    /// The engine that played has stopped. Let the next episode's start stay
    /// a moment for it to begin, and the transfers go.
    pub fn settle(self, store: &torflix_store::Store) {
        let Some(job) = self.job else {
            return;
        };
        let rests = store.run_blocking({
            let job = job.clone();
            move |r| r.yield_job(&job, now_ms() + REST_MS, None)
        });
        if let Err(e) = rests {
            log::warn!("Cannot put a preparation off: {e:#}");
        }
        let (Job::Prepare { info_hash, file }, Some((entry, cache))) = (job, self.held) else {
            return;
        };
        // A season pack is one cache entry. With the episode that was just
        // watched in it, it can be far over the target, and it would grow
        // by one with each episode: only the next one and what else is
        // prepared of it is kept.
        let (work, over) = (self.work, self.over);
        let pack = store.run_blocking({
            let info_hash = info_hash.clone();
            move |r| {
                let played = r.work(work)?.map(|w| w.kind);
                if !matches!(played, Some(WorkKind::Torrent { info_hash: of, .. })
                    if of.eq_ignore_ascii_case(&info_hash))
                {
                    return Ok(None);
                }
                let kept = r.plans()?.into_iter().filter(|plan| {
                    plan.info_hash == info_hash
                        && plan.rank.is_some()
                        && !(over && plan.work == work)
                });
                let kept: Vec<usize> = kept.map(|plan| plan.file).collect();
                Ok(Some((r.metainfo(&info_hash)?, kept)))
            }
        });
        if let Ok(Some((metainfo, mut kept))) = pack
            && entry.size().is_ok_and(|size| size > cache.target())
        {
            kept.push(file);
            let kept: Vec<_> = kept.into_iter().map(|f| (f, vec![(0, u64::MAX)])).collect();
            if let Err(e) = torflix_torrent::keep_only_parts(entry.path(), &metainfo, &kept) {
                log::warn!("Cannot drop a watched episode from the cache: {e:#}");
            }
        }
        *self.shared.held.lock().unwrap() = Some(Held {
            entry,
            cache,
            until: Instant::now() + HOLD,
        });
        let _ = self.commands.send(Command::Wake);
    }
}

impl Shared {
    /// Let go of a start that nobody played in time, and trim what it kept.
    pub(super) fn release_held(&self, commands: &std::sync::mpsc::Sender<Command>) {
        let mut held = self.held.lock().unwrap();
        let over = held.take_if(|held| Instant::now() >= held.until);
        drop(held);
        if let Some(Held { entry, cache, .. }) = over {
            let commands = commands.clone();
            std::thread::spawn(move || {
                drop(entry);
                if let Err(e) = cache.trim() {
                    log::warn!("Cache trim failed: {e}");
                }
                // The trim may have taken prepared starts.
                let _ = commands.send(Command::Recheck);
            });
        }
    }
}

/// The link of the next episode.
impl Upcoming {
    pub fn link(&self) -> CatalogLink {
        CatalogLink {
            id: self.catalog,
            episode: Some(self.number),
        }
    }
}
