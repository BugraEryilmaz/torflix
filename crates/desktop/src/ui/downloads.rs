//! The Downloads page and the queue behind it: one download runs at a time,
//! pausing keeps what has arrived, and removing a shared download only
//! deletes files when the last profile keeping it asks for that.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, PathPromptOptions, Role,
    ScrollHandle, SharedString, Window, div, prelude::*, px, rgb,
};
use torflix_core::WorkKind;
use torflix_core::policy::download::{Removal, State};
use torflix_store::{Download, Released};
use torflix_torrent::{Cancel, Downloaded};

use crate::downloads::{self, Stopped};
use crate::ui::activity::take;
use crate::ui::card::{ACCENT, MUTED, SURFACE};
use crate::ui::home::{Page, Shell};
use crate::ui::poster::Poster;
use crate::ui::seasons::WantedSeason;
use crate::ui::settings::size;
use crate::ui::style;
use crate::ui::style::tab_button_style as button_style;

/// The poster cache's ID space for this page's thumbnails.
const THUMB: u64 = 1 << 58;
/// Among them, those of series, by catalog ID.
const WANTED: u64 = 1 << 57;
const THUMB_WIDTH: f32 = 46.;
/// Opens the file manager at a download's video.
#[cfg(target_os = "macos")]
const SHOW_FILE: &str = "Show in Finder";
#[cfg(not(target_os = "macos"))]
const SHOW_FILE: &str = "Show in folder";
const THUMB_HEIGHT: f32 = 69.;

/// Progress reaches the page at most this often.
const REPORT: Duration = Duration::from_millis(500);
/// And the database this often, so a restart resumes near where it was.
const SAVE: Duration = Duration::from_secs(5);

/// A download that has brought nothing for this long gives the transfers
/// back to the background, and takes them again when data comes: one that
/// waits for hours on a swarm nobody shares does not hold new episodes up.
const QUIET: Duration = Duration::from_secs(30);
/// Slower than this, in bytes a second, it is bringing nothing.
const TRICKLE: f64 = 1024.;

/// Whether the running download holds the background's transfers: while it
/// brings data, and for [`QUIET`] after it last did.
struct Holding {
    flowed: Instant,
    held: bool,
}

impl Holding {
    fn new(now: Instant) -> Self {
        Self {
            flowed: now,
            held: true,
        }
    }

    /// The download runs at `rate` bytes a second at `now`. `Some(true)`:
    /// take the transfers. `Some(false)`: give them back.
    fn step(&mut self, rate: f64, now: Instant) -> Option<bool> {
        if rate >= TRICKLE {
            self.flowed = now;
        }
        let hold = now.duration_since(self.flowed) < QUIET;
        (hold != self.held).then(|| {
            self.held = hold;
            hold
        })
    }
}

/// Which copy of a title a download is, by what a viewer tells them apart by.
fn copy_said(d: &Download) -> String {
    let traits = torflix_core::policy::release::traits(&d.file_name);
    let (head, made) = crate::ui::discover::plain_traits(&traits);
    match (traits.height, made.is_empty()) {
        (None, _) => d.file_name.clone(),
        (_, true) => head,
        (_, false) => format!("{head} · {made}"),
    }
}

/// What a running download is doing, in a few plain words, and whether it
/// is trouble. `rate` is in bytes a second, `left` the bytes still to come,
/// `peers` the connected peers (a web seed has none) and `status` the
/// transfer's own line.
fn doing(rate: f64, left: u64, peers: Option<usize>, status: &str) -> (String, bool) {
    let from = match peers {
        Some(1) => "from 1 peer".to_owned(),
        Some(n) => format!("from {n} peers"),
        None => "from a web seed".to_owned(),
    };
    if rate >= TRICKLE {
        let mut parts = vec![style::rate((rate * 8.) as u64)];
        parts.extend(style::left(left, (rate * 8.) as u64));
        parts.push(from);
        return (parts.join(" · "), false);
    }
    if status.contains("Stalled") {
        return (
            "Nobody is sending it right now. It carries on by itself when someone does.".into(),
            true,
        );
    }
    // Nothing here is the viewer's to fix, so each says that it goes on
    // by itself, before a silence is long enough to be called trouble.
    let words = match peers {
        Some(0) => "Looking for someone who has it. It starts by itself when one is found.",
        Some(1) => "1 computer has it and has not sent any yet. It starts by itself.",
        Some(n) => {
            return (
                format!("{n} computers have it and have not sent any yet. It starts by itself."),
                false,
            );
        }
        None => "Waiting for the server that has it. It starts by itself.",
    };
    (words.to_owned(), false)
}

/// What happens to the running download once it stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Pause,
    /// Quitting: it continues at the next start.
    Queue,
    /// Let go for `profile`, who asked while it ran.
    Remove {
        delete: bool,
        profile: torflix_core::ProfileId,
    },
}

struct Job {
    id: i64,
    cancel: Cancel,
    after: After,
}

enum Report {
    Progress(Downloaded),
    Done(Box<Result<Download, Stopped>>),
}

pub struct DownloadsPage {
    pub focus: FocusHandle,
    pub(crate) scroll: ScrollHandle,
    /// Keeps the rows in view in place as others change around them.
    pub(crate) hold: crate::ui::hold::Hold,
    pub list: Vec<Download>,
    /// Seasons with episodes the profile wants that have no source yet.
    pub(crate) wanted: Vec<WantedSeason>,
    /// The running download's latest progress.
    pub live: Option<(i64, Downloaded)>,
    /// Unfinished downloads whose title plays from another source by now:
    /// the one they fetch was given up for it.
    replaced: HashSet<i64>,
    job: Option<Job>,
    /// The library was read at least once.
    pub(crate) loaded: bool,
    /// It is read now, and again after that if it was asked for meanwhile.
    pub(crate) reading: bool,
    again: bool,
    /// Times it was read, for the tests.
    pub(crate) times: usize,
    /// A download whose Cancel or Delete would delete what it saved: its
    /// row asks first.
    pub(crate) confirm: Option<i64>,
    /// The question is whether to start over from another source.
    pub(crate) starts_over: bool,
    /// The download whose error is shown in full.
    pub(crate) detail: Option<i64>,
    /// The question's safe answer, which takes the keys when it is asked.
    keep_focus: FocusHandle,
    /// The rows, to bring one into view.
    rows: crate::ui::discover::Rows,
    /// The missing download the viewer was sent to, whose first button has
    /// `row_focus`.
    shown: Option<i64>,
    pub(crate) row_focus: FocusHandle,
}

impl DownloadsPage {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            hold: Default::default(),
            list: Vec::new(),
            wanted: Vec::new(),
            live: None,
            replaced: HashSet::new(),
            job: None,
            loaded: false,
            reading: false,
            again: false,
            times: 0,
            confirm: None,
            starts_over: false,
            detail: None,
            keep_focus: cx.focus_handle(),
            rows: Default::default(),
            shown: None,
            row_focus: cx.focus_handle(),
        }
    }

    /// Stop the running download so it continues at the next start, or
    /// once transfers are allowed again.
    pub fn stop_for_quit(&mut self) {
        // A pause or removal already asked for stands.
        if let Some(job) = self.job.as_mut().filter(|j| !j.cancel.is_cancelled()) {
            job.after = After::Queue;
            job.cancel.cancel();
        }
    }
}

impl Shell {
    pub(crate) fn show_downloads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_none() {
            return;
        }
        self.navigate(Page::Downloads);
        self.downloads.shown = None;
        self.downloads.focus.focus(window, cx);
        self.check_downloads(false, cx);
    }

    /// The Downloads page at one of them, with the keys on its way back when
    /// its file is not where it was.
    pub(crate) fn show_download(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.show_downloads(window, cx);
        let me = self.profile.as_ref().map(|p| p.id);
        let Some((place, d)) = self
            .downloads
            .list
            .iter()
            .filter(|d| d.owners.is_empty() || me.is_some_and(|p| d.kept_by(p)))
            .enumerate()
            .find(|(_, d)| d.id == id)
        else {
            return;
        };
        self.downloads.rows.show(&self.downloads.scroll, place);
        if d.state == State::Missing {
            self.downloads.shown = Some(id);
            self.downloads.row_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// A finished download was to play, and its file is not where it was: its
    /// row says so, with the ways to find it.
    pub(crate) fn copy_gone(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.downloads.list.iter_mut().find(|d| d.id == id) {
            d.state = State::Missing;
            d.error = Some(downloads::GONE.into());
        }
        self.show_download(id, window, cx);
    }

    /// The finished download `work` was asked to play from, when the library
    /// has its title on another source.
    pub(crate) fn copy_of(&self, work: &crate::ui::library::Work) -> Option<i64> {
        let Some(crate::ui::library::Source::Torrent { info_hash, file }) = &work.source else {
            return None;
        };
        if self
            .card(work.id)
            .is_none_or(|own| own.source == work.source)
        {
            return None;
        }
        self.downloads
            .list
            .iter()
            .find(|d| d.info_hash == *info_hash && d.file == *file)
            .map(|d| d.id)
    }

    /// Play the file of a finished download, whichever source its title
    /// plays from by now, also in place of that source when it plays.
    pub(crate) fn play_download(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.downloads.list.iter().find(|d| d.id == id);
        let Some((mut card, d)) =
            found.and_then(|d| Some((self.card(d.work?.0 as u64)?, d.clone())))
        else {
            return;
        };
        card.source = Some(crate::ui::library::Source::Torrent {
            info_hash: d.info_hash.clone(),
            file: d.file,
        });
        card.copy = Some(id);
        let elsewhere = self.session.as_ref().is_some_and(|session| {
            session.card == card.id
                && !matches!(&session.switcher.origin,
                    Some(crate::sources::Origin::File(path)) if *path == d.video())
        });
        match elsewhere {
            true => self.play_instead(&card, window, cx),
            false => self.play_card(&card, window, cx),
        }
    }

    /// Requeue interrupted downloads, notice missing drives and recover
    /// ones that came back, then show the list and start the queue.
    pub(crate) fn check_downloads(&mut self, requeue: bool, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let checked = cx
            .background_executor()
            .spawn(async move { downloads::recover(&store, requeue) });
        cx.spawn(async move |this, cx| {
            if let Err(e) = checked.await {
                log::warn!("Cannot check downloads: {e:#}");
            }
            let _ = this.update(cx, |shell, cx| shell.reload_downloads(cx));
        })
        .detach();
    }

    pub(crate) fn reload_downloads(&mut self, cx: &mut Context<Self>) {
        if self.downloads.reading {
            self.downloads.again = true;
            return;
        }
        self.downloads.reading = true;
        self.downloads.times += 1;
        let me = self.profile.as_ref().map(|p| p.id);
        let reply = self.store.run(move |r| {
            let list = r.downloads()?;
            let wanted = match me {
                Some(me) => crate::ui::seasons::wanted(r, me)?,
                None => Vec::new(),
            };
            let mut replaced = HashSet::new();
            for d in list.iter().filter(|d| d.state != State::Complete) {
                let Some(work) = d.work else { continue };
                if let Some(WorkKind::Torrent {
                    info_hash, file, ..
                }) = r.work(work)?.map(|w| w.kind)
                    && (!info_hash.eq_ignore_ascii_case(&d.info_hash) || file != d.file)
                {
                    replaced.insert(d.id);
                }
            }
            Ok((list, replaced, wanted))
        });
        cx.spawn(async move |this, cx| {
            let read = reply.await;
            let _ = this.update(cx, |shell, cx| match read {
                Ok((list, replaced, wanted)) => {
                    let page = &mut shell.downloads;
                    let changed = !std::mem::replace(&mut page.loaded, true)
                        | take(&mut page.list, list)
                        | take(&mut page.wanted, wanted)
                        | take(&mut page.replaced, replaced);
                    shell.pump_downloads(cx);
                    if changed {
                        cx.notify();
                    }
                }
                Err(e) => shell.unread("Downloads could not be read.", &e, cx),
            });
            let _ = this.update(cx, |shell, cx| {
                shell.downloads.reading = false;
                if std::mem::take(&mut shell.downloads.again) {
                    shell.reload_downloads(cx);
                }
            });
        })
        .detach();
    }

    /// Download the selected card's file for offline viewing.
    pub(crate) fn download_selected(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let Some(work) = self.selected_work() else {
            return;
        };
        let (Some(id), title) = (work.work, work.title.clone()) else {
            self.notice = "Only saved titles can be downloaded".into();
            cx.notify();
            return;
        };
        let root = downloads::root(&self.device);
        let reply = self
            .store
            .run(move |r| r.start_download(profile, id, &root));
        cx.spawn(async move |this, cx| {
            let started = reply.await;
            let _ = this.update(cx, |shell, cx| {
                shell.notice = match started {
                    Ok((d, true)) => format!(
                        "Downloading “{title}” ({}) to {}. Downloads (G) shows its progress",
                        style::size(d.size),
                        d.root.display()
                    )
                    .into(),
                    Ok((d, false)) if d.state == State::Complete => {
                        format!("“{title}” is already downloaded, and now kept for you too").into()
                    }
                    Ok(_) => format!("“{title}” is already downloading").into(),
                    Err(e) => {
                        shell.reload_downloads(cx);
                        let detail = format!("{e:#}");
                        let said = match plain_error(&detail) {
                            Some(plain) => format!("“{title}” could not be downloaded. {plain}"),
                            None => format!("“{title}” could not be downloaded."),
                        };
                        shell.fail(said, crate::ui::home::Retry::Downloads, detail, cx);
                        return;
                    }
                };
                shell.reload_downloads(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Start the oldest queued download if none runs.
    fn pump_downloads(&mut self, cx: &mut Context<Self>) {
        let allowed = self.device.torrents_allowed || !self.config.peers.is_empty();
        if self.downloads.job.is_some() || self.quitting || !allowed {
            return;
        }
        let Some(next) = self
            .downloads
            .list
            .iter()
            .find(|d| d.state == State::Queued)
            .cloned()
        else {
            return;
        };
        let cancel = Cancel::new();
        self.downloads.job = Some(Job {
            id: next.id,
            cancel: cancel.clone(),
            after: After::Pause,
        });
        if let Some(d) = self.downloads.list.iter_mut().find(|d| d.id == next.id) {
            d.state = State::Running;
            d.error = None;
        }
        let (store, config, device) =
            (self.store.clone(), self.config.clone(), self.device.clone());
        let (send, receive) = async_channel::unbounded();
        let id = next.id;
        // Before any pause the viewer asks for, which the store applies after.
        let running = self
            .store
            .run(move |r| r.set_download_state(id, State::Running, None));
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = running.await {
                    log::warn!("Cannot save the download's state: {e:#}");
                }
            })
            .detach();
        let background = self.background.clone();
        std::thread::spawn(move || {
            // Background preparations wait while a download brings data.
            let mut foreground = background.as_ref().map(|b| b.foreground());
            let mut holding = Holding::new(Instant::now());
            let (mut reported, mut saved) = (Instant::now() - REPORT, Instant::now());
            let result = downloads::run(&store, &config, &device, &next, &cancel, |progress| {
                match holding.step(progress.rate, Instant::now()) {
                    Some(true) => foreground = background.as_ref().map(|b| b.foreground()),
                    Some(false) => drop(foreground.take()),
                    None => {}
                }
                if reported.elapsed() >= REPORT {
                    reported = Instant::now();
                    let _ = send.try_send(Report::Progress(progress.clone()));
                }
                if saved.elapsed() >= SAVE {
                    saved = Instant::now();
                    let done = progress.verified;
                    let _ = store.run_blocking(move |r| r.download_progress(id, done));
                }
            });
            drop(foreground);
            let _ = send.send_blocking(Report::Done(Box::new(result)));
        });
        cx.spawn(async move |this, cx| {
            while let Ok(report) = receive.recv().await {
                let done = matches!(report, Report::Done(_));
                let _ = this.update(cx, |shell, cx| shell.download_report(id, report, cx));
                if done {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn download_report(&mut self, id: i64, report: Report, cx: &mut Context<Self>) {
        match report {
            Report::Progress(progress) => {
                self.downloads.live = Some((id, progress));
                cx.notify();
            }
            Report::Done(result) => {
                let after = self
                    .downloads
                    .job
                    .take()
                    .map_or(After::Pause, |job| job.after);
                self.downloads.live = None;
                let (title, work, owners) = self
                    .downloads
                    .list
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| (d.title.clone(), d.work, d.owners.clone()))
                    .unwrap_or_default();
                let (state, error) = match *result {
                    Ok(_) => {
                        self.notice = format!("Downloaded “{title}”").into();
                        self.background(crate::background::Command::Downloaded {
                            id,
                            work,
                            owners,
                            title: title.clone(),
                        });
                        (State::Complete, None)
                    }
                    Err(Stopped::Cancelled) => match after {
                        // Saved as paused when the viewer asked. A removal
                        // requeues it, for other profiles, as it lets go.
                        After::Remove { delete, profile } => {
                            if !self.quitting {
                                self.release_download(id, profile, delete, true, cx);
                            }
                            return;
                        }
                        After::Pause => (State::Paused, None),
                        After::Queue => (State::Queued, None),
                    },
                    Err(Stopped::Failed(e)) => {
                        log::warn!("A download failed: {e}");
                        (State::Failed, Some(e))
                    }
                };
                let reply = self
                    .store
                    .run(move |r| r.set_download_state(id, state, error.as_deref()));
                cx.spawn(async move |this, cx| {
                    if let Err(e) = reply.await {
                        log::warn!("Cannot save the download's state: {e:#}");
                    }
                    let _ = this.update(cx, |shell, cx| match after {
                        _ if shell.quitting => {}
                        After::Remove { delete, profile } => {
                            shell.release_download(id, profile, delete, false, cx)
                        }
                        _ => shell.reload_downloads(cx),
                    });
                })
                .detach();
                cx.notify();
            }
        }
    }

    fn set_download(&mut self, id: i64, state: State, cx: &mut Context<Self>) {
        let reply = self
            .store
            .run(move |r| r.set_download_state(id, state, None));
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |shell, cx| match result {
                Ok(()) => shell.reload_downloads(cx),
                Err(e) => shell.report(format!("Cannot change the download: {e:#}"), cx),
            });
        })
        .detach();
    }

    pub(crate) fn pause_download(&mut self, id: i64, cx: &mut Context<Self>) {
        match &mut self.downloads.job {
            Some(job) if job.id == id => self.stop_job(After::Pause, cx),
            _ => self.set_download(id, State::Paused, cx),
        }
    }

    /// Stop the running download for a pause or removal. It is saved as
    /// paused at once, so quitting before it stops cannot restart it.
    fn stop_job(&mut self, after: After, cx: &mut Context<Self>) {
        let Some(job) = &mut self.downloads.job else {
            return;
        };
        job.after = after;
        job.cancel.cancel();
        let id = job.id;
        let reply = self.store.run(move |r| {
            // Not over a completion the worker already saved.
            if r.download(id)?.is_some_and(|d| d.state.active()) {
                r.set_download_state(id, State::Paused, None)?;
            }
            Ok(())
        });
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = reply.await {
                    log::warn!("Cannot save the download's state: {e:#}");
                }
            })
            .detach();
    }

    pub(crate) fn resume_download(&mut self, id: i64, cx: &mut Context<Self>) {
        self.set_download(id, State::Queued, cx);
    }

    /// Download the title from the source it plays from now, and let go of
    /// the one that was given up, with what arrived of it.
    pub(crate) fn switch_download(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let Some((work, root)) = self
            .downloads
            .list
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| Some((d.work?, d.root.clone())))
        else {
            return;
        };
        let reply = self
            .store
            .run(move |r| r.start_download(profile, work, &root));
        cx.spawn(async move |this, cx| {
            let started = reply.await;
            let _ = this.update(cx, |shell, cx| match started {
                // The old one goes once the new one is queued behind it.
                Ok((new, _)) if new.id != id => shell.remove_download(id, true, cx),
                Ok(_) => shell.report("It has no other source yet".into(), cx),
                Err(e) => shell.report(format!("Cannot switch its source: {e:#}"), cx),
            });
        })
        .detach();
    }

    /// Let this profile's copy go. Files are deleted only when `delete` is
    /// set and no other profile keeps it.
    /// Cancel or Delete: at once when nothing saved would go, else the row
    /// asks first.
    fn ask_remove(&mut self, id: i64, loses: bool, window: &mut Window, cx: &mut Context<Self>) {
        if loses {
            self.downloads.confirm = Some(id);
            self.downloads.starts_over = false;
            // The pressed button gives way to the question: its safe
            // answer takes the keys.
            self.downloads.keep_focus.focus(window, cx);
            cx.notify();
        } else {
            self.remove_download(id, true, cx);
        }
    }

    pub(crate) fn remove_download(&mut self, id: i64, delete: bool, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        match &mut self.downloads.job {
            Some(job) if job.id == id => self.stop_job(After::Remove { delete, profile }, cx),
            _ => self.release_download(id, profile, delete, false, cx),
        }
    }

    fn release_download(
        &mut self,
        id: i64,
        profile: torflix_core::ProfileId,
        delete: bool,
        requeue: bool,
        cx: &mut Context<Self>,
    ) {
        let reply = self.store.run(move |r| {
            let released = r.release_download(id, profile, delete)?;
            if requeue && released.removal != Removal::DeleteFiles {
                r.set_download_state(id, State::Queued, None)?;
            }
            Ok(released)
        });
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let released = reply.await;
            let deleted = match &released {
                Ok(Released {
                    removal: Removal::DeleteFiles,
                    download,
                }) => {
                    let download = download.clone();
                    Some(
                        executor
                            .spawn(async move { downloads::delete_files(&download) })
                            .await,
                    )
                }
                _ => None,
            };
            let _ = this.update(cx, |shell, cx| {
                shell.notice = match (released, deleted) {
                    (Ok(r), Some(Err(e))) => {
                        shell.fail(
                            format!(
                                "Removed “{}”, but some of its files could not be deleted.",
                                r.download.title
                            ),
                            crate::ui::home::Retry::Nothing,
                            format!("{e}\n{}", r.download.dir().display()),
                            cx,
                        );
                        shell.notice.clone()
                    }
                    (Ok(r), _) => match r.removal {
                        Removal::DeleteFiles => {
                            format!("Deleted “{}” from this computer", r.download.title).into()
                        }
                        Removal::KeepFiles => format!(
                            "Removed “{}” from your downloads. Another profile keeps it",
                            r.download.title
                        )
                        .into(),
                        Removal::Orphaned => format!(
                            "Removed “{}” from your downloads. Its files stay in {}",
                            r.download.title,
                            r.download.dir().display()
                        )
                        .into(),
                        Removal::Forgotten => format!(
                            "Removed “{}” from Downloads. Anything still in {} was left there",
                            r.download.title,
                            r.download.dir().display()
                        )
                        .into(),
                    },
                    (Err(e), _) => {
                        shell.report(format!("Cannot remove the download: {e:#}"), cx);
                        shell.notice.clone()
                    }
                };
                shell.reload_downloads(cx);
            });
        })
        .detach();
    }

    /// The viewer shows where a missing download went.
    pub(crate) fn locate_download(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(download) = self.downloads.list.iter().find(|d| d.id == id).cloned() else {
            return;
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Locate".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(picked) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                let Some(root) = downloads::found_root(&download, &picked) else {
                    shell.notice = format!(
                        "That folder does not hold “{}” ({})",
                        download.file_name,
                        size(download.size >> 20)
                    )
                    .into();
                    cx.notify();
                    return;
                };
                let reply = shell.store.run(move |r| {
                    r.relocate_download(id, &root)?;
                    r.set_download_state(id, State::Complete, None)
                });
                cx.spawn(async move |this, cx| {
                    let result = reply.await;
                    let _ = this.update(cx, |shell, cx| {
                        match result {
                            Ok(()) => shell.notice = "Found it. It plays from there now".into(),
                            Err(e) => {
                                shell.report(format!("Cannot update the download: {e:#}"), cx)
                            }
                        }
                        shell.reload_downloads(cx);
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    fn downloads_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            // A question first: Escape keeps the download.
            "escape" if self.downloads.confirm.is_some() => {
                self.downloads.confirm = None;
                self.downloads.focus.focus(window, cx);
                cx.notify();
            }
            "escape" if self.autoplay.is_some() => {
                self.cancel_autoplay(cx);
                self.restore_focus(window, cx);
            }
            // A focused button takes Enter itself.
            "enter" if self.autoplay.is_some() && self.downloads.focus.is_focused(window) => {
                self.autoplay_now(window, cx)
            }
            "escape" | "backspace" => self.go_back(window, cx),
            "h" => self.show_home_fresh(window, cx),
            _ => {}
        }
    }

    /// How much of a download is on this computer, as its row says it: the
    /// running one's latest count, which the database learns a little later.
    fn download_done(&self, d: &Download) -> u64 {
        self.downloads
            .live
            .as_ref()
            .filter(|(id, _)| *id == d.id)
            .map_or(d.usage(), |(_, p)| p.verified)
    }

    fn download_row(
        &self,
        d: &Download,
        art: Poster,
        // Another row is of the same title: which copy this is.
        copy: Option<String>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let me = self.profile.as_ref().map(|p| p.id);
        let others = d.owners.iter().filter(|p| Some(**p) != me).count();
        let live = self
            .downloads
            .live
            .as_ref()
            .filter(|(id, _)| *id == d.id)
            .map(|(_, p)| p);
        let done = self.download_done(d);
        let fraction = if d.size == 0 {
            0.
        } else {
            (done as f64 / d.size as f64).clamp(0., 1.)
        };
        let id = d.id;
        let button = |name: &str, text: &'static str, description: String| {
            let selector = format!("download-{id}-{name}");
            button_style(false)
                .debug_selector({
                    let selector = selector.clone();
                    move || selector
                })
                .id(SharedString::from(selector))
                .role(Role::Button)
                .aria_label(SharedString::from(description))
                .text_sm()
                .child(text)
        };
        // The step to take next, when there is one, leads its row.
        let leading = |name: &str, text: &'static str, description: String| {
            let selector = format!("download-{id}-{name}");
            button_style(true)
                .debug_selector({
                    let selector = selector.clone();
                    move || selector
                })
                .id(SharedString::from(selector))
                .role(Role::Button)
                .aria_label(SharedString::from(description))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        let title = d.title.clone();
        let replaced = self.downloads.replaced.contains(&id);
        let mut actions = div().flex().flex_wrap().gap_2();
        // Cancel and Delete delete what was saved unless another profile
        // keeps it: with something saved, they ask first.
        let loses = done > 0 && others == 0;
        let cancel_said = if loses {
            format!(
                "Cancel downloading {title}, deleting the {} saved so far",
                style::size(done)
            )
        } else {
            format!("Cancel downloading {title}")
        };
        // Until its job reports back, a running download offers no Resume.
        // A completed one keeps its own actions.
        let running =
            d.state != State::Complete && self.downloads.job.as_ref().is_some_and(|j| j.id == id);
        match if running { State::Running } else { d.state } {
            State::Queued | State::Running | State::Verifying => {
                actions = actions
                    .child(
                        button("pause", "Pause", format!("Pause downloading {title}")).on_click(
                            cx.listener(move |this, _, _, cx| this.pause_download(id, cx)),
                        ),
                    )
                    .child(button("cancel", "Cancel", cancel_said.clone()).on_click(
                        cx.listener(move |this, _, w, cx| this.ask_remove(id, loses, w, cx)),
                    ));
            }
            State::Paused | State::Failed => {
                actions = actions
                    .child(
                        // Moving to the new source leads instead, below.
                        if replaced {
                            button("resume", "Resume", format!("Resume downloading {title}"))
                        } else {
                            leading("resume", "Resume", format!("Resume downloading {title}"))
                        }
                        .on_click(cx.listener(move |this, _, _, cx| this.resume_download(id, cx))),
                    )
                    .child(button("cancel", "Cancel", cancel_said.clone()).on_click(
                        cx.listener(move |this, _, w, cx| this.ask_remove(id, loses, w, cx)),
                    ));
            }
            State::Missing => {
                actions = actions
                    .child(
                        leading("locate", "Locate…", format!("Show where {title} is now"))
                            .when(self.downloads.shown == Some(id), |first| {
                                first.track_focus(&self.downloads.row_focus)
                            })
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.locate_download(id, w, cx)),
                            ),
                    )
                    .child(
                        button("check", "Check again", "Check every download again".into())
                            .on_click(
                                cx.listener(|this, _, _, cx| this.check_downloads(false, cx)),
                            ),
                    )
                    .child(
                        button(
                            "forget",
                            "Remove",
                            format!("Remove {title} from your downloads"),
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.remove_download(id, false, cx)),
                        ),
                    );
            }
            State::Complete => {
                let video = d.video();
                // Its card plays it from disk, where Home would.
                if d.work.is_some_and(|w| self.card(w.0 as u64).is_some()) {
                    actions = actions.child(
                        button_style(true)
                            .debug_selector(move || format!("download-{id}-play"))
                            .id(SharedString::from(format!("download-{id}-play")))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!("Play {title}")))
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.play_download(id, w, cx)),
                            )
                            .child("▶ Play"),
                    );
                }
                actions = actions.child(
                    button(
                        "reveal",
                        SHOW_FILE,
                        format!("Show the file of {title} in its folder"),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&video))),
                );
                actions = actions.child(
                    button(
                        "remove",
                        "Remove for me",
                        format!("Remove {title} from your downloads, keeping its files"),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.remove_download(id, false, cx)),
                    ),
                );
                if others == 0 {
                    actions = actions.child(
                        button(
                            "delete",
                            "Delete files",
                            format!("Delete {title}'s files from this computer"),
                        )
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.ask_remove(id, loses, w, cx)),
                        ),
                    );
                }
            }
        }
        // What the transfer is doing, in a few words; trouble stands out.
        let mut detail = None;
        let (mut status, mut trouble) = match (d.state, live) {
            (State::Running, Some(p)) => {
                doing(p.rate, d.size.saturating_sub(done), p.peers, &p.status)
            }
            (State::Running, None) => ("Starting".into(), false),
            (State::Failed | State::Missing, _) => {
                // What the engine said waits behind Details.
                let error = d.error.clone().unwrap_or_default();
                let plain = plain_error(&error).unwrap_or_else(|| match d.state {
                    State::Missing => "Its files are not where they were.".into(),
                    _ => "It stopped before it was done. Resume goes on from here.".into(),
                });
                if !error.is_empty() && error != plain {
                    detail = Some(error);
                }
                (plain, true)
            }
            _ => (String::new(), false),
        };
        // Its source was given up for another since: one press moves the
        // download there, unless this one is still bringing data.
        let flowing = live.is_some_and(|p| p.rate >= TRICKLE);
        // A download nothing arrives for is not called downloading.
        let word = match d.state {
            State::Running if !flowing => "Waiting for data",
            state => state.label(),
        };
        if replaced && !flowing {
            // Moving starts over: what came so far is deleted, and it says so.
            let lost = if done > 0 {
                format!(" Starting over deletes the {} saved.", style::size(done))
            } else {
                String::new()
            };
            status = format!("Its source stopped sending. A new one is ready.{lost}");
            trouble = true;
            let (label, said) = if done > 0 {
                (
                    "Start over",
                    format!(
                        "Start {title} over from the source it plays from now, deleting the {} \
                         saved so far",
                        style::size(done)
                    ),
                )
            } else {
                (
                    "Download from the new source",
                    format!("Download {title} from the source it plays from now"),
                )
            };
            // The way on comes first, before waiting or giving up.
            actions = div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(leading("switch", label, said).on_click(cx.listener(
                    move |this, _, window, cx| {
                        if done == 0 {
                            this.switch_download(id, cx);
                            return;
                        }
                        // It deletes what was saved: asked first, as
                        // Cancel is.
                        this.downloads.confirm = Some(id);
                        this.downloads.starts_over = true;
                        this.downloads.keep_focus.focus(window, cx);
                        cx.notify();
                    },
                )))
                .child(actions);
        }
        // Asked to delete what was saved: the row says how much, and the
        // question takes the place of its actions.
        if self.downloads.confirm == Some(id) {
            let complete = d.state == State::Complete;
            let over = self.downloads.starts_over;
            status = if over {
                format!(
                    "Start over from the new source and delete the {} downloaded so far?",
                    style::size(done)
                )
            } else if complete {
                format!("Delete {title}'s {} from this computer?", style::size(done))
            } else {
                format!(
                    "Cancel it and delete the {} downloaded so far? It cannot be resumed after.",
                    style::size(done)
                )
            };
            trouble = true;
            let yes = if over {
                format!("Start over and delete {}", style::size(done))
            } else if complete {
                format!("Delete {}", style::size(done))
            } else {
                format!("Cancel and delete {}", style::size(done))
            };
            actions = div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    button_style(false)
                        .debug_selector(move || format!("download-{id}-confirm"))
                        .id(SharedString::from(format!("download-{id}-confirm")))
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!("{yes} of {title}")))
                        .text_sm()
                        .text_color(rgb(style::CAUTION))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.downloads.confirm = None;
                            match over {
                                true => this.switch_download(id, cx),
                                false => this.remove_download(id, true, cx),
                            }
                        }))
                        .child(yes),
                )
                .child(
                    button("keep", "Keep it", format!("Keep {title}"))
                        .track_focus(&self.downloads.keep_focus)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.downloads.confirm = None;
                            this.downloads.focus.focus(window, cx);
                            cx.notify();
                        })),
                );
        }
        let unfolded = self.downloads.detail == Some(id);
        if self.downloads.confirm != Some(id) {
            actions = actions.child(
                button(
                    "details",
                    if unfolded { "Hide details" } else { "Details" },
                    match detail {
                        Some(_) => format!("What went wrong with {title}, and where its files are"),
                        None => format!("Where the files of {title} are"),
                    },
                )
                .aria_expanded(unfolded)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let open = &mut this.downloads.detail;
                    *open = (*open != Some(id)).then_some(id);
                    cx.notify();
                })),
            );
        }
        // Where its files are, and what the engine said of a failure.
        let detail = unfolded.then(|| {
            let folder = format!("Folder: {}", d.dir().display());
            match detail {
                Some(error) => format!("{error}\n{folder}"),
                None => folder,
            }
        });
        let owners = match (d.owners.is_empty(), others) {
            (true, _) if d.state == State::Missing => "Kept by no profile".into(),
            (true, _) => "Kept by no profile. Delete its files when you no longer need them".into(),
            (false, 0) => String::new(),
            (false, 1) => "Another profile keeps it too".into(),
            (false, n) => format!("{n} other profiles keep it too"),
        };
        let percent = (fraction * 100.).floor();
        let amount = match d.state {
            State::Complete => style::size(d.size),
            _ => format!("{} of {}", style::size(done), style::size(d.size)),
        };
        let art = div()
            .flex_none()
            .w(px(THUMB_WIDTH))
            .h(px(THUMB_HEIGHT))
            .rounded_md()
            .overflow_hidden()
            .bg(rgb(SURFACE))
            .children(art.filling());
        let words = div().flex_1().min_w_0().flex().flex_col().gap_2();
        div()
            .id(SharedString::from(format!("download-{id}")))
            .role(Role::ListItem)
            // Trouble is part of its name; a rate that changes twice a
            // second is not.
            .aria_label(SharedString::from(
                format!(
                    "{title}{}, {word}, {percent}%. {}{owners}",
                    copy.as_ref().map(|c| format!(", {c}")).unwrap_or_default(),
                    if trouble && !status.is_empty() {
                        format!("{} ", status.trim_end_matches('.').to_owned() + ".")
                    } else {
                        String::new()
                    }
                )
                .trim_end()
                .trim_end_matches('.')
                .to_owned(),
            ))
            .flex()
            .gap_4()
            .p_4()
            .rounded_lg()
            .bg(rgb(style::ROW))
            .child(art)
            .child(
                words
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.clone()),
                    )
                    // One that is whole has no way left to go.
                    .when(d.state != State::Complete, |row| {
                        row.child(style::progress_said(
                            SharedString::from(format!("download-{id}-progress")),
                            format!("{title}, downloaded"),
                            fraction as f32,
                            ACCENT,
                        ))
                    })
                    // The state at a glance, in its colour, over what can be
                    // done about it.
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(style::pill(
                                word,
                                match d.state {
                                    State::Failed | State::Missing => style::Tone::Caution,
                                    State::Complete => style::Tone::Good,
                                    State::Running if flowing => style::Tone::Accent,
                                    _ => style::Tone::Quiet,
                                },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .debug_selector(move || format!("download-{id}-size"))
                                            .flex_none()
                                            .child(amount),
                                    )
                                    .children(copy.map(|copy| {
                                        div()
                                            .debug_selector(move || format!("download-{id}-copy"))
                                            .min_w_0()
                                            .truncate()
                                            .child(format!("· {copy}"))
                                    })),
                            ),
                    )
                    .when(!status.is_empty(), |row| {
                        row.child(
                            div()
                                // Told when it changes, not at every rate.
                                .id(SharedString::from(format!("download-{id}-state")))
                                .role(Role::Status)
                                .aria_label(SharedString::from(match trouble {
                                    true => format!("{title}: {status}"),
                                    false => format!("{title}: {word}"),
                                }))
                                .text_sm()
                                .text_color(rgb(if trouble { style::CAUTION } else { MUTED }))
                                .child(status),
                        )
                    })
                    .when(!owners.is_empty(), |row| {
                        row.child(div().text_xs().text_color(rgb(MUTED)).child(owners))
                    })
                    .child(actions)
                    .when_some(detail, |row, detail| {
                        row.child(
                            div()
                                .id(SharedString::from(format!("download-{id}-detail")))
                                .role(Role::Paragraph)
                                .aria_label(SharedString::from(detail.clone()))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(detail),
                        )
                    }),
            )
    }

    pub(crate) fn downloads_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let me = self.profile.as_ref().map(|p| p.id);
        // This profile's downloads, and ones no profile keeps any more.
        let shown: Vec<Download> = self
            .downloads
            .list
            .iter()
            .filter(|d| d.owners.is_empty() || me.is_some_and(|p| d.kept_by(p)))
            .cloned()
            .collect();
        let mut list = div()
            .id("downloads-list")
            .role(Role::List)
            .aria_label("Downloads")
            .flex()
            .flex_col()
            .gap_3();
        let scale = window.scale_factor();
        let hold = self.downloads.hold.clone();
        let mut rows = div()
            .on_children_prepainted(self.downloads.rows.record())
            .flex()
            .flex_col()
            .gap_3();
        // The buttons of rows out of view are Tab's to find once it is among
        // them.
        let seen = self.downloads.focus.is_focused(window) && !window.is_a11y_active();
        let far = hold.far(&self.downloads.scroll, seen);
        let usual = window.rem_size() * 7.;
        for (at, d) in shown.iter().enumerate() {
            let which = format!("download-{}", d.id);
            if let Some(height) = far.gap(&which, at, usual) {
                rows = rows.child(hold.gap(which, height));
                continue;
            }
            // Its title's poster, from the card the library has for it.
            let artwork = d
                .work
                .and_then(|work| self.card(work.0 as u64))
                .and_then(|card| card.artwork);
            let art = self.posters.get(
                THUMB | d.work.map_or(d.id as u64, |work| work.0 as u64),
                artwork.as_deref(),
                (THUMB_WIDTH * scale).round() as u32,
                (THUMB_HEIGHT * scale).round() as u32,
                cx,
            );
            let mut twins = shown
                .iter()
                .filter(|o| o.id != d.id && o.title == d.title)
                .peekable();
            let copy = twins.peek().is_some().then(|| {
                let looks = |o: &Download| (copy_said(o), style::size(o.size));
                match twins.any(|o| looks(o) == looks(d)) {
                    true => d.file_name.clone(),
                    false => copy_said(d),
                }
            });
            let row = self.download_row(d, art, copy, cx);
            rows = rows.child(hold.part(which, row));
        }
        if !shown.is_empty() {
            list = list.child(rows);
        }
        // What waits for a source comes after what has one.
        let waiting: Vec<WantedSeason> = self
            .downloads
            .wanted
            .iter()
            .filter(|w| Some(w.profile) == me)
            .cloned()
            .collect();
        for (at, season) in waiting.iter().enumerate() {
            let which = format!("wanted-{}-{}", season.catalog, season.season);
            if let Some(height) = far.gap(&which, at, usual) {
                list = list.child(hold.gap(which, height));
                continue;
            }
            let art = self.posters.get(
                THUMB | WANTED | season.catalog as u64,
                season.title.poster.as_deref(),
                (THUMB_WIDTH * scale).round() as u32,
                (THUMB_HEIGHT * scale).round() as u32,
                cx,
            );
            let row = self.wanted_row(season, art, (THUMB_WIDTH, THUMB_HEIGHT), cx);
            list = list.child(hold.part(which, row));
        }
        if shown.is_empty() && waiting.is_empty() && self.downloads.loaded {
            let library = self.shelves.iter().any(|shelf| {
                shelf
                    .works
                    .iter()
                    .any(|w| matches!(w.source, Some(crate::ui::library::Source::Torrent { .. })))
            });
            list = list.child(
                div()
                    .id("downloads-empty")
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_3()
                    .p_6()
                    .rounded_lg()
                    .bg(rgb(style::ROW))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Nothing downloaded yet"),
                    )
                    .child(div().text_color(rgb(MUTED)).child(
                        "Downloads play without a connection. On Home, open a title's ⋯ menu \
                         and choose Download for offline, or select it and press W. On a \
                         film's page W downloads the film, and on a series' page the season \
                         shown.",
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            // Home first when it has something to download.
                            .child(
                                style::tab_button("downloads-home", "Choose on Home", library)
                                    .debug_selector(|| "downloads-home".into())
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.show_home_fresh(w, cx)),
                                    ),
                            )
                            .child(
                                style::tab_button(
                                    "downloads-discover",
                                    "Find a title in Discover",
                                    !library,
                                )
                                .debug_selector(|| "downloads-discover".into())
                                .on_click(cx.listener(|this, _, w, cx| this.show_discover(w, cx))),
                            ),
                    ),
            );
        }
        // The total is the rows' own numbers added up, so the two agree.
        // What other profiles keep is on this computer too, and is said.
        let taken: u64 = shown.iter().map(|d| self.download_done(d)).sum();
        let all: u64 = self
            .downloads
            .list
            .iter()
            .map(|d| self.download_done(d))
            .sum();
        let others = match all.saturating_sub(taken) {
            0 => String::new(),
            more => format!(
                " Other profiles' downloads take {} more.",
                style::size(more)
            ),
        };
        let usage = format!(
            "Downloads take {} on this computer, kept apart from the {} media cache.{others}",
            style::size(taken),
            size(self.config.limit.unwrap_or(self.device.cache_limit_mib))
        );
        let offer = self.offer_line(cx);
        let header = self.page_header("downloads", "Downloads".into(), SharedString::default(), cx);
        div()
            .id("downloads")
            .key_context("Downloads")
            .on_action(cx.listener(|_, _: &crate::ui::home::TabNext, window, cx| {
                window.focus_next(cx);
                cx.notify();
            }))
            .on_action(
                cx.listener(|_, _: &crate::ui::home::TabPrevious, window, cx| {
                    window.focus_prev(cx);
                    cx.notify();
                }),
            )
            .role(Role::Main)
            .aria_label("Downloads")
            .track_focus(&self.downloads.focus)
            .on_key_down(cx.listener(Self::downloads_key))
            .size_full()
            .flex()
            .flex_col()
            .child(self.nav_bar(window, cx))
            .child(header)
            .children(offer)
            .child(
                hold.over(
                    &self.downloads.scroll,
                    vec![self.downloads.rows.glide()],
                    div()
                        .id("downloads-scroll")
                        .flex_1()
                        .overflow_y_scroll()
                        .track_scroll(&self.downloads.scroll)
                        .px_6()
                        .pb_6()
                        .child(
                            // As wide as Home and Discover, and starting where
                            // they start.
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(
                                    div()
                                        .id("downloads-usage")
                                        .debug_selector(|| "downloads-usage".into())
                                        .role(Role::Status)
                                        .aria_label(SharedString::from(usage.clone()))
                                        .text_sm()
                                        .text_color(rgb(MUTED))
                                        .child(usage),
                                )
                                .child(list),
                        ),
                ),
            )
            .into_any_element()
    }
}

/// What a download error means for the viewer, in plain words, when it is
/// one they can fix: a full disk, or a folder Torflix may not write to.
pub(crate) fn plain_error(error: &str) -> Option<String> {
    let lower = error.to_lowercase();
    let full = [
        "not enough space",
        "no space left",
        "disk full",
        "os error 112",
        "os error 28",
    ];
    let denied = [
        "permission denied",
        "access is denied",
        "os error 5)",
        "os error 13)",
    ];
    if full.iter().any(|w| lower.contains(w)) {
        Some("The disk is full: free up space, then press Resume in Downloads.".into())
    } else if denied.iter().any(|w| lower.contains(w)) {
        Some(
            "Torflix may not write to the download folder: choose another in Settings, then \
             press Resume in Downloads."
                .into(),
        )
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row says what a download is doing in words, and never "0 kB/s ·
    /// 0 peers".
    #[test]
    fn a_running_download_says_what_it_is_doing() {
        let mb = 1e6;
        let (words, trouble) = doing(2. * mb, 1_200_000_000, Some(12), "");
        assert_eq!(words, "2.0 MB/s · about 10 min left · from 12 peers");
        assert!(!trouble);
        assert_eq!(
            doing(4. * mb, 40_000_000, None, "").0,
            "4.0 MB/s · under a minute left · from a web seed"
        );
        // Days away is no estimate.
        assert_eq!(
            doing(2000., 5_000_000_000, Some(1), "").0,
            "2 kB/s · from 1 peer"
        );
        // Before anything comes, it says what it waits for and that the
        // viewer has nothing to do.
        assert_eq!(
            doing(0., 1, Some(0), "").0,
            "Looking for someone who has it. It starts by itself when one is found."
        );
        assert_eq!(
            doing(0., 1, Some(3), "Waiting 4 s for data").0,
            "3 computers have it and have not sent any yet. It starts by itself."
        );
        let (words, trouble) = doing(0., 1, Some(1), "Stalled 60 s: peers are not sending");
        assert!(
            words.starts_with("Nobody is sending it right now"),
            "{words}"
        );
        assert!(trouble);
        // Data that still comes is not trouble, whatever was said before.
        assert!(!doing(mb, 1, Some(1), "Stalled 60 s").1);
    }

    /// A download holds the background's transfers while it brings data.
    /// One that has brought nothing for a while gives them back, so new
    /// episodes are prepared meanwhile, and takes them again with its data.
    #[test]
    fn a_download_nobody_sends_lets_episodes_be_prepared() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut holding = Holding::new(start);
        // Waiting for its first data, it keeps the transfers for a while.
        assert_eq!(holding.step(0., at(10)), None);
        assert_eq!(holding.step(0., at(30)), Some(false));
        assert_eq!(holding.step(0., at(600)), None);
        // Data: it takes them back, and keeps them through a short pause.
        assert_eq!(holding.step(500_000., at(610)), Some(true));
        assert_eq!(holding.step(0., at(620)), None);
        assert_eq!(holding.step(500., at(639)), None);
        assert_eq!(holding.step(500., at(640)), Some(false));
    }
}
