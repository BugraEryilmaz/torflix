//! The Activity page: each followed series' next episode and how ready it
//! is, the preparation running now, the background queue with its errors,
//! notifications, and where the disk space goes, with controls to pause
//! background work and clear the media cache.

use std::time::Duration;

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, Role, ScrollHandle,
    SharedString, Window, div, prelude::*, px, rgb,
};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::{FILM, Readiness};
use torflix_core::policy::jobs::Job;
use torflix_store::{Notification, PlanState};
use torflix_torrent::Cache;

use crate::background::Command as BackgroundCommand;
use crate::background::readiness::{Show, shows};
use crate::ui::card::{ACCENT, MUTED, SURFACE};
use crate::ui::home::{NEWS, Page, Shell};
use crate::ui::library::Open;
use crate::ui::status::{ago, air_day, now_ms, of};
use crate::ui::style;
use crate::ui::style::tab_button_style as button_style;

/// One queued background job, described for the page.
#[derive(Clone, Debug, PartialEq)]
pub struct QueueRow {
    pub what: String,
    /// The library title a preparation is for.
    pub work: Option<torflix_core::WorkId>,
    pub next_ms: i64,
    pub running: bool,
    pub error: Option<String>,
}

/// One prepared episode, described for the page.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanRow {
    pub title: String,
    pub state: PlanState,
    pub bytes: u64,
    /// All of the episode is planned, and not its start alone.
    pub whole: bool,
    pub error: Option<String>,
}

/// Where the disk space goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Cache entries not in use.
    pub idle: u64,
    /// Cache entries in use by playback or a preparation.
    pub active: u64,
    /// Space prepared episodes hold in the cache.
    pub prepared: u64,
    /// Downloads, kept apart from the cache.
    pub downloads: u64,
    /// The cache was measured: on a slow disk that takes a while.
    pub measured: bool,
}

/// The cache is measured by reading its whole folder: at most this often.
pub(crate) const MEASURED_EVERY: Duration = Duration::from_secs(5);

/// One reading of the page at a time, and one more after it if it was asked
/// for meanwhile.
#[derive(Default)]
pub(crate) struct Loading {
    pub(crate) on: bool,
    /// Asked for again, and whether by opening the page.
    again: Option<bool>,
    /// Times it was read, for the tests.
    pub times: usize,
}

/// One measure of the cache at a time, and one more after it if something
/// changed meanwhile.
#[derive(Default)]
pub(crate) struct Measuring {
    running: bool,
    again: bool,
    /// Times it was measured, for the tests.
    pub times: usize,
}

/// Takes in what was read, and says whether it is another than before.
pub(crate) fn take<T: PartialEq>(shown: &mut T, read: T) -> bool {
    let other = *shown != read;
    *shown = read;
    other
}

/// The episode a notification is about, "12:1:3", when it is about one.
fn about(key: &str) -> Option<String> {
    let mut parts = key.split(':');
    match parts.next()? {
        "release" | "ready" => {
            let (catalog, season, number) = (parts.next()?, parts.next()?, parts.next()?);
            Some(format!("{catalog}:{season}:{number}"))
        }
        _ => None,
    }
}

/// The series an episode's notification is about.
fn told_catalog(key: &str) -> Option<i64> {
    let mut parts = key.split(':');
    matches!(parts.next()?, "release" | "ready")
        .then(|| parts.next()?.parse().ok())
        .flatten()
}

/// What a notification's Play starts.
#[derive(Clone, Debug)]
enum Act {
    /// A library title that plays as it is.
    Work(torflix_core::WorkId),
    /// An episode found through its series' page.
    Open(Open),
    /// A finished download, from its own file.
    Download(i64),
    /// Its download is gone: what there is to see is the list of them, at
    /// this one while it is listed.
    Downloads(i64),
}

pub struct ActivityPage {
    pub focus: FocusHandle,
    pub(crate) scroll: ScrollHandle,
    /// Keeps the rows in view in place as others change around them.
    pub(crate) hold: crate::ui::hold::Hold,
    pub shows: Vec<Show>,
    pub plans: Vec<PlanRow>,
    pub queue: Vec<QueueRow>,
    pub notifications: Vec<Notification>,
    /// The series its notifications are about, followed still or not.
    pub told_of: std::collections::HashMap<i64, torflix_store::TitleRef>,
    pub usage: Usage,
    pub(crate) measuring: Measuring,
    pub(crate) loading: Loading,
    /// The minute it was read in last, since 1970.
    minute: i64,
    /// Rows made in the last frame.
    #[cfg(test)]
    pub(crate) rows_built: usize,
    /// The running preparation: info hash, done, total and rate.
    pub live: Option<(String, u64, u64, u64)>,
    pub loaded: bool,
    /// Notifications the viewer has not seen: the dot on the Activity tab.
    pub unread: usize,
    /// Notifications that were new when the page opened, or arrived while
    /// it was open: they stay listed, first and marked new, until it closes.
    pub fresh: std::collections::HashSet<i64>,
    /// The background queue is unfolded.
    pub show_tasks: bool,
    /// Clear was pressed: it asks before discarding the cache.
    pub confirm_clear: bool,
    /// The question's safe answer, which takes the keys when it is asked.
    keep_focus: FocusHandle,
}

impl ActivityPage {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            hold: Default::default(),
            shows: Vec::new(),
            plans: Vec::new(),
            queue: Vec::new(),
            notifications: Vec::new(),
            told_of: Default::default(),
            usage: Usage::default(),
            measuring: Measuring::default(),
            loading: Loading::default(),
            minute: 0,
            #[cfg(test)]
            rows_built: 0,
            live: None,
            loaded: false,
            unread: 0,
            fresh: std::collections::HashSet::new(),
            show_tasks: false,
            confirm_clear: false,
            keep_focus: cx.focus_handle(),
        }
    }

    pub fn progress(
        &mut self,
        info_hash: String,
        _file: usize,
        done: u64,
        total: u64,
        rate_bps: u64,
    ) {
        self.live = Some((info_hash, done, total, rate_bps));
    }
}

/// How far what is arriving has come, how fast, and how long is left:
/// "184 MB of 310 MB · 2.0 MB/s · about a minute left".
fn progress_said(done: u64, total: u64, rate_bps: u64) -> String {
    let mut parts = vec![
        format!("{} of {}", style::size(done), style::size(total)),
        style::rate(rate_bps),
    ];
    parts.extend(style::left(total.saturating_sub(done), rate_bps));
    parts.join(" · ")
}

/// Everything the page shows, read on the store's worker.
struct Read {
    told_of: std::collections::HashMap<i64, torflix_store::TitleRef>,
    shows: Vec<Show>,
    plans: Vec<PlanRow>,
    queue: Vec<QueueRow>,
    notifications: Vec<Notification>,
    prepared: u64,
    downloads: u64,
}

impl Shell {
    pub(crate) fn show_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_none() {
            return;
        }
        // Asked for again while open: back to its top, the batch it opened
        // with still listed as new until the page is left.
        if self.page == Page::Activity {
            self.activity.scroll.set_offset(gpui::Point::default());
            self.activity.focus.focus(window, cx);
            self.reload_activity(false, cx);
            cx.notify();
            return;
        }
        // It opens at its top, where what is new is listed: whatever it
        // marks read is in view.
        if self.page != Page::Activity {
            self.activity.scroll.set_offset(gpui::Point::default());
            self.activity.confirm_clear = false;
        }
        self.navigate(Page::Activity);
        self.activity.focus.focus(window, cx);
        self.activity.unread = 0;
        self.activity.fresh.clear();
        self.reload_activity(true, cx);
    }

    /// Count the notifications not seen yet, for the Activity tab.
    pub(crate) fn count_unread(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self.store.run(move |r| r.unread_notifications(profile));
        cx.spawn(async move |this, cx| {
            let Ok(unread) = reply.await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                let same = shell.profile.as_ref().map(|p| p.id) == Some(profile);
                if same && shell.page != Page::Activity && shell.activity.unread != unread {
                    shell.activity.unread = unread;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Background work changed something.
    pub(crate) fn background_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.news.settling {
            self.news.more = true;
            return;
        }
        self.news.settling = true;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(NEWS).await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.news.settling = false;
                if std::mem::take(&mut shell.news.more) {
                    shell.background_changed(window, cx);
                }
            });
        })
        .detach();
        self.count_unread(cx);
        if std::mem::take(&mut self.news.downloads) {
            self.reload_downloads(cx);
        }
        if std::mem::take(&mut self.news.library) && self.page != Page::Home {
            self.refresh(None, window, cx);
        }
        match self.page {
            // Up Next, Newly Available and Coming Soon follow schedules and finds.
            Page::Home => self.refresh(None, window, cx),
            Page::Activity => self.reload_activity(false, cx),
            Page::Title => {
                self.load_following(cx);
                // A film that waited may be in the library now.
                self.load_film(window, cx);
            }
            Page::Downloads => self.wanted_changed(cx),
            _ => {}
        }
    }

    /// Read the page again. Opening it marks notifications read.
    pub(crate) fn reload_activity(&mut self, opened: bool, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let loading = &mut self.activity.loading;
        if loading.on {
            loading.again = Some(opened || loading.again == Some(true));
            return;
        }
        loading.on = true;
        loading.times += 1;
        let device = self.device.clone();
        let allowed = device.torrents_allowed || !self.config.peers.is_empty();
        let fullscreen = self.held_by_fullscreen();
        // Read while the page is open: what it lists is in front of the
        // viewer. The batch it opened with stays listed.
        let here = opened || self.page == Page::Activity;
        let kept = self.activity.fresh.len();
        let reply = self.store.run(move |r| {
            // Every notification marked read is one the page lists.
            let unread = r.unread_notifications(profile)?;
            let notifications = r.notifications(profile, (unread + kept).max(20))?;
            let mut plans = Vec::new();
            let mut prepared = 0;
            for plan in r.plans()? {
                if plan.state.reserves() {
                    prepared += plan.plan.bytes;
                }
                plans.push(PlanRow {
                    title: r.work(plan.work)?.map(|w| w.title).unwrap_or_default(),
                    state: plan.state,
                    bytes: plan.plan.bytes,
                    whole: plan.plan.whole(),
                    error: plan.error,
                });
            }
            let mut queue = Vec::new();
            for queued in r.jobs()? {
                let name = |catalog: i64| -> anyhow::Result<String> {
                    Ok(r.catalog(catalog)?
                        .map(|c| c.title.name.clone())
                        .unwrap_or_else(|| "a removed title".into()))
                };
                let mut work = None;
                let what = match &queued.job {
                    Job::Schedule(catalog)
                        if r.catalog(*catalog)?
                            .is_some_and(|c| c.title.kind == TitleKind::Movie) =>
                    {
                        format!("Check when {} comes out", name(*catalog)?)
                    }
                    Job::Schedule(catalog) => format!("Check {}'s schedule", name(*catalog)?),
                    Job::Lookup {
                        catalog,
                        season,
                        number,
                    } if (*season, *number) == FILM => format!("Look for {}", name(*catalog)?),
                    Job::Lookup {
                        catalog,
                        season,
                        number,
                    } => format!("Look for {} S{season:02}E{number:02}", name(*catalog)?),
                    Job::Feed(label) => format!("Check the feed “{label}”"),
                    Job::Prepare { info_hash, file } => {
                        let plan = r.plan(info_hash, *file)?;
                        work = plan.as_ref().map(|p| p.work);
                        let title = plan
                            .and_then(|p| r.work(p.work).ok().flatten())
                            .map(|w| w.title)
                            .unwrap_or_default();
                        format!("Prepare {title}")
                    }
                };
                queue.push(QueueRow {
                    what,
                    work,
                    next_ms: queued.next_ms,
                    running: queued.running,
                    error: queued.last_error,
                });
            }
            // An episode told of keeps its Play whatever is followed now.
            let mut told_of = std::collections::HashMap::new();
            for catalog in notifications.iter().filter_map(|n| told_catalog(&n.key)) {
                if told_of.contains_key(&catalog) {
                    continue;
                }
                if let Some(saved) = r.catalog(catalog)?
                    && let Some(title) = torflix_store::TitleRef::of_catalog(&saved.title)
                {
                    told_of.insert(catalog, title);
                }
            }
            Ok(Read {
                told_of,
                shows: shows(r, profile, &device, allowed, fullscreen, now_ms())?,
                plans,
                queue,
                notifications,
                prepared,
                downloads: r.download_usage()?,
            })
        });
        self.measure_cache(cx);
        cx.spawn(async move |this, cx| {
            let read = reply.await;
            let _ = this.update(cx, |shell, cx| match read {
                Ok(read) if shell.profile.as_ref().map(|p| p.id) == Some(profile) => {
                    // Left before the rows came: nothing was read, and the
                    // tab counts it again.
                    if here && shell.page != Page::Activity {
                        shell.count_unread(cx);
                    }
                    let page = &mut shell.activity;
                    // The page says how long ago things were, by the minute.
                    let minute = now_ms() / 60_000;
                    let mut changed = !std::mem::replace(&mut page.loaded, true)
                        | take(&mut page.minute, minute)
                        | take(&mut page.shows, read.shows)
                        | take(&mut page.plans, read.plans)
                        | take(&mut page.told_of, read.told_of);
                    if !read.queue.iter().any(|q| q.running) {
                        changed |= page.live.take().is_some();
                    }
                    changed |= take(&mut page.queue, read.queue);
                    let mut notifications = read.notifications;
                    // Marked read once they are on the page in front of the
                    // viewer: left before, they stay unread.
                    let shown = here && shell.page == Page::Activity;
                    let mut listed_unread = Vec::new();
                    for n in &mut notifications {
                        if !n.read && shown {
                            page.fresh.insert(n.id);
                            listed_unread.push(n.id);
                        }
                        n.read = !page.fresh.contains(&n.id) && n.read;
                    }
                    if !listed_unread.is_empty() {
                        let marked = shell
                            .store
                            .run(move |r| r.read_listed_notifications(profile, &listed_unread));
                        cx.background_executor()
                            .spawn(async move {
                                if let Err(e) = marked.await {
                                    log::warn!("Cannot mark notifications read: {e:#}");
                                }
                            })
                            .detach();
                    }
                    // A read that overlapped an earlier one may have asked
                    // for fewer rows than that one marked read: what the
                    // page marked read stays listed until it is left.
                    let listed: std::collections::HashSet<i64> =
                        notifications.iter().map(|n| n.id).collect();
                    let kept = page.notifications.iter();
                    let kept = kept
                        .filter(|n| page.fresh.contains(&n.id) && !listed.contains(&n.id))
                        .cloned();
                    notifications.extend(kept);
                    notifications.sort_by_key(|n| std::cmp::Reverse((n.created_ms, n.id)));
                    changed |= take(&mut page.notifications, notifications)
                        | take(&mut page.usage.prepared, read.prepared)
                        | take(&mut page.usage.downloads, read.downloads);
                    if changed {
                        cx.notify();
                    }
                }
                Ok(_) => {}
                Err(e) => shell.unread("Activity could not be read.", &e, cx),
            });
            let _ = this.update(cx, |shell, cx| {
                shell.activity.loading.on = false;
                if let Some(opened) = shell.activity.loading.again.take() {
                    shell.reload_activity(opened && shell.page == Page::Activity, cx);
                }
            });
        })
        .detach();
    }

    /// Count how full the disk is. The rest of the page does not wait for it.
    fn measure_cache(&mut self, cx: &mut Context<Self>) {
        let measuring = &mut self.activity.measuring;
        if measuring.running {
            measuring.again = true;
            return;
        }
        measuring.running = true;
        measuring.times += 1;
        let folder = self.config.folder();
        let measured = cx
            .background_executor()
            .spawn(async move { Cache::usage_at(&folder) });
        cx.spawn(async move |this, cx| {
            let (idle, active) = measured.await.unwrap_or_else(|e| {
                log::warn!("Cannot measure the media cache: {e}");
                (0, 0)
            });
            let _ = this.update(cx, |shell, cx| {
                let usage = &mut shell.activity.usage;
                let known = (usage.idle, usage.active, usage.measured);
                (usage.idle, usage.active, usage.measured) = (idle, active, true);
                if known != (idle, active, true) {
                    cx.notify();
                }
            });
            cx.background_executor().timer(MEASURED_EVERY).await;
            let _ = this.update(cx, |shell, cx| {
                let measuring = &mut shell.activity.measuring;
                measuring.running = false;
                // Left meanwhile: the page measures as it opens.
                if std::mem::take(&mut measuring.again) && shell.page == Page::Activity {
                    shell.measure_cache(cx);
                }
            });
        })
        .detach();
    }

    /// Delete every cache entry not in use, prepared starts included.
    pub(crate) fn clear_cache(&mut self, cx: &mut Context<Self>) {
        let folder = self.config.folder();
        let cleared = cx.background_executor().spawn(async move {
            let (before, _) = Cache::usage_at(&folder)?;
            Cache::open(&folder, 0)?;
            let (after, _) = Cache::usage_at(&folder)?;
            std::io::Result::Ok((before.saturating_sub(after), after))
        });
        cx.spawn(async move |this, cx| {
            let cleared = cleared.await;
            let _ = this.update(cx, |shell, cx| {
                match cleared {
                    Ok((bytes, left)) => {
                        shell.activity.usage.idle = left;
                        shell.notice = format!(
                            "Cleared {} from the media cache. Episodes are saved ahead again later.",
                            style::size(bytes)
                        )
                        .into();
                    }
                    Err(e) => shell.report(format!("Cannot clear the media cache: {e}"), cx),
                }
                shell.background(BackgroundCommand::Recheck);
                shell.reload_activity(false, cx);
            });
        })
        .detach();
    }

    fn toggle_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paused = !self.device.background_paused;
        self.change_device(|d| d.background_paused = paused, window, cx);
        self.reload_activity(false, cx);
    }

    fn play_show(
        &mut self,
        work: torflix_core::WorkId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.card(work.0 as u64) {
            Some(card) => self.play_card(&card, window, cx),
            None => {
                self.notice = "That episode is not in the library yet".into();
                cx.notify();
            }
        }
    }

    /// What a notification's Play does: the episode it announced, or the
    /// download that finished, or the Downloads page when that is gone.
    fn notification_act(&self, n: &Notification) -> Option<Act> {
        let mut parts = n.key.split(':');
        match (parts.next()?, parts.next()?) {
            ("release" | "ready", _) => {
                let catalog = told_catalog(&n.key)?;
                let season: u32 = parts.next()?.parse().ok()?;
                let number: u32 = parts.next()?.parse().ok()?;
                let show = self
                    .activity
                    .shows
                    .iter()
                    .find(|s| s.follow.catalog == catalog);
                let saved = show.and_then(|show| {
                    show.work.filter(|_| {
                        show.next == Some((season, number)) && show.readiness.playable()
                    })
                });
                Some(match saved {
                    Some(work) => Act::Work(work),
                    None => Act::Open(Open {
                        title: show
                            .and_then(|show| show.title.clone())
                            .or_else(|| self.activity.told_of.get(&catalog).cloned())?,
                        catalog: Some(catalog),
                        episode: Some((season, number)),
                    }),
                })
            }
            ("download", id) => {
                let id: i64 = id.parse().ok()?;
                // Taken off the list since: its title may still play from
                // elsewhere, and there is no row to lead to.
                if self.download_removed(n) {
                    // Known by what it is: names can be shared.
                    let work: i64 = parts.next()?.parse().ok()?;
                    return self.card(work as u64)?.work.map(Act::Work);
                }
                // Its file moved or was deleted since: Downloads says so,
                // and has the way on.
                let plays = self.downloads.list.iter().any(|d| {
                    d.id == id
                        && d.state == torflix_core::policy::download::State::Complete
                        && d.work
                            .is_some_and(|work| self.card(work.0 as u64).is_some())
                });
                Some(match plays {
                    true => Act::Download(id),
                    false => Act::Downloads(id),
                })
            }
            _ => None,
        }
    }

    /// The page of the episode a notice told of.
    fn news_page(&self, n: &Notification) -> Option<Open> {
        let mut parts = n.key.split(':');
        if !matches!(parts.next()?, "ready" | "release") {
            return None;
        }
        let catalog = told_catalog(&n.key)?;
        let season: u32 = parts.nth(1)?.parse().ok()?;
        let number: u32 = parts.next()?.parse().ok()?;
        let title = self
            .activity
            .shows
            .iter()
            .find(|s| s.follow.catalog == catalog)
            .and_then(|show| show.title.clone())
            .or_else(|| self.activity.told_of.get(&catalog).cloned())?;
        Some(Open {
            title,
            catalog: Some(catalog),
            episode: Some((season, number)),
        })
    }

    /// The download a notice told of is not on the list any more.
    fn download_removed(&self, n: &Notification) -> bool {
        told_download(n).is_some_and(|id| {
            self.downloads.loaded && !self.downloads.list.iter().any(|d| d.id == id)
        })
    }

    /// The files of the download a notice told of are not where they were.
    fn download_missing(&self, n: &Notification) -> bool {
        told_download(n).is_some_and(|id| {
            self.downloads
                .list
                .iter()
                .any(|d| d.id == id && d.state == torflix_core::policy::download::State::Missing)
        })
    }

    /// What a notice says under its title: what it said then, unless that
    /// is not so any more.
    fn notice_body(&self, n: &Notification) -> SharedString {
        if self.download_removed(n) {
            // "Removed since" beside it says it.
            SharedString::default()
        } else if self.download_missing(n) {
            "Its file is not where it was saved. Downloads can find it again.".into()
        } else {
            n.body.clone().into()
        }
    }

    /// Where the episode a notice told of stands now, when the notice no
    /// longer says it: news is history, and its Play is for today.
    fn notice_now(&self, n: &Notification) -> Option<(String, style::Tone)> {
        if self.download_removed(n) {
            return Some(("Removed since".into(), style::Tone::Quiet));
        }
        if self.download_missing(n) {
            return Some(("File missing".into(), style::Tone::Caution));
        }
        let mut parts = n.key.split(':');
        let told_ready = match parts.next()? {
            "ready" => true,
            "release" => false,
            _ => return None,
        };
        let catalog = told_catalog(&n.key)?;
        let season: u32 = parts.nth(1)?.parse().ok()?;
        let number: u32 = parts.next()?.parse().ok()?;
        let show = self
            .activity
            .shows
            .iter()
            .find(|s| s.follow.catalog == catalog)?;
        match show.next {
            Some(next) if next == (season, number) => {
                if told_ready && show.readiness.playable() {
                    return None;
                }
                let said = of(show, now_ms());
                Some((said.short, said.tone))
            }
            Some((s, e)) if (s, e) > (season, number) => {
                Some((format!("You are at S{s} E{e}"), style::Tone::Quiet))
            }
            None if matches!(show.readiness, Readiness::CaughtUp) => {
                Some(("Caught up".into(), style::Tone::Quiet))
            }
            _ => None,
        }
    }

    fn act_on(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Work(work) => self.play_show(work, window, cx),
            Act::Open(open) => self.open_card(open, true, window, cx),
            Act::Download(id) => self.play_download(id, window, cx),
            Act::Downloads(id) => self.show_download(id, window, cx),
        }
    }

    fn activity_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" if self.activity.confirm_clear => {
                self.activity.confirm_clear = false;
                self.activity.focus.focus(window, cx);
                cx.notify();
            }
            "escape" if self.autoplay.is_some() => {
                self.cancel_autoplay(cx);
                self.restore_focus(window, cx);
            }
            // A focused button takes Enter itself.
            "enter" if self.autoplay.is_some() && self.activity.focus.is_focused(window) => {
                self.autoplay_now(window, cx)
            }
            "escape" | "backspace" => self.go_back(window, cx),
            "h" => self.show_home_fresh(window, cx),
            _ => {}
        }
    }

    /// One followed series: its artwork, its next episode, how ready that
    /// is in a pill and a sentence, and Play when it can start. `live` is
    /// what is arriving for it right now, when it is the one being saved.
    /// A pill that would only say the heading the row sits under again is
    /// left out.
    fn show_row(
        &mut self,
        index: usize,
        show: &Show,
        name: String,
        live: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let said = of(show, now_ms());
        let episode = match show.next {
            Some((season, number)) if show.episode.is_empty() => format!("S{season} E{number}"),
            Some((season, number)) => format!("S{season} E{number} · {}", show.episode),
            None => String::new(),
        };
        let left = show.left.map(|left| left.label()).unwrap_or_default();
        let mut detail = said.detail.clone();
        if let Some(from) = &show.moved_from {
            detail = format!("{detail} It moved from {from}.").trim().to_owned();
        }
        let heading = if episode.is_empty() {
            name.clone()
        } else {
            format!("{name} · {episode}")
        };
        let arriving = live.clone().unwrap_or_default();
        let saved_name = format!("{name}, start saved");
        let label = [
            heading.as_str(),
            said.short.as_str(),
            detail.as_str(),
            arriving.as_str(),
            left.as_str(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .map(|part| part.trim_end_matches('.'))
        .collect::<Vec<_>>()
        .join(". ");
        let scale = window.scale_factor();
        let art = self.posters.get(
            THUMB | show.follow.catalog as u64,
            show.title.as_ref().and_then(|t| t.poster.as_deref()),
            (THUMB_WIDTH * scale).round() as u32,
            (THUMB_HEIGHT * scale).round() as u32,
            cx,
        );
        let open = show.title.clone().map(|title| Open {
            title,
            catalog: Some(show.follow.catalog),
            episode: show.next,
        });
        // From the library when its start is saved, else by its page,
        // which finds the best source and plays it.
        let saved = show.work.filter(|_| {
            show.readiness.playable() || matches!(show.readiness, Readiness::Partial { .. })
        });
        let startable = matches!(
            group(&show.readiness),
            Group::Ready | Group::Preparing | Group::Available
        );
        // Out with no source that plays: Play can still look right now.
        let tryable =
            matches!(group(&show.readiness), Group::Replacing | Group::Waiting) && open.is_some();
        // The verb every other page uses for an episode that was started.
        let (verb, play) = match show.resumes {
            true => ("Resume", "▶ Resume"),
            false => ("Play", "▶ Play"),
        };
        // The heading says the state. The pill adds what the heading does
        // not ("19%" under "Getting ready"), or is left out.
        let under = headed(group(&show.readiness)).1;
        let pill = match said.short.strip_prefix(under) {
            Some("") => None,
            Some(more) if more.starts_with(" · ") => Some(more[" · ".len()..].to_owned()),
            _ if under == "Looking for a source" && said.short == "No source yet" => None,
            _ => Some(said.short.clone()),
        };
        let try_open = open.clone();
        let preparing = match show.readiness {
            Readiness::Preparing { done, total } if total > 0 => Some(done as f32 / total as f32),
            _ => None,
        };
        let page = open.clone();
        // Rows change places as the page is read again: a control that has
        // the keys goes with its series, not with its place.
        let which = show.follow.catalog as usize;
        // What starts something goes with the episode it starts: once the
        // series is at another, the keys on it are let go, and Enter never
        // plays what was not under them.
        let (season, number) = show.next.unwrap_or_default();
        let starts = move |what: &str| {
            SharedString::from(format!("activity-{what}-{which}-{season}-{number}"))
        };
        div()
            .id(("activity-show", which))
            .role(Role::ListItem)
            .aria_label(SharedString::from(label))
            .flex()
            .items_center()
            .gap_4()
            .p_3()
            .rounded_lg()
            .bg(rgb(style::ROW))
            .border_1()
            .border_color(rgb(style::ROW))
            .when_some(page, |row, open| {
                // Tab reaches the row as the pointer does: Enter opens the
                // title's page.
                style::tabbable(row)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(style::ROW_HOVER)))
                    .on_click(
                        cx.listener(move |this, _, w, cx| {
                            this.open_card(open.clone(), false, w, cx)
                        }),
                    )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(THUMB_WIDTH))
                    .h(px(THUMB_HEIGHT))
                    .rounded_md()
                    .overflow_hidden()
                    .bg(rgb(SURFACE))
                    .children(art.filling()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(name),
                    )
                    .when(!episode.is_empty(), |words| {
                        words.child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xd2d1e4))
                                .truncate()
                                .child(episode),
                        )
                    })
                    .when(!left.is_empty(), |words| {
                        words.child(div().text_xs().text_color(rgb(0xd2d1e4)).child(left))
                    })
                    .when(!detail.is_empty(), |words| {
                        words.child(div().text_xs().text_color(rgb(MUTED)).child(detail))
                    })
                    .when_some(live, |words, live| {
                        words.child(
                            div()
                                .debug_selector(|| "activity-arriving".into())
                                .text_xs()
                                .text_color(rgb(0xd2d1e4))
                                .child(live),
                        )
                    })
                    .when_some(preparing, |words, fraction| {
                        words.child(div().mt_1().w(px(220.)).max_w_full().child(
                            style::progress_said(
                                ("activity-progress", index),
                                saved_name,
                                fraction,
                                ACCENT,
                            ),
                        ))
                    }),
            )
            .when_some(pill, |row, short| {
                row.child(
                    style::pill(short, said.tone)
                        .debug_selector(move || format!("activity-pill-{index}")),
                )
            })
            .when(startable, |row| {
                row.child(
                    style::tab_button(starts("play"), play, true)
                        .aria_label(SharedString::from(format!("{verb} {heading}")))
                        .text_sm()
                        .on_click(cx.listener(move |this, _, w, cx| {
                            cx.stop_propagation();
                            match (saved, open.clone()) {
                                (Some(work), _) => this.play_show(work, w, cx),
                                (None, Some(open)) => this.open_card(open, true, w, cx),
                                (None, None) => {}
                            }
                        })),
                )
            })
            .when(tryable, |row| {
                row.child(
                    style::tab_button(starts("try"), "Try now", false)
                        .aria_label(SharedString::from(format!(
                            "Try now: look for a source of {heading} and play it"
                        )))
                        .text_sm()
                        .on_click(cx.listener(move |this, _, w, cx| {
                            cx.stop_propagation();
                            if let Some(open) = try_open.clone() {
                                this.open_card(open, true, w, cx);
                            }
                        })),
                )
            })
            .into_any_element()
    }

    pub(crate) fn activity_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let section = |id: &'static str, title: &'static str| {
            div()
                .id(id)
                .role(Role::Heading)
                .aria_level(2)
                .aria_label(title)
                .mt_2()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title)
        };
        // A line of text screen readers read too.
        let muted = |id: gpui::ElementId, text: String| {
            div()
                .id(id)
                .role(Role::Paragraph)
                .aria_label(SharedString::from(text.clone()))
                .text_sm()
                .text_color(rgb(MUTED))
                .child(text)
        };

        // Followed series, by what the viewer can do with each: watch it
        // now, wait for a source, wait for it to air.
        let shows = std::mem::take(&mut self.activity.shows);
        let mut names: std::collections::HashMap<&str, usize> = Default::default();
        for show in &shows {
            *names.entry(&show.follow.name).or_default() += 1;
        }
        let hold = self.activity.hold.clone();
        let named = |show: &Show| {
            let twice = names[show.follow.name.as_str()] > 1;
            match show.title.as_ref().and_then(|t| t.year).filter(|_| twice) {
                // Two series of one name are told apart by their year.
                Some(year) => format!("{} ({year})", show.follow.name),
                None => show.follow.name.clone(),
            }
        };
        // The episodes unread news is about.
        let unread: std::collections::HashSet<String> = self
            .activity
            .notifications
            .iter()
            .filter(|n| !n.read)
            .filter_map(|n| about(&n.key))
            .collect();
        let mut order: Vec<usize> = (0..shows.len()).collect();
        order.sort_by_key(|i| {
            // By the day it says, then the moment.
            let at = match shows[*i].readiness {
                Readiness::Scheduled { at_ms, date_only } => (air_day(at_ms, date_only), at_ms),
                Readiness::Unannounced => (jiff::civil::Date::MAX, i64::MAX),
                _ => (jiff::civil::Date::MIN, 0),
            };
            (group(&shows[*i].readiness), at)
        });
        let mut followed = div()
            .id("activity-shows")
            .role(Role::List)
            .aria_label("Followed series")
            .flex()
            .flex_col()
            .gap_2();
        // What is arriving right now is said on the row of the episode it
        // is for, so that episode is on the page once.
        let running = self
            .activity
            .queue
            .iter()
            .find(|q| q.running && q.what.starts_with("Prepare"))
            .cloned();
        // What a start that waits its turn waits behind.
        let ahead = running.as_ref().and_then(|q| {
            q.what
                .strip_prefix("Prepare the start of ")
                .map(str::to_owned)
        });
        let arriving = self
            .activity
            .live
            .as_ref()
            .map(|(_, done, total, rate)| progress_said(*done, *total, *rate));
        // Until it is ready the pill counts what playing at once needs, so
        // the line beside it gives the rate and no second count.
        let rate = self
            .activity
            .live
            .as_ref()
            .map(|(_, _, _, rate)| style::rate(*rate));
        // Rows far out of view are not made, unless something other than eyes
        // goes through them: Tab, once the keys are on something in the
        // page, or a screen reader.
        let seen = self.activity.focus.is_focused(window) && !window.is_a11y_active();
        let far = hold.far(&self.activity.scroll, seen);
        let rem = window.rem_size();
        #[cfg(test)]
        {
            self.activity.rows_built = 0;
        }
        let mut in_a_row = false;
        let mut last = None;
        let mut done = Vec::new();
        for (at, i) in order.into_iter().enumerate() {
            let show = &shows[i];
            let part = group(&show.readiness);
            if part == Group::Done {
                done.push((named(show), show.title.clone(), show.follow.catalog));
                continue;
            }
            let fetched = running
                .as_ref()
                .and_then(|q| q.work)
                .is_some_and(|work| show.work == Some(work));
            // An episode the unread news above already offers to play is
            // not offered again here, unless something is arriving for it
            // now; once read, it is listed here as before.
            let told = show.next.is_some_and(|(season, number)| {
                unread.contains(&format!("{}:{season}:{number}", show.follow.catalog))
            });
            if told && !fetched {
                continue;
            }
            if last != Some(part) {
                last = Some(part);
                let (id, title) = headed(part);
                followed = followed.child(section(id, title).mb_1());
            }
            let live = match (fetched, part) {
                // Another episode has the turn: which one, when one has.
                (false, Group::Preparing) if ahead.is_some() => ahead
                    .as_ref()
                    .map(|ahead| format!("Waiting its turn, after {ahead}")),
                // Part of it is there, and nothing is arriving right now.
                (false, Group::Preparing)
                    if matches!(show.readiness, Readiness::Preparing { .. }) =>
                {
                    Some("Waiting its turn".to_owned())
                }
                (false, _) => None,
                // Ready already: this is the rest of what was asked for.
                (true, Group::Ready) => Some(match &arriving {
                    Some(line) => format!("Saving more of it now · {line}"),
                    None => "Saving more of it now".to_owned(),
                }),
                (true, _) => Some(match &rate {
                    Some(rate) => format!("Being saved now · {rate}"),
                    None => "Being saved now".to_owned(),
                }),
            };
            in_a_row |= fetched;
            let which = format!("show-{}", show.follow.catalog);
            if let Some(height) = far.gap(&which, at, rem * 5.) {
                followed = followed.child(hold.gap(which, height));
                continue;
            }
            #[cfg(test)]
            {
                self.activity.rows_built += 1;
            }
            let row = self.show_row(i, show, named(show), live, window, cx);
            followed = followed.child(hold.part(which, row));
        }
        if !done.is_empty() {
            // Nothing waits there, and each is still a press from its page.
            let shows = done.into_iter().enumerate().map(|(i, (name, title, id))| {
                let Some(title) = title else {
                    return muted(format!("caught-up-{i}").into(), name).into_any_element();
                };
                button_style(false)
                    .id(SharedString::from(format!("caught-up-{i}")))
                    .debug_selector(move || format!("caught-up-{i}"))
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("{name}, caught up")))
                    .text_sm()
                    .py_1()
                    .child(name)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let open = Open {
                            title: title.clone(),
                            catalog: Some(id),
                            episode: None,
                        };
                        this.open_card(open, false, window, cx)
                    }))
                    .into_any_element()
            });
            followed = followed.child(
                div()
                    .mt_2()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(muted("activity-caught-up".into(), "Caught up".into()))
                    .children(shows),
            );
        }
        drop(names);
        self.activity.shows = shows;
        let page = &self.activity;
        if page.shows.is_empty() && page.loaded {
            followed = followed.child(muted(
                "no-follows".into(),
                "You follow no series yet. Open a series in Discover and choose Follow to hear \
                 of new episodes and have them ready to play."
                    .into(),
            ));
        }

        // What is being fetched right now, or why nothing is.
        let paused = self.device.background_paused;
        // A preparation that has no row above (another profile's series)
        // is said here instead.
        let running = running.filter(|_| !in_a_row).map(|row| {
            row.what
                .trim_start_matches("Prepare the start of ")
                .to_owned()
        });
        let now = match (&page.live, running) {
            (Some((_, done, total, rate)), Some(title)) => Some((
                format!("Getting ready: {title}"),
                progress_said(*done, *total, *rate),
                Some(if *total == 0 {
                    0.
                } else {
                    *done as f32 / *total as f32
                }),
            )),
            (None, Some(title)) => Some((
                format!("Getting ready: {title}"),
                "Starting".to_owned(),
                Some(0.),
            )),
            _ if paused => Some((
                "Background work is paused".to_owned(),
                "Nothing is looked for or saved ahead until you resume it.".to_owned(),
                None,
            )),
            _ => None,
        };
        let now = now.map(|(title, line, fraction)| {
            div()
                .id("activity-live")
                .debug_selector(|| "activity-live".into())
                .role(Role::Status)
                .aria_label(SharedString::from(format!("{title}. {line}")))
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .rounded_lg()
                .bg(rgb(style::PANEL))
                .border_1()
                .border_color(rgb(if paused { style::CAUTION } else { SURFACE }))
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .when_some(fraction, |now, fraction| {
                    now.child(style::progress_said(
                        "activity-now-progress",
                        "Under way now",
                        fraction,
                        ACCENT,
                    ))
                })
                .child(div().text_sm().text_color(rgb(MUTED)).child(line))
        });

        let clock = now_ms();
        let mut notifications = div()
            .id("activity-notifications")
            .role(Role::List)
            .aria_label("New notifications")
            .flex()
            .flex_col()
            .gap_2();
        // What was read before stays, under a heading of its own.
        let mut older = div()
            .id("activity-notifications-earlier")
            .role(Role::List)
            .aria_label("Earlier notifications")
            .flex()
            .flex_col()
            .gap_2();
        // One row an episode: the newest news of it, with what came before
        // ("New episode", then "Ready to play") on a line under it.
        let mut rows: Vec<(usize, Notification, Vec<Notification>)> = Vec::new();
        let mut episodes: std::collections::HashMap<String, usize> = Default::default();
        for (i, n) in page.notifications.iter().enumerate() {
            match about(&n.key) {
                Some(episode) => match episodes.get(&episode) {
                    Some(&at) => rows[at].2.push(n.clone()),
                    None => {
                        episodes.insert(episode, rows.len());
                        rows.push((i, n.clone(), Vec::new()));
                    }
                },
                None => rows.push((i, n.clone(), Vec::new())),
            }
        }
        // An episode with anything unread is new, its older news with it.
        let (mut fresh, mut earlier) = (false, false);
        for (at, (i, n, before)) in rows.into_iter().enumerate() {
            let n = &n;
            let read = n.read && before.iter().all(|e| e.read);
            match read {
                true => earlier = true,
                false => fresh = true,
            }
            // By what it is about, not its place: newer news moves it down.
            let which = about(&n.key).unwrap_or_else(|| n.key.clone());
            let what = format!("notification-{which}");
            if let Some(height) = far.gap(&what, at, rem * 3.5) {
                let gap = hold.gap(what, height);
                match read {
                    true => older = older.child(gap),
                    false => notifications = notifications.child(gap),
                }
                continue;
            }
            let before = before
                .iter()
                .map(|e| {
                    let what = e.title.split(": ").next().unwrap_or(&e.title);
                    format!("{what}, {}", ago(e.created_ms, clock))
                })
                .collect::<Vec<_>>()
                .join(" · ");
            let before = (!before.is_empty()).then(|| format!("Earlier: {before}"));
            let act = self.notification_act(n);
            let now = self.notice_now(n);
            let body = self.notice_body(n);
            // The rest of the row leads to the episode's page.
            let page = self.news_page(n);
            let new = if read { "" } else { "New · " };
            let text = format!(
                "{new}{} · {}{}{}{}",
                when(n.created_ms, false),
                n.title,
                match body.is_empty() {
                    true => String::new(),
                    false => format!(" · {body}"),
                },
                now.as_ref()
                    .map(|(now, _)| format!(". Now: {now}"))
                    .unwrap_or_default(),
                before
                    .as_ref()
                    .map(|b| format!(". {b}"))
                    .unwrap_or_default()
            );
            let row = (
                read,
                div()
                    .id(SharedString::from(format!("notification-{which}")))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(text))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(rgb(style::ROW))
                    .border_1()
                    .border_color(rgb(style::ROW))
                    .when_some(page, |row, open| {
                        style::tabbable(row)
                            .debug_selector(move || format!("notification-row-{i}"))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(style::ROW_HOVER)))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.open_card(open.clone(), false, w, cx)
                            }))
                    })
                    // New since the page was last opened.
                    .child(
                        div()
                            .flex_none()
                            .size(px(7.))
                            .rounded_full()
                            .when(!read, |dot| dot.bg(rgb(ACCENT))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .when(!read, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .child(n.title.clone()),
                            )
                            .when(!body.is_empty(), |words| {
                                words.child(div().text_xs().text_color(rgb(MUTED)).child(body))
                            })
                            .when_some(before, |words, before| {
                                words.child(
                                    div().text_xs().text_color(rgb(style::FAINT)).child(before),
                                )
                            }),
                    )
                    .when_some(now, |row, (now, tone)| {
                        row.child(
                            style::pill(now, tone)
                                .flex_none()
                                .debug_selector(move || format!("notification-now-{i}")),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(style::FAINT))
                            .child(ago(n.created_ms, clock)),
                    )
                    .when_some(act, |row, act| {
                        let (text, said) = match act {
                            Act::Downloads(_) => (
                                "Open Downloads",
                                format!("Open Downloads. {} is not there any more", n.title),
                            ),
                            _ => ("▶ Play", format!("Play {}", n.title)),
                        };
                        let id = SharedString::from(format!("notification-play-{which}"));
                        row.child(
                            style::tab_button(id, text, false)
                                .debug_selector(move || format!("notification-play-{i}"))
                                .aria_label(SharedString::from(said))
                                .text_sm()
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    cx.stop_propagation();
                                    this.act_on(act.clone(), w, cx);
                                })),
                        )
                    }),
            );
            match row {
                (true, row) => older = older.child(hold.part(what, row)),
                (false, row) => notifications = notifications.child(hold.part(what, row)),
            }
        }
        if page.notifications.is_empty() && page.loaded {
            notifications = notifications.child(muted(
                "no-notifications".into(),
                "Nothing new yet. New episodes of the series you follow show up here.".into(),
            ));
        }

        // Nothing at all: the empty line sits where the news would.
        let (notifications_first, notifications_later) = if fresh {
            (notifications, earlier.then_some(older))
        } else if earlier {
            (div().id("activity-notifications-none"), Some(older))
        } else {
            (div().id("activity-notifications-none"), Some(notifications))
        };
        let later_heading = if earlier {
            "Earlier notifications"
        } else {
            "New for you"
        };

        let usage = page.usage;
        let target = self.config.limit.unwrap_or(self.device.cache_limit_mib) << 20;
        let total = usage.idle + usage.active;
        let mut space = div()
            .id("activity-usage")
            .role(Role::Status)
            .aria_label("Disk usage")
            .flex()
            .flex_col()
            .gap_2()
            .child(div().w(px(320.)).max_w_full().child(style::progress_said(
                "activity-usage-share",
                "Share of the space used",
                if target == 0 {
                    0.
                } else {
                    total as f32 / target as f32
                },
                0x8a88a6,
            )))
            .child(muted(
                "usage-cache".into(),
                match usage.measured {
                    true => format!(
                        "Media cache: {} of {}. Episodes saved ahead hold {} of it.",
                        style::size(total),
                        style::size(target),
                        style::size(usage.prepared.min(total))
                    ),
                    false => format!("Media cache: counting, of {}.", style::size(target)),
                },
            ));
        if usage.active > 0 && total > target {
            space = space.child(muted(
                "usage-over".into(),
                format!(
                    "Over its limit by {} while a title plays or is made ready. It shrinks back \
                     when that stops.",
                    style::size(total - target)
                ),
            ));
        }
        space = space.child(muted(
            "usage-downloads".into(),
            format!(
                "Downloads: {}, kept apart from the cache and never cleared by it.",
                style::size(usage.downloads)
            ),
        ));

        let button = |id: &'static str, label: &'static str, text: &'static str| {
            button_style(false)
                .debug_selector(move || id.to_owned())
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .text_sm()
                .child(text)
        };
        // Clearing discards what is saved ahead: it says how much, and
        // what that costs, before it is done.
        let idle = usage.idle;
        let prepared = usage.prepared.min(idle);
        let clear = if page.confirm_clear {
            let said = match prepared {
                0 => format!(
                    "Delete {} of cached video? Titles still play; they load from their sources again.",
                    style::size(idle)
                ),
                _ => format!(
                    "Delete {} of cached video, {} of it saved ahead? Those episodes load from \
                     their sources until they are saved again.",
                    style::size(idle),
                    style::size(prepared)
                ),
            };
            // The question wraps in the column; the answers sit under it.
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .id("activity-clear-question")
                        .debug_selector(|| "activity-clear-question".into())
                        .role(Role::Alert)
                        .aria_label(SharedString::from(said.clone()))
                        .w_full()
                        .text_sm()
                        .child(said),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button_style(false)
                                .id("activity-clear-confirm")
                                .debug_selector(|| "activity-clear-confirm".into())
                                .role(Role::Button)
                                .aria_label(SharedString::from(format!(
                                    "Delete {} of cached video",
                                    style::size(idle)
                                )))
                                .text_sm()
                                .text_color(rgb(style::CAUTION))
                                .child(format!("Delete {}", style::size(idle)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.activity.confirm_clear = false;
                                    this.clear_cache(cx);
                                })),
                        )
                        .child(
                            button("activity-clear-keep", "Keep the cache", "Keep it")
                                .track_focus(&page.keep_focus)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.activity.confirm_clear = false;
                                    this.activity.focus.focus(window, cx);
                                    cx.notify();
                                })),
                        ),
                )
        } else if idle == 0 {
            // Nothing saved ahead: there is no question to ask.
            div().flex().child(
                style::unavailable(
                    "activity-clear",
                    "Nothing to clear",
                    "The media cache holds no video now",
                )
                .debug_selector(|| "activity-clear-empty".into()),
            )
        } else {
            div().flex().child(
                button(
                    "activity-clear",
                    "Clear the media cache, episodes saved ahead included",
                    "Clear media cache",
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.activity.confirm_clear = true;
                    this.activity.keep_focus.focus(window, cx);
                    cx.notify();
                })),
            )
        };
        let pause = if paused {
            "Resume background work"
        } else {
            "Pause background work"
        };

        // What the background queue holds, for when something looks stuck.
        let unfolded = page.show_tasks;
        let mut tasks = div().flex().flex_col().gap_1();
        if unfolded {
            for (i, plan) in page.plans.iter().enumerate() {
                let state = match plan.state {
                    PlanState::Waiting => "waiting",
                    PlanState::Running => "being saved",
                    PlanState::Ready => "ready",
                    PlanState::Partial => "partly saved",
                    PlanState::Stale => "cleared from the cache",
                    PlanState::Failed => "failed",
                };
                let mut line = format!(
                    "{} of {} · {state} · {}",
                    if plan.whole { "All" } else { "Start" },
                    plan.title,
                    style::size(plan.bytes)
                );
                if let Some(error) = &plan.error {
                    line.push_str(&format!(" · {error}"));
                }
                tasks = tasks.child(muted(("plan", i).into(), line));
            }
            for (i, row) in page.queue.iter().enumerate() {
                let due = if row.running {
                    "running now".to_owned()
                } else if row.next_ms <= clock {
                    "due".to_owned()
                } else {
                    format!("next {}", when(row.next_ms, false))
                };
                let mut line = format!("{} · {due}", row.what);
                if let Some(error) = &row.error {
                    line.push_str(&format!(" · last try: {error}"));
                }
                tasks = tasks.child(muted(("queued", i).into(), line));
            }
            if page.queue.is_empty() && page.loaded {
                tasks = tasks.child(muted("queue-empty".into(), "Nothing queued".into()));
            }
        }
        let tasks = div()
            .id("activity-queue")
            .role(Role::List)
            .aria_label("Background queue")
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div().flex().child(
                    style::quiet(
                        "activity-tasks",
                        if unfolded {
                            "Hide background tasks ▴"
                        } else {
                            "Show background tasks ▾"
                        },
                    )
                    .debug_selector(|| "activity-tasks".into())
                    .aria_expanded(unfolded)
                    .text_sm()
                    .px_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.activity.show_tasks = !this.activity.show_tasks;
                        cx.notify();
                    })),
                ),
            )
            .child(tasks);

        let offer = self.offer_line(cx);
        let header = self.page_header("activity", "Activity".into(), SharedString::default(), cx);
        div()
            .id("activity")
            .key_context("Activity")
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
            .aria_label("Activity")
            .track_focus(&self.activity.focus)
            .on_key_down(cx.listener(Self::activity_key))
            .size_full()
            .flex()
            .flex_col()
            .child(self.nav_bar(window, cx))
            .child(
                header.child(
                    button("activity-pause", pause, pause)
                        .on_click(cx.listener(|this, _, w, cx| this.toggle_background(w, cx))),
                ),
            )
            .children(offer)
            .child(
                hold.over(
                    &self.activity.scroll,
                    Vec::new(),
                    div()
                        .id("activity-scroll")
                        .flex_1()
                        .overflow_y_scroll()
                        .track_scroll(&self.activity.scroll)
                        .px_6()
                        .pb_6()
                        .child(
                            // As wide as Home and Discover, and starting where
                            // they start.
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap_3()
                                // Unread notifications, which the badge
                                // counted, come first.
                                .when(fresh, |list| {
                                    list.child(section(
                                        "activity-notifications-heading",
                                        "New for you",
                                    ))
                                    .child(notifications_first)
                                })
                                .children(now)
                                .child(followed)
                                .children(notifications_later.map(|n| {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_3()
                                        .child(section("activity-earlier-heading", later_heading))
                                        .child(n)
                                }))
                                .child(hold.part("storage", section("activity-space", "Storage")))
                                .child(space)
                                .child(clear)
                                .child(hold.part("tasks", tasks)),
                        ),
                ),
            )
            .into_any_element()
    }
}

/// The download a notice told of.
fn told_download(n: &Notification) -> Option<i64> {
    let id = n.key.strip_prefix("download:")?;
    id.split(':').next()?.parse().ok()
}

/// The poster cache's ID space for the Activity page's thumbnails.
const THUMB: u64 = 1 << 61;
const THUMB_WIDTH: f32 = 46.;
const THUMB_HEIGHT: f32 = 69.;

/// What the viewer can do with a followed series' next episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    /// Its start is saved: it plays at once.
    Ready,
    /// It has a source, and its start is being saved so it starts at once.
    Preparing,
    /// It has a source, which starts a few seconds after Play.
    Available,
    /// Its source gave out, and another is being looked for.
    Replacing,
    /// It has aired and no source plays yet.
    Waiting,
    /// It has not aired.
    Coming,
    /// Nothing is left to watch.
    Done,
}

/// A group's heading, in the words the pills under it use: its element's
/// name and what it says.
fn headed(part: Group) -> (&'static str, &'static str) {
    match part {
        Group::Ready => ("activity-ready", "Ready to play"),
        Group::Preparing => ("activity-preparing", "Getting ready"),
        Group::Available => ("activity-available", "Available"),
        Group::Replacing => ("activity-replacing", "Finding another source"),
        Group::Waiting => ("activity-waiting", "Looking for a source"),
        Group::Coming | Group::Done => ("activity-coming", "Coming up"),
    }
}

fn group(readiness: &Readiness) -> Group {
    if crate::ui::status::replacing(readiness) {
        return Group::Replacing;
    }
    match readiness {
        Readiness::Preparing { .. } | Readiness::Partial { .. } => Group::Preparing,
        Readiness::Waiting(why) if why == "queued" => Group::Preparing,
        Readiness::Ready { .. } | Readiness::Downloaded => Group::Ready,
        Readiness::Found { .. } | Readiness::Waiting(_) | Readiness::Stale => Group::Available,
        Readiness::Searching { .. } | Readiness::Unavailable(_) => Group::Waiting,
        Readiness::Scheduled { .. } | Readiness::Unannounced => Group::Coming,
        Readiness::CaughtUp => Group::Done,
    }
}

/// A moment in local time: "Tue 14 Jan, 21:00", or the day alone.
pub fn when(ms: i64, date_only: bool) -> String {
    let Ok(at) = jiff::Timestamp::from_millisecond(ms) else {
        return String::new();
    };
    let local = at.to_zoned(jiff::tz::TimeZone::system());
    let format = if date_only {
        "%a %-d %b"
    } else {
        "%a %-d %b, %H:%M"
    };
    local.strftime(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An episode whose start is being saved, or waits its turn to be, is
    /// getting ready: not among the ones ready to watch, and not among the
    /// ones waiting for a source.
    #[test]
    fn an_episode_getting_ready_has_its_own_group() {
        let preparing = Readiness::Preparing {
            done: 10,
            total: 100,
        };
        assert!(group(&preparing) == Group::Preparing);
        assert!(group(&Readiness::Waiting("queued".into())) == Group::Preparing);
        assert!(
            group(&Readiness::Ready {
                seconds: 60,
                whole: false
            }) == Group::Ready
        );
        // A source that is known and not saved ahead is not called ready.
        let found = Readiness::Found {
            release: String::new(),
        };
        assert!(group(&found) == Group::Available);
        assert!(Group::Ready < Group::Preparing && Group::Preparing < Group::Available);
        let slow = "Too slow to play: its swarm sends 2.3 of the 15.2 Mbit/s it needs";
        // A source that gave out is said apart from an episode nobody has
        // found a source for yet, in the words its pill uses.
        assert!(group(&Readiness::Unavailable(slow.into())) == Group::Replacing);
        let none = "No source was found for this episode yet";
        assert!(group(&Readiness::Unavailable(none.into())) == Group::Waiting);
    }
}
