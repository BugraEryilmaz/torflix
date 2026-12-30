//! Downloads to the phone: one after the other, from the computer when it
//! answers and by the phone itself otherwise.

use std::sync::Arc;
use std::time::{Duration, Instant};

use torflix_app::downloads::{self, Holding, Stopped, copy_said, doing, plain_error};
use torflix_app::films::{Finder, What};
use torflix_app::{series, words};
use torflix_core::policy::download::{Removal, State};
use torflix_core::{ProfileId, WorkId};
use torflix_store::Download;
use torflix_torrent::{Cancel, Downloaded};

use crate::PhoneError;
use crate::cards::Target;
use crate::core::{Change, Inner, Torflix, lock};
use crate::{Result, said};

/// Progress is told this often, and saved this often.
const REPORT: Duration = Duration::from_millis(500);
const SAVE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Queue {
    job: Option<Job>,
    live: Option<(i64, Downloaded)>,
}

struct Job {
    id: i64,
    cancel: Cancel,
    /// This phone torrents it.
    own: bool,
    /// Let go of it for this profile once it stopped.
    remove: Option<ProfileId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DownloadState {
    Queued,
    Running,
    Paused,
    Failed,
    Complete,
    Missing,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct DownloadRow {
    pub id: i64,
    pub title: String,
    /// "1080p · WEB-DL · 1.4 GB".
    pub detail: String,
    pub state: DownloadState,
    /// What it is doing, or why it stopped.
    pub status: String,
    pub trouble: bool,
    pub progress: f32,
    pub poster: Option<String>,
    pub target: Option<Target>,
}

/// Episodes or a film that wait for a source.
#[derive(Clone, Debug, uniffi::Record)]
pub struct WaitingRow {
    pub title: String,
    pub which: Option<String>,
    pub status: String,
    pub trouble: bool,
    pub poster: Option<String>,
    pub catalog: i64,
    pub season: u32,
    pub episodes: Vec<u32>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Downloads {
    pub rows: Vec<DownloadRow>,
    pub waiting: Vec<WaitingRow>,
    /// What they take of the phone.
    pub used: String,
    pub free: String,
}

fn row(
    d: &Download,
    live: Option<&Downloaded>,
    known: Option<&(torflix_store::CatalogLink, torflix_store::TitleRef)>,
) -> DownloadRow {
    let size = words::size(d.size);
    let done = live.map_or(d.done, |l| l.verified);
    let share = (done as f64 / d.size.max(1) as f64).clamp(0., 1.) as f32;
    let (state, status, trouble) = match d.state {
        State::Queued => (DownloadState::Queued, "Waits its turn".into(), false),
        State::Running => {
            let (status, trouble) = match live {
                Some(l) if l.status == "From the computer" => {
                    let rate = (l.rate * 8.) as u64;
                    let left = words::left(d.size.saturating_sub(done), rate);
                    let mut parts = vec![words::rate(rate)];
                    parts.extend(left);
                    parts.push("from your computer".into());
                    (parts.join(" · "), false)
                }
                Some(l) => doing(l.rate, d.size.saturating_sub(done), l.peers, &l.status),
                None => ("Starting".into(), false),
            };
            (DownloadState::Running, status, trouble)
        }
        State::Verifying => (DownloadState::Running, "Checking it".into(), false),
        State::Paused => (DownloadState::Paused, "Paused".into(), false),
        State::Failed => {
            let error = d.error.clone().unwrap_or_default();
            let said = plain_error(&error).unwrap_or(error);
            (DownloadState::Failed, said, true)
        }
        State::Complete => (DownloadState::Complete, "On this phone".into(), false),
        State::Missing => {
            let gone = "Its file is gone. Remove it, or download it again.";
            (DownloadState::Missing, gone.into(), true)
        }
    };
    let target = known.map(|(link, title)| {
        Target::of(&torflix_app::home::Open {
            title: title.clone(),
            catalog: Some(link.id),
            episode: link.episode,
        })
    });
    DownloadRow {
        id: d.id,
        title: d.title.clone(),
        detail: format!("{} · {size}", copy_said(d)),
        state,
        status,
        trouble,
        progress: if d.state == State::Complete {
            1.
        } else {
            share
        },
        poster: target.as_ref().and_then(|t| t.poster.clone()),
        target,
    }
}

#[uniffi::export]
impl Torflix {
    pub fn downloads(&self) -> Result<Downloads> {
        let profile = self.0.someone()?;
        let (all, titles, wanted, used) = self.0.read(move |r| {
            Ok((
                r.downloads()?,
                r.work_titles()?,
                series::wanted(r, profile)?,
                r.download_usage()?,
            ))
        })?;
        let device = self.0.device();
        let folder = downloads::root(&device);
        let free = torflix_torrent::free_space(&folder).unwrap_or(0);
        let allowed = self.0.may_transfer() || self.0.way.is_paired();
        let waits = match self.0.may_transfer() {
            true => None,
            false => self.computer().filter(|_| !self.is_alone()).map_or(
                Some("Waits until this phone may torrent, or uses a computer".into()),
                |c| (!c.answers).then(|| format!("Waits for {} to answer", c.name)),
            ),
        };
        let queue = lock(&self.0.queue);
        let mine = all.iter().filter(|d| d.kept_by(profile));
        Ok(Downloads {
            rows: mine
                .map(|d| {
                    let live = queue.live.as_ref().filter(|(id, _)| *id == d.id);
                    let known = d.work.and_then(|work| titles.get(&work));
                    let mut row = row(d, live.map(|(_, live)| live), known);
                    if let (DownloadState::Queued, Some(why)) = (row.state, &waits) {
                        row.status = why.clone();
                    }
                    row
                })
                .collect(),
            waiting: wanted
                .iter()
                .map(|w| {
                    let (status, trouble) = w.state(allowed, device.background_paused);
                    WaitingRow {
                        title: w.name(),
                        which: w.which(),
                        status,
                        trouble,
                        poster: w.title.poster.clone(),
                        catalog: w.catalog,
                        season: w.season,
                        episodes: w.episodes.clone(),
                    }
                })
                .collect(),
            used: words::size(used),
            free: words::size(free),
        })
    }

    /// Download a title of the library.
    pub fn download_work(&self, work: i64) -> Result<String> {
        let profile = self.0.someone()?;
        let root = downloads::root(&self.0.device());
        let started = self
            .0
            .read(move |r| r.start_download(profile, WorkId(work), &root))?;
        self.0.pump();
        self.0.changed(Change::Downloads);
        Ok(match started {
            (d, true) => format!("Downloading “{}”, {}.", d.title, words::size(d.size)),
            (d, false) => format!("“{}” is in Downloads already.", d.title),
        })
    }

    pub fn pause_download(&self, id: i64) -> Result<()> {
        if !self.0.stop_job(id, None) {
            self.0.set_download(id, State::Paused)?;
        }
        Ok(())
    }

    pub fn resume_download(&self, id: i64) -> Result<()> {
        self.0.set_download(id, State::Queued)?;
        self.0.pump();
        Ok(())
    }

    /// Remove a download and its files, unless another profile keeps it.
    pub fn remove_download(&self, id: i64) -> Result<()> {
        let profile = self.0.someone()?;
        if !self.0.stop_job(id, Some(profile)) {
            self.0.release(id, profile)?;
        }
        Ok(())
    }

    /// Stop looking for a source of these.
    pub fn stop_waiting(&self, waiting: WaitingRow) -> Result<()> {
        let profile = self.0.someone()?;
        self.0.read(move |r| {
            for episode in waiting.episodes {
                let number = (waiting.season, episode);
                r.forget_wanted(profile, waiting.catalog, number)?;
            }
            Ok(())
        })?;
        self.0.changed(Change::Downloads);
        Ok(())
    }
}

impl Inner {
    fn set_download(&self, id: i64, state: State) -> Result<()> {
        self.read(move |r| r.set_download_state(id, state, None))?;
        self.changed(Change::Downloads);
        Ok(())
    }

    pub fn release(&self, id: i64, profile: ProfileId) -> Result<()> {
        let released = self.read(move |r| r.release_download(id, profile, true))?;
        let deleted = match released.removal {
            Removal::DeleteFiles => downloads::delete_files(&released.download).map_err(said),
            _ => Ok(()),
        };
        self.changed(Change::Downloads);
        self.changed(Change::Library);
        deleted
    }

    /// Stop the running download if it is this one.
    pub fn stop_job(&self, id: i64, remove: Option<ProfileId>) -> bool {
        let mut queue = lock(&self.queue);
        let Some(job) = queue.job.as_mut().filter(|job| job.id == id) else {
            return false;
        };
        job.remove = remove;
        job.cancel.cancel();
        true
    }

    /// The app ends: a running download goes on the next time.
    pub fn stop_downloads(&self) {
        if let Some(job) = &lock(&self.queue).job {
            job.cancel.cancel();
        }
    }

    /// This phone may not torrent any more.
    pub fn stop_own_download(&self) {
        if let Some(job) = lock(&self.queue).job.as_ref().filter(|job| job.own) {
            job.cancel.cancel();
        }
    }

    /// Start the oldest queued download if none runs. Does not block.
    pub fn pump(self: &Arc<Self>) {
        // Nothing may bring it yet.
        if !self.may_transfer() && !self.way.is_paired() {
            return;
        }
        {
            let mut queue = lock(&self.queue);
            if queue.job.is_some() {
                return;
            }
            // Holds the place of the job that is looked for below.
            queue.job = Some(Job {
                id: 0,
                cancel: Cancel::new(),
                own: false,
                remove: None,
            });
        }
        let inner = self.clone();
        std::thread::spawn(move || {
            while let Some(next) = inner.next_download() {
                let cancel = Cancel::new();
                {
                    let mut queue = lock(&inner.queue);
                    queue.job = Some(Job {
                        id: next.id,
                        cancel: cancel.clone(),
                        own: false,
                        remove: None,
                    });
                    queue.live = None;
                }
                let (finder, by_computer) = match inner.finder(&cancel) {
                    Ok(found) => found,
                    // It stays in the queue, with those after it.
                    Err(PhoneError::TransfersOff(why)) => {
                        log::info!("Downloads wait: {why}");
                        break;
                    }
                    Err(e) => {
                        let why = match e {
                            PhoneError::Cancelled => Stopped::Cancelled,
                            why => Stopped::Failed(why.to_string()),
                        };
                        match inner.ended(&next, Err(why)) {
                            true => continue,
                            false => break,
                        }
                    }
                };
                let _ = inner.set_download(next.id, State::Running);
                let ended = inner.fetch(&next, &*finder, by_computer, &cancel);
                if !inner.ended(&next, ended) {
                    break;
                }
            }
            let mut queue = lock(&inner.queue);
            (queue.job, queue.live) = (None, None);
        });
    }

    fn next_download(&self) -> Option<Download> {
        let all = self.read(|r| r.downloads()).ok()?;
        all.into_iter().find(|d| d.state == State::Queued)
    }

    fn fetch(
        &self,
        next: &Download,
        finder: &dyn Finder,
        by_computer: bool,
        cancel: &Cancel,
    ) -> Result<(), Stopped> {
        let mut holding = (Holding::new(Instant::now()), Some(self.background.hold()));
        let (mut told, mut saved) = (Instant::now() - REPORT, Instant::now());
        let id = next.id;
        let mut progress = |now: &Downloaded| {
            match holding.0.step(now.rate, Instant::now()) {
                Some(true) => holding.1 = Some(self.background.hold()),
                Some(false) => holding.1 = None,
                None => {}
            }
            if told.elapsed() >= REPORT {
                told = Instant::now();
                lock(&self.queue).live = Some((id, now.clone()));
                self.changed(Change::Downloads);
            }
            if saved.elapsed() >= SAVE {
                saved = Instant::now();
                let done = now.verified;
                drop(self.store.run(move |r| r.download_progress(id, done)));
            }
        };
        if !by_computer && let Some(job) = &mut lock(&self.queue).job {
            // Before the settings are read: they may forbid it by then.
            job.own = true;
        }
        let device = self.device();
        if !by_computer {
            // What the computer sent of it is no part of a torrent.
            let _ = std::fs::remove_file(next.partial().join("copy"));
            let own = downloads::run(
                &self.store,
                &self.config,
                &device,
                next,
                cancel,
                &mut progress,
            );
            return own.map(drop);
        }
        let hash = next.info_hash.clone();
        let metainfo = self
            .read(move |r| r.metainfo(&hash))
            .map_err(|e| Stopped::Failed(e.to_string()))?;
        let file = next.file;
        let film = finder.open(What::Torrent { metainfo, file }, cancel);
        let film = film.map_err(|why| match cancel.is_cancelled() {
            true => Stopped::Cancelled,
            false => Stopped::Failed(why),
        })?;
        downloads::copy(&self.store, &*film, &device, next, cancel, &mut progress).map(drop)
    }

    /// A download ended. Whether the next one may start.
    fn ended(&self, was: &Download, ended: Result<(), Stopped>) -> bool {
        let remove = lock(&self.queue).job.as_ref().and_then(|job| job.remove);
        let (id, mut goes_on) = (was.id, true);
        match ended {
            Ok(()) => {
                self.background
                    .send(torflix_app::background::Command::Downloaded {
                        id,
                        work: was.work,
                        owners: was.owners.clone(),
                        title: was.title.clone(),
                    });
            }
            Err(Stopped::Cancelled) => {
                let _ = self.set_download(id, State::Paused);
            }
            Err(Stopped::Failed(why)) => {
                log::warn!("A download failed: {why}");
                let failed =
                    self.read(move |r| r.set_download_state(id, State::Failed, Some(&why)));
                goes_on = failed.is_ok();
            }
        }
        if let Some(profile) = remove
            && let Err(e) = self.release(id, profile)
        {
            log::warn!("Cannot remove the download: {e}");
        }
        self.changed(Change::Downloads);
        self.changed(Change::Library);
        goes_on
    }
}
