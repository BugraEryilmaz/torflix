//! The Activity page: each followed series' next episode and how ready it
//! is, the preparation running now, the background queue with its errors,
//! notifications, and where the disk space goes, with controls to pause
//! background work and clear the media cache.

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, Role, ScrollHandle,
    SharedString, Window, div, prelude::*, px, rgb,
};
use torflix_core::policy::follow::Readiness;
use torflix_core::policy::jobs::Job;
use torflix_store::{Notification, PlanState, now_ms};
use torflix_torrent::Cache;

use crate::background::Command as BackgroundCommand;
use crate::background::readiness::{Show, shows};
use crate::ui::card::{ACCENT, MUTED, SURFACE};
use crate::ui::home::{Page, Shell, button_style};

/// One queued background job, described for the page.
#[derive(Clone, Debug, PartialEq)]
pub struct QueueRow {
    pub what: String,
    pub next_ms: i64,
    pub running: bool,
    pub error: Option<String>,
}

/// One prepared start, described for the page.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanRow {
    pub title: String,
    pub state: PlanState,
    pub bytes: u64,
    pub error: Option<String>,
}

/// Where the disk space goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Cache entries not in use.
    pub idle: u64,
    /// Cache entries in use by playback or a preparation.
    pub active: u64,
    /// Space prepared starts hold in the cache.
    pub prepared: u64,
    /// Downloads, kept apart from the cache.
    pub downloads: u64,
}

pub struct ActivityPage {
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    pub shows: Vec<Show>,
    pub plans: Vec<PlanRow>,
    pub queue: Vec<QueueRow>,
    pub notifications: Vec<Notification>,
    pub usage: Usage,
    /// The running preparation: info hash, done, total and rate.
    pub live: Option<(String, u64, u64, u64)>,
    pub loaded: bool,
}

impl ActivityPage {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            shows: Vec::new(),
            plans: Vec::new(),
            queue: Vec::new(),
            notifications: Vec::new(),
            usage: Usage::default(),
            live: None,
            loaded: false,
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

/// Everything the page shows, read on the store's worker.
struct Read {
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
        self.page = Page::Activity;
        self.activity.focus.focus(window, cx);
        self.reload_activity(true, cx);
    }

    /// Background work changed something.
    pub(crate) fn background_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            // Up Next, Newly Available and Coming Soon follow schedules and finds.
            Page::Home => self.refresh(None, window, cx),
            Page::Activity => self.reload_activity(false, cx),
            Page::Discover => self.load_following(cx),
            _ => {}
        }
    }

    /// Read the page again. Opening it marks notifications read.
    pub(crate) fn reload_activity(&mut self, opened: bool, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let device = self.device.clone();
        let allowed = device.torrents_allowed || !self.config.peers.is_empty();
        let reply = self.store.run(move |r| {
            let notifications = r.notifications(profile, 20)?;
            if opened {
                r.read_notifications(profile)?;
            }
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
                    error: plan.error,
                });
            }
            let mut queue = Vec::new();
            for queued in r.jobs()? {
                let name = |catalog: i64| -> anyhow::Result<String> {
                    Ok(r.catalog(catalog)?
                        .map(|c| c.title.name)
                        .unwrap_or_else(|| "a removed title".into()))
                };
                let what = match &queued.job {
                    Job::Schedule(catalog) => format!("Check {}'s schedule", name(*catalog)?),
                    Job::Lookup {
                        catalog,
                        season,
                        number,
                    } => format!("Look for {} S{season:02}E{number:02}", name(*catalog)?),
                    Job::Feed(label) => format!("Check the feed “{label}”"),
                    Job::Prepare { info_hash, file } => {
                        let title = r
                            .plan(info_hash, *file)?
                            .and_then(|p| r.work(p.work).ok().flatten())
                            .map(|w| w.title)
                            .unwrap_or_default();
                        format!("Prepare the start of {title}")
                    }
                };
                queue.push(QueueRow {
                    what,
                    next_ms: queued.next_ms,
                    running: queued.running,
                    error: queued.last_error,
                });
            }
            Ok(Read {
                shows: shows(r, profile, &device, allowed, now_ms())?,
                plans,
                queue,
                notifications,
                prepared,
                downloads: r.download_usage()?,
            })
        });
        let folder = self.config.folder();
        let measured = cx
            .background_executor()
            .spawn(async move { Cache::usage_at(&folder) });
        cx.spawn(async move |this, cx| {
            let read = reply.await;
            let (idle, active) = measured.await.unwrap_or_else(|e| {
                log::warn!("Cannot measure the media cache: {e}");
                (0, 0)
            });
            let _ = this.update(cx, |shell, cx| match read {
                Ok(read) if shell.profile.as_ref().map(|p| p.id) == Some(profile) => {
                    let page = &mut shell.activity;
                    page.shows = read.shows;
                    page.plans = read.plans;
                    if !read.queue.iter().any(|q| q.running) {
                        page.live = None;
                    }
                    page.queue = read.queue;
                    page.notifications = read.notifications;
                    page.usage = Usage {
                        idle,
                        active,
                        prepared: read.prepared,
                        downloads: read.downloads,
                    };
                    page.loaded = true;
                    cx.notify();
                }
                Ok(_) => {}
                Err(e) => shell.report(format!("Cannot read activity: {e:#}"), cx),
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
            std::io::Result::Ok(before.saturating_sub(after))
        });
        cx.spawn(async move |this, cx| {
            let cleared = cleared.await;
            let _ = this.update(cx, |shell, cx| {
                match cleared {
                    Ok(bytes) => {
                        shell.notice = format!(
                            "Cleared {} from the media cache. Prepared starts are prepared again later.",
                            human(bytes)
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
        match self.find(work.0 as u64) {
            Some((shelf, item)) => self.play(shelf, item, window, cx),
            None => {
                self.notice = "That episode is not in the library yet".into();
                cx.notify();
            }
        }
    }

    fn activity_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event.keystroke.key.as_str(), "escape" | "backspace" | "h") {
            self.show_home(window, cx);
        }
    }

    fn show_row(&self, index: usize, show: &Show, cx: &mut Context<Self>) -> AnyElement {
        let episode = match show.next {
            Some((season, number)) if show.episode.is_empty() => {
                format!("S{season:02}E{number:02}")
            }
            Some((season, number)) => format!("S{season:02}E{number:02} · {}", show.episode),
            None => String::new(),
        };
        let mut status = describe(&show.readiness);
        if let Some(from) = &show.moved_from {
            status.push_str(&format!(" · moved from {from}"));
        }
        let heading = if episode.is_empty() {
            show.follow.name.clone()
        } else {
            format!("{} · {episode}", show.follow.name)
        };
        let label = format!("{heading}. {status}");
        let play = show.work.filter(|_| {
            show.readiness.playable() || matches!(show.readiness, Readiness::Partial { .. })
        });
        div()
            .id(("activity-show", index))
            .role(Role::ListItem)
            .aria_label(SharedString::from(label))
            .flex()
            .items_center()
            .gap_4()
            .p_3()
            .rounded_md()
            .bg(rgb(SURFACE))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(heading))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(if show.readiness.playable() {
                                ACCENT
                            } else {
                                MUTED
                            }))
                            .child(status),
                    ),
            )
            .when_some(play, |row, work| {
                row.child(
                    button_style(false)
                        .id(("activity-play", index))
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!("Play {}", show.follow.name)))
                        .hover(|s| s.border_color(rgb(ACCENT)))
                        .text_sm()
                        .on_click(cx.listener(move |this, _, w, cx| this.play_show(work, w, cx)))
                        .child("Play"),
                )
            })
            .into_any_element()
    }

    pub(crate) fn activity_view(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = &self.activity;
        let section = |id: &'static str, title: &'static str| {
            div()
                .id(id)
                .role(Role::Heading)
                .aria_level(2)
                .aria_label(title)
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

        let mut followed = div()
            .id("activity-shows")
            .role(Role::List)
            .aria_label("Followed series")
            .flex()
            .flex_col()
            .gap_2();
        for (i, show) in page.shows.iter().enumerate() {
            followed = followed.child(self.show_row(i, show, cx));
        }
        if page.shows.is_empty() && page.loaded {
            followed = followed.child(muted(
                "no-follows".into(),
                "No followed series. Open a series in Discover and choose Follow to hear of new \
                 episodes and have their starts prepared."
                    .into(),
            ));
        }

        let page = &self.activity;
        let transfer = match (
            &page.live,
            page.queue
                .iter()
                .find(|q| q.running && q.what.starts_with("Prepare")),
        ) {
            (Some((_, done, total, rate)), Some(row)) => format!(
                "{} · {} of {} · {:.1} Mbit/s",
                row.what,
                human(*done),
                human(*total),
                *rate as f64 / 1e6
            ),
            (_, Some(row)) => format!("{} · starting", row.what),
            _ if self.device.background_paused => "Background work is paused".into(),
            _ if self.session.is_some() => "Preparations wait while something plays".into(),
            _ => "No preparation is running".into(),
        };

        let mut plans = div()
            .id("activity-plans")
            .role(Role::List)
            .aria_label("Prepared starts")
            .flex()
            .flex_col()
            .gap_1();
        for (i, plan) in page.plans.iter().enumerate() {
            let state = match plan.state {
                PlanState::Waiting => "waiting",
                PlanState::Running => "preparing",
                PlanState::Ready => "ready",
                PlanState::Partial => "partly prepared",
                PlanState::Stale => "cleared from the cache",
                PlanState::Failed => "failed",
            };
            let mut line = format!("{} · {state} · {}", plan.title, human(plan.bytes));
            if let Some(error) = &plan.error {
                line.push_str(&format!(" · {error}"));
            }
            plans = plans.child(muted(("plan", i).into(), line));
        }

        let now = now_ms();
        let mut queue = div()
            .id("activity-queue")
            .role(Role::List)
            .aria_label("Background queue")
            .flex()
            .flex_col()
            .gap_1();
        for (i, row) in page.queue.iter().enumerate() {
            let when = if row.running {
                "running now".to_owned()
            } else if row.next_ms <= now {
                "due".to_owned()
            } else {
                format!("next {}", when(row.next_ms, false))
            };
            let mut line = format!("{} · {when}", row.what);
            if let Some(error) = &row.error {
                line.push_str(&format!(" · last try: {error}"));
            }
            queue = queue.child(muted(("queued", i).into(), line));
        }
        if page.queue.is_empty() && page.loaded {
            queue = queue.child(muted("queue-empty".into(), "Nothing queued".into()));
        }

        let mut notifications = div()
            .id("activity-notifications")
            .role(Role::List)
            .aria_label("Notifications")
            .flex()
            .flex_col()
            .gap_1();
        for (i, n) in page.notifications.iter().enumerate() {
            let text = format!("{} · {} · {}", when(n.created_ms, false), n.title, n.body);
            notifications = notifications.child(
                div()
                    .id(("notification", i))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(text.clone()))
                    .text_sm()
                    .when(!n.read, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(text),
            );
        }
        if page.notifications.is_empty() && page.loaded {
            notifications = notifications.child(muted(
                "no-notifications".into(),
                "No notifications yet".into(),
            ));
        }

        let usage = page.usage;
        let target = self.config.limit.unwrap_or(self.device.cache_limit_mib) << 20;
        let mut space = div()
            .id("activity-usage")
            .role(Role::Status)
            .aria_label("Disk usage")
            .flex()
            .flex_col()
            .gap_1()
            .child(muted(
                "usage-cache".into(),
                format!(
                    "Media cache: {} of its {} target, of which prepared starts hold {}.",
                    human(usage.idle + usage.active),
                    human(target),
                    human(usage.prepared.min(usage.idle + usage.active))
                ),
            ));
        let total = usage.idle + usage.active;
        if usage.active > 0 && total > target {
            space = space.child(muted(
                "usage-over".into(),
                format!(
                "Over the target by {} while a title plays or is prepared. It shrinks back when \
                 that stops.",
                human(total - target)
            ),
            ));
        }
        space = space.child(muted(
            "usage-downloads".into(),
            format!(
                "Downloads: {}, kept apart from the cache and never cleared by it.",
                human(usage.downloads)
            ),
        ));

        let paused = self.device.background_paused;
        let button = |id: &'static str, label: &'static str, text: &'static str| {
            button_style(false)
                .debug_selector(move || id.to_owned())
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .hover(|s| s.border_color(rgb(ACCENT)))
                .text_sm()
                .child(text)
        };
        let controls = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                button(
                    "activity-pause",
                    if paused {
                        "Resume background work"
                    } else {
                        "Pause background work"
                    },
                    if paused {
                        "Resume background work"
                    } else {
                        "Pause background work"
                    },
                )
                .on_click(cx.listener(|this, _, w, cx| this.toggle_background(w, cx))),
            )
            .child(
                button(
                    "activity-clear",
                    "Clear the media cache, prepared starts included",
                    "Clear media cache",
                )
                .on_click(cx.listener(|this, _, _, cx| this.clear_cache(cx))),
            );

        div()
            .id("activity")
            .key_context("Activity")
            .role(Role::Main)
            .aria_label("Activity")
            .track_focus(&self.activity.focus)
            .on_key_down(cx.listener(Self::activity_key))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .px_6()
                    .py_4()
                    .border_b_1()
                    .border_color(rgb(SURFACE))
                    .child(
                        button_style(false)
                            .id("activity-back")
                            .role(Role::Button)
                            .aria_label("Back to Home")
                            .aria_keyshortcuts("Escape")
                            .on_click(cx.listener(|this, _, w, cx| this.show_home(w, cx)))
                            .child("‹ Home"),
                    )
                    .child(
                        div()
                            .id("activity-heading")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label("Activity")
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Activity"),
                    )
                    .child(
                        div()
                            .id("activity-notice")
                            .role(Role::Status)
                            .aria_label(self.notice.clone())
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(0xff956b))
                            .child(self.notice.clone()),
                    ),
            )
            .child(
                div()
                    .id("activity-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.activity.scroll)
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .max_w(px(960.))
                    .child(section("activity-following", "Following"))
                    .child(followed)
                    .child(section("activity-transfer", "Preparing"))
                    .child(
                        div()
                            .id("activity-live")
                            .role(Role::Status)
                            .aria_label(SharedString::from(transfer.clone()))
                            .text_sm()
                            .child(transfer),
                    )
                    .child(plans)
                    .child(controls)
                    .child(section("activity-space", "Disk space"))
                    .child(space)
                    .child(section("activity-queue-heading", "Queue"))
                    .child(queue)
                    .child(section("activity-notifications-heading", "Notifications"))
                    .child(notifications),
            )
            .into_any_element()
    }
}

/// A readiness for the page, with dates in local time.
pub fn describe(readiness: &Readiness) -> String {
    match readiness {
        Readiness::Scheduled { at_ms, date_only } => format!("Airs {}", when(*at_ms, *date_only)),
        Readiness::Searching {
            checked_ms: Some(at),
        } => format!(
            "Aired · looking for a source, last checked {}",
            when(*at, false)
        ),
        Readiness::Found { release } => format!("Source found · {release}"),
        other => other.label(),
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

pub fn human(bytes: u64) -> String {
    const MB: f64 = 1_000_000.;
    if bytes as f64 >= 1000. * MB {
        format!("{:.1} GB", bytes as f64 / (1000. * MB))
    } else {
        format!("{:.0} MB", bytes as f64 / MB)
    }
}
