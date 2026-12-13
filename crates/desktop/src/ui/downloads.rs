//! The Downloads page and the queue behind it: one download runs at a time,
//! pausing keeps what has arrived, and removing a shared download only
//! deletes files when the last profile keeping it asks for that.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, PathPromptOptions, Role,
    ScrollHandle, SharedString, Window, div, prelude::*, px, relative, rgb,
};
use torflix_core::policy::download::{Removal, State};
use torflix_store::{Download, Released};
use torflix_torrent::{Cancel, Downloaded};

use crate::downloads::{self, Stopped};
use crate::ui::card::{ACCENT, MUTED, SURFACE};
use crate::ui::home::{Page, Shell, button_style};
use crate::ui::settings::size;

/// Progress reaches the page at most this often.
const REPORT: Duration = Duration::from_millis(500);
/// And the database this often, so a restart resumes near where it was.
const SAVE: Duration = Duration::from_secs(5);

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
    scroll: ScrollHandle,
    pub list: Vec<Download>,
    pub usage: u64,
    /// The running download's latest progress.
    pub live: Option<(i64, Downloaded)>,
    job: Option<Job>,
    /// The library was read at least once.
    loaded: bool,
}

impl DownloadsPage {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            list: Vec::new(),
            usage: 0,
            live: None,
            job: None,
            loaded: false,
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
        self.page = Page::Downloads;
        self.downloads.focus.focus(window, cx);
        self.check_downloads(false, cx);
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
        let reply = self
            .store
            .run(|r| Ok((r.downloads()?, r.download_usage()?)));
        cx.spawn(async move |this, cx| {
            let read = reply.await;
            let _ = this.update(cx, |shell, cx| match read {
                Ok((list, usage)) => {
                    shell.downloads.list = list;
                    shell.downloads.usage = usage;
                    shell.downloads.loaded = true;
                    shell.pump_downloads(cx);
                    cx.notify();
                }
                Err(e) => shell.report(format!("Cannot read downloads: {e:#}"), cx),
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
                        human(d.size),
                        d.root.display()
                    )
                    .into(),
                    Ok((d, false)) if d.state == State::Complete => {
                        format!("“{title}” is already downloaded, and now kept for you too").into()
                    }
                    Ok(_) => format!("“{title}” is already downloading").into(),
                    Err(e) => format!("Cannot download: {e:#}").into(),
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
            // Background preparations wait while a download runs.
            let _foreground = background.as_ref().map(|b| b.foreground());
            let (mut reported, mut saved) = (Instant::now() - REPORT, Instant::now());
            let result = downloads::run(&store, &config, &device, &next, &cancel, |progress| {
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
                let (title, owners) = self
                    .downloads
                    .list
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| (d.title.clone(), d.owners.clone()))
                    .unwrap_or_default();
                let (state, error) = match *result {
                    Ok(_) => {
                        self.notice = format!("Downloaded “{title}”").into();
                        self.background(crate::background::Command::Downloaded {
                            id,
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

    /// Let this profile's copy go. Files are deleted only when `delete` is
    /// set and no other profile keeps it.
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
                        format!("Removed “{}”, but {e}", r.download.title).into()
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
                    },
                    (Err(e), _) => format!("Cannot remove the download: {e:#}").into(),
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
                        shell.notice = match result {
                            Ok(()) => "Found it. It plays from there now".into(),
                            Err(e) => format!("Cannot update the download: {e:#}").into(),
                        };
                        shell.reload_downloads(cx);
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    fn downloads_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event.keystroke.key.as_str(), "escape" | "backspace" | "h") {
            self.show_home(window, cx);
        }
    }

    fn download_row(&self, d: &Download, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let me = self.profile.as_ref().map(|p| p.id);
        let others = d.owners.iter().filter(|p| Some(**p) != me).count();
        let live = self
            .downloads
            .live
            .as_ref()
            .filter(|(id, _)| *id == d.id)
            .map(|(_, p)| p);
        let done = live.map_or(d.usage(), |p| p.verified);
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
                .hover(|s| s.border_color(rgb(ACCENT)))
                .text_sm()
                .child(text)
        };
        let title = d.title.clone();
        let mut actions = div().flex().flex_wrap().gap_2();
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
                    .child(
                        button("cancel", "Cancel", format!("Cancel downloading {title}")).on_click(
                            cx.listener(move |this, _, _, cx| this.remove_download(id, true, cx)),
                        ),
                    );
            }
            State::Paused | State::Failed => {
                actions = actions
                    .child(
                        button("resume", "Resume", format!("Resume downloading {title}")).on_click(
                            cx.listener(move |this, _, _, cx| this.resume_download(id, cx)),
                        ),
                    )
                    .child(
                        button("cancel", "Cancel", format!("Cancel downloading {title}")).on_click(
                            cx.listener(move |this, _, _, cx| this.remove_download(id, true, cx)),
                        ),
                    );
            }
            State::Missing => {
                actions = actions
                    .child(
                        button("locate", "Locate…", format!("Show where {title} is now")).on_click(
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
                            cx.listener(move |this, _, _, cx| this.remove_download(id, true, cx)),
                        ),
                    );
                }
            }
        }
        let status = match (d.state, live) {
            (State::Running, Some(p)) => p.status.clone(),
            (State::Running, None) => "Starting".into(),
            (State::Failed | State::Missing, _) => d.error.clone().unwrap_or_default(),
            _ => String::new(),
        };
        let owners = match (d.owners.is_empty(), others) {
            (true, _) => "Kept by no profile. Delete its files when you no longer need them".into(),
            (false, 0) => String::new(),
            (false, 1) => "Another profile keeps it too".into(),
            (false, n) => format!("{n} other profiles keep it too"),
        };
        let percent = (fraction * 100.).floor();
        div()
            .id(SharedString::from(format!("download-{id}")))
            .role(Role::ListItem)
            .aria_label(SharedString::from(
                format!("{title}, {}, {percent}%. {owners}", d.state.label())
                    .trim_end_matches(". ")
                    .to_owned(),
            ))
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_lg()
            .bg(rgb(0x16152a))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.clone()),
                    )
                    .child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                        "{} · {} of {}",
                        d.state.label(),
                        human(done),
                        human(d.size)
                    ))),
            )
            .child(
                div()
                    .h(px(4.))
                    .w_full()
                    .rounded_full()
                    .bg(rgb(0x2c2b3d))
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .w(relative(fraction as f32))
                            .bg(rgb(ACCENT)),
                    ),
            )
            .when(!status.is_empty(), |row| {
                row.child(div().text_sm().text_color(rgb(0xff956b)).child(status))
            })
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(d.dir().display().to_string()),
            )
            .when(!owners.is_empty(), |row| {
                row.child(div().text_xs().text_color(rgb(MUTED)).child(owners))
            })
            .child(actions)
    }

    pub(crate) fn downloads_view(
        &mut self,
        _window: &mut Window,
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
        for d in &shown {
            list = list.child(self.download_row(d, cx));
        }
        if shown.is_empty() && self.downloads.loaded {
            list = list.child(div().text_color(rgb(MUTED)).child(
                "Nothing downloaded yet. Select a torrent title on Home and press W to download it \
                 for offline viewing.",
            ));
        }
        let usage = format!(
            "Downloads take {} on this computer, kept apart from the {} media cache.",
            human(self.downloads.usage),
            size(self.config.limit.unwrap_or(self.device.cache_limit_mib))
        );
        div()
            .id("downloads")
            .key_context("Downloads")
            .role(Role::Main)
            .aria_label("Downloads")
            .track_focus(&self.downloads.focus)
            .on_key_down(cx.listener(Self::downloads_key))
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
                            .id("downloads-back")
                            .role(Role::Button)
                            .aria_label("Back to Home")
                            .aria_keyshortcuts("Escape")
                            .on_click(cx.listener(|this, _, w, cx| this.show_home(w, cx)))
                            .child("‹ Home"),
                    )
                    .child(
                        div()
                            .id("downloads-heading")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label("Downloads")
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Downloads"),
                    )
                    .child(
                        div()
                            .id("downloads-notice")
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
                    .id("downloads-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.downloads.scroll)
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .id("downloads-usage")
                            .role(Role::Status)
                            .aria_label(SharedString::from(usage.clone()))
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(usage),
                    )
                    .child(list),
            )
            .into_any_element()
    }
}

fn human(bytes: u64) -> String {
    const GIB: f64 = (1u64 << 30) as f64;
    const MIB: f64 = (1u64 << 20) as f64;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else {
        format!("{:.0} MiB", b / MIB)
    }
}
