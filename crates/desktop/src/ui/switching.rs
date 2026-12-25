//! Switching a playing title to another saved source: the Sources panel,
//! the compatibility check, opening and warming the target on a worker,
//! and saving the new source only once the player confirms it plays.
//!
//! The player owns the transaction. It keeps the old file until the new
//! one shows its first frame at the confirmed time, and reopens the old one
//! if anything fails. This side never marks progress during a switch: the
//! player reports no time until it settles.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use gpui::{
    AnyElement, Context, FontWeight, Role, SharedString, Toggled, Window, div, prelude::*, rgb,
};
use torflix_core::WorkId;
use torflix_core::policy::switch::{Compat, Cut, compatibility};
use torflix_player::{Request, Switch, SwitchStatus};
use torflix_store::SavedSource;
use torflix_torrent::Cancel;

use crate::sources::{self, Keep, Origin};
use crate::subtitles;
use crate::ui::card::MUTED;
use crate::ui::home::{Shell, button_style};
use crate::ui::style;

/// The target is warmed for at most this long before the switch starts.
const WARM_BUDGET: Duration = Duration::from_secs(12);
/// The player rolls back if the target shows no frame within this.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Numbers switch requests, so the player's status names the request it
/// describes and an earlier switch's status is never taken for this one.
static REQUESTS: AtomicU64 = AtomicU64::new(1);

/// A switch being opened or sent to the player, not yet confirmed or
/// rolled back.
pub struct Pending {
    /// The label the player reports this request by.
    pub token: String,
    /// What the viewer reads.
    pub label: String,
    pub info_hash: String,
    pub file: usize,
    /// Known once the target's metainfo is read.
    pub origin: Option<Origin>,
    /// The subtitle delays remembered for the target, read with it.
    pub delays: Vec<(String, i64)>,
    /// Stops opening it, and leaves what plays alone.
    pub cancel: Cancel,
    /// Set by whichever comes first: the viewer calling it off, or the
    /// player being handed the source. The other then does nothing.
    pub settled: Arc<AtomicBool>,
}

/// How a switch came out, said where the viewer is: over the picture, or
/// in the Sources panel while it is open.
pub struct Came {
    pub said: SharedString,
    pub failed: bool,
    /// What the engine or the player said, behind Details.
    pub detail: Option<SharedString>,
    pub open: bool,
    /// Takes it off the picture after a while.
    _gone: gpui::Task<()>,
}

/// A switch that worked is said this long, and one that did not this long.
const SAID: Duration = Duration::from_secs(4);
const FAILED: Duration = Duration::from_secs(15);

/// Why a switch did not happen, in a viewer's words.
fn not_switched(why: &str) -> String {
    let plain = sources::plain(why);
    let plain = plain.split(": ").next().unwrap_or(&plain);
    format!(
        "Could not switch: {}. This one plays on.",
        plain.trim_end_matches('.')
    )
}

/// Where reading the title's saved sources stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Read {
    #[default]
    Asked,
    Done,
    Failed,
}

/// A session's sources and switch state.
pub struct Switcher {
    pub sender: mpsc::Sender<Request>,
    pub keep: Keep,
    /// What plays now. Known once the session has opened it.
    pub origin: Option<Origin>,
    pub sources: Vec<SavedSource>,
    pub read: Read,
    /// A source waiting for the viewer to confirm a different cut.
    pub confirm: Option<(usize, String)>,
    pub pending: Option<Pending>,
    /// The player's switch generation last seen.
    pub generation: u64,
    /// The runtime of the current source was saved.
    pub recorded: bool,
    pub status: SharedString,
    pub came: Option<Came>,
    /// Stops opening or warming a target.
    pub cancel: Cancel,
    /// A source just found for this title, by info hash and file: the
    /// player switches to it once the sources are read again.
    pub want: Option<(String, usize)>,
}

impl Switcher {
    pub fn new(sender: mpsc::Sender<Request>) -> Self {
        Self {
            sender,
            keep: Keep::default(),
            origin: None,
            sources: Vec::new(),
            read: Read::default(),
            confirm: None,
            pending: None,
            generation: 0,
            recorded: false,
            status: SharedString::default(),
            came: None,
            cancel: Cancel::new(),
            want: None,
        }
    }
}

/// How to switch, given what is known of the two cuts.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// Continue at the confirmed time. The player still checks the runtime.
    SameTime,
    /// The viewer confirmed another cut: start it from the beginning.
    FromStart,
    /// It may be another cut. Say why and ask.
    Ask(String),
}

/// `deferrable` says the only doubt is a runtime not known yet, with the
/// same edition on both sides.
fn plan(compat: &Compat, deferrable: bool, different_cut: bool) -> Plan {
    match compat {
        Compat::Compatible => Plan::SameTime,
        // The viewer agreed to another cut, perhaps after the player found
        // a runtime the store does not know yet.
        _ if different_cut => Plan::FromStart,
        // The player checks a runtime not known yet as soon as the new file
        // opens, and rolls back rather than jump to another cut. It cannot
        // see an edition, so a different or unknown edition always asks.
        Compat::Uncertain(_) if deferrable => Plan::SameTime,
        Compat::Uncertain(why) | Compat::Incompatible(why) => Plan::Ask(why.clone()),
    }
}

/// Whether a rollback reason is the player's runtime check.
fn is_runtime_gap(reason: &str) -> bool {
    reason.starts_with("The runtimes differ")
}

/// The source and runtime a saved source describes.
pub(crate) fn cut(source: &SavedSource, measured: Option<f64>) -> Cut {
    Cut {
        edition: source.edition.clone(),
        duration: measured.or(source.duration_ms.map(|ms| ms as f64 / 1000.)),
        episode: None,
    }
}

/// How a source row describes itself.
pub fn describe(source: &SavedSource) -> String {
    let mut parts = vec![if source.quality.is_empty() {
        "Unknown quality".to_owned()
    } else {
        source.quality.clone()
    }];
    parts.push(format!("{:.1} GB", source.size as f64 / 1e9));
    if let Some(ms) = source.duration_ms {
        parts.push(format!("{} min", ms / 60_000));
    }
    if let Some(rate) = source.rate_bps {
        parts.push(format!(
            "checked at {:.1} Mbit/\u{2060}s",
            rate as f64 / 1e6
        ));
    }
    parts.join(" · ")
}

/// The words of how a switch came out, and what is behind Details.
fn came_said(came: &Came) -> gpui::Stateful<gpui::Div> {
    div()
        .id("switch-came")
        .debug_selector(|| "switch-came".into())
        .role(match came.failed {
            true => Role::Alert,
            false => Role::Status,
        })
        .aria_label(came.said.clone())
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .when(came.failed, |said| said.text_color(rgb(style::WARNING)))
                .child(came.said.clone()),
        )
        .when_some(came.detail.clone().filter(|_| came.open), |said, detail| {
            said.child(
                div()
                    .id("switch-came-detail")
                    .role(Role::Paragraph)
                    .aria_label(detail.clone())
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(detail),
            )
        })
}

impl Shell {
    fn session_work(&self) -> Option<WorkId> {
        self.session.as_ref()?.saving.as_ref().map(|s| s.work)
    }

    /// Say how a switch came out, for a while.
    pub(crate) fn switch_came(
        &mut self,
        said: String,
        why: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let failed = why.is_some();
        let gone = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(if failed { FAILED } else { SAID })
                .await;
            let _ = this.update(cx, |shell, cx| {
                if let Some(session) = shell.session.as_mut() {
                    // Being read, it stays.
                    if session.switcher.came.as_ref().is_some_and(|c| !c.open) {
                        session.switcher.came = None;
                    }
                }
                cx.notify();
            });
        });
        if let Some(session) = self.session.as_mut() {
            session.switcher.status = SharedString::default();
            session.switcher.came = Some(Came {
                said: said.into(),
                failed,
                detail: why.map(Into::into),
                open: false,
                _gone: gone,
            });
        }
        cx.notify();
    }

    /// How a switch came out, over the picture: in the Sources panel while
    /// that is open.
    pub(crate) fn switch_came_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.panel == Some(crate::ui::controls::Panel::Sources) || self.switching().is_some() {
            return None;
        }
        let came = self.session.as_ref()?.switcher.came.as_ref()?;
        let actions = came.failed.then(|| {
            div()
                .flex()
                .flex_wrap()
                .justify_center()
                .gap_2()
                .child(
                    style::tab_button("switch-other", "Try another source", false)
                        .debug_selector(|| "switch-other".into())
                        .text_sm()
                        .aria_keyshortcuts("O")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_panel(crate::ui::controls::Panel::Sources, window, cx)
                        })),
                )
                .children(self.came_details(cx))
        });
        Some(
            crate::ui::motion::fade(
                "switch-came-in",
                came_said(came)
                    .max_w(gpui::px(520.))
                    .px_5()
                    .py_3()
                    .rounded_xl()
                    .bg(gpui::rgba(0x100f1cf0))
                    .occlude()
                    .items_center()
                    .children(actions),
            )
            .into_any_element(),
        )
    }

    /// The button that shows what was said of a failed switch.
    fn came_details(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let came = self.session.as_ref()?.switcher.came.as_ref()?;
        came.detail.as_ref()?;
        Some(
            style::tab_button(
                "switch-details",
                if came.open { "Hide details" } else { "Details" },
                false,
            )
            .text_sm()
            .aria_expanded(came.open)
            .on_click(cx.listener(|this, _, _, cx| {
                let came = this.session.as_mut().and_then(|s| s.switcher.came.as_mut());
                if let Some(came) = came {
                    came.open = !came.open;
                }
                cx.notify();
            })),
        )
    }

    /// Read the playing title's saved sources for the panel.
    pub(crate) fn load_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(work), Some(id)) = (self.session_work(), self.session.as_ref().map(|s| s.id))
        else {
            return;
        };
        if let Some(session) = self.session.as_mut()
            && session.switcher.read == Read::Failed
        {
            session.switcher.read = Read::Asked;
        }
        let reply = self.store.run(move |r| r.sources(work));
        cx.spawn_in(window, async move |this, cx| {
            let found = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                let Some(session) = shell.session.as_mut().filter(|s| s.id == id) else {
                    return;
                };
                match found {
                    Ok(sources) => {
                        session.switcher.sources = sources;
                        session.switcher.read = Read::Done;
                        // A source found for it from its page: switch now.
                        let wanted = session.switcher.want.take().and_then(|(hash, file)| {
                            session.switcher.sources.iter().position(|s| {
                                s.info_hash.eq_ignore_ascii_case(&hash) && s.file == file
                            })
                        });
                        if let Some(index) = wanted {
                            shell.switch_to(index, false, window, cx);
                        }
                    }
                    Err(e) => {
                        log::warn!("Cannot read the saved sources: {e:#}");
                        session.switcher.read = Read::Failed;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Switch to saved source `index`. `different_cut` is the viewer's
    /// confirmation that it may start from the beginning.
    pub(crate) fn switch_to(
        &mut self,
        index: usize,
        different_cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let limit = self.config.limit.unwrap_or(self.device.cache_limit_mib);
        let (config, device, store) =
            (self.config.clone(), self.device.clone(), self.store.clone());
        let opening = self.opening();
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let switcher = &mut session.switcher;
        let Some(target) = switcher.sources.get(index).cloned() else {
            return;
        };
        if switcher.pending.is_some() {
            switcher.status = "A switch is already in progress".into();
            cx.notify();
            return;
        }
        // Nothing was shown yet, whatever position is known by now, so there
        // is no moment to carry over: the title opens again from the other
        // source.
        if !target.current && (opening || session.state.time.is_none()) {
            self.open_from(target, window, cx);
            return;
        }
        let Some(current_origin) = switcher.origin.clone() else {
            switcher.status = "Wait until playback has started".into();
            cx.notify();
            return;
        };
        if target.current {
            switcher.status = "That source is playing now".into();
            cx.notify();
            return;
        }
        let Some(time) = session.state.time else {
            switcher.status = "Wait until playback shows a position".into();
            cx.notify();
            return;
        };
        let current = switcher.sources.iter().find(|s| s.current);
        let (from, to) = (
            current.map(|c| cut(c, session.state.duration)),
            cut(&target, None),
        );
        let deferrable = from.as_ref().is_some_and(|from| {
            from.edition == to.edition && (from.duration.is_none() || to.duration.is_none())
        });
        let compat = match &from {
            Some(from) => compatibility(from, &to),
            None => Compat::Uncertain("The current source is unknown".into()),
        };
        let same_time = match plan(&compat, deferrable, different_cut) {
            Plan::SameTime => true,
            Plan::FromStart => false,
            Plan::Ask(why) => {
                switcher.confirm = Some((index, why));
                // Asked in the panel, which may be closed: the source was
                // chosen on the title's page.
                self.panel = Some(crate::ui::controls::Panel::Sources);
                cx.notify();
                return;
            }
        };
        switcher.confirm = None;
        switcher.came = None;
        let label = describe(&target);
        let token = format!("switch-{}", REQUESTS.fetch_add(1, Ordering::Relaxed));
        switcher.status = format!("Switching to {label}").into();
        let info_hash = target.info_hash.clone();
        let file = target.file;
        let (cancel, settled) = (Cancel::new(), Arc::new(AtomicBool::new(false)));
        switcher.pending = Some(Pending {
            token: token.clone(),
            label: label.clone(),
            info_hash: info_hash.clone(),
            file,
            origin: None,
            delays: Vec::new(),
            cancel: cancel.clone(),
            settled: settled.clone(),
        });
        let keep = switcher.keep.clone();
        let sender = switcher.sender.clone();
        // What takes the picture back if the switch fails lasts as long as
        // the session, not as the switch.
        let session_cancel = switcher.cancel.clone();
        let duration = session.state.duration;
        let id = session.id;
        let (send, receive) = async_channel::bounded(1);
        let hash = info_hash.clone();
        let media = subtitles::media_key(Some(&info_hash), file, None);
        let worker_token = token.clone();
        let background = self.background.clone();
        std::thread::spawn(move || {
            // The next episode's preparation lets go of the engine first: it
            // may be reading the very torrent this one goes on with. So does a
            // transfer that a session which began with a file did not wait for.
            let _foreground = background.as_ref().map(|b| b.foreground());
            let opened = store
                .run_blocking(move |r| Ok((r.metainfo(&hash)?, r.subtitle_delays(&media)?)))
                .map_err(|e| format!("{e:#}"))
                .and_then(|(metainfo, delays)| {
                    let origin = Origin::Torrent {
                        info_hash: info_hash.clone(),
                        metainfo: Arc::new(metainfo),
                        file,
                    };
                    let mut source =
                        sources::open_origin(&origin, &config, &device, limit, &keep, &cancel)?;
                    let at = if same_time { time } else { 0. };
                    sources::warm(&mut source, at, duration, WARM_BUDGET, &cancel)?;
                    Ok((origin, delays, source))
                });
            let (origin, delays, source) = match opened {
                Ok(opened) if !cancel.is_cancelled() && !settled.swap(true, Ordering::AcqRel) => {
                    opened
                }
                Ok(_) => return,
                Err(e) => {
                    let _ = send.send_blocking(Err(e));
                    return;
                }
            };
            // Before the player has it, so the commit knows what plays.
            let _ = send.send_blocking(Ok((origin, delays)));
            let rollback = {
                let (keep, cancel) = (keep.clone(), session_cancel);
                Box::new(move || {
                    sources::open_origin(&current_origin, &config, &device, limit, &keep, &cancel)
                })
            };
            let switch = Switch {
                source,
                rollback,
                same_time,
                allow_different_cut: !same_time,
                label: worker_token,
                timeout: SWITCH_TIMEOUT,
            };
            if sender.send(switch.into()).is_err() {
                // The session ended while the target opened.
                sources::release(&keep);
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(sent) = receive.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |shell, _, cx| {
                let Some(session) = shell.session.as_mut().filter(|s| s.id == id) else {
                    return;
                };
                let switcher = &mut session.switcher;
                let Some(pending) = switcher.pending.as_mut().filter(|p| p.token == token) else {
                    return;
                };
                match sent {
                    Ok((origin, delays)) => {
                        pending.origin = Some(origin);
                        pending.delays = delays;
                        switcher.status = format!("Switching to {label}").into();
                    }
                    Err(e) => {
                        switcher.pending = None;
                        shell.switch_came(not_switched(&e), Some(e), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Whether the switch under way can still be called off: the player has
    /// not been handed the other source yet.
    pub(crate) fn switch_waits(&self) -> bool {
        let pending = self
            .session
            .as_ref()
            .and_then(|s| s.switcher.pending.as_ref());
        pending.is_some_and(|p| p.origin.is_none())
    }

    /// Call the switch off: what plays goes on, and another can be chosen.
    pub(crate) fn cancel_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(switcher) = self.session.as_mut().map(|s| &mut s.switcher) else {
            return;
        };
        let Some(pending) = switcher
            .pending
            .take_if(|p| !p.settled.swap(true, Ordering::AcqRel))
        else {
            return;
        };
        pending.cancel.cancel();
        switcher.status = SharedString::default();
        self.player_focus.focus(window, cx);
        cx.notify();
    }

    /// The way to call it off, beside what says it is under way.
    pub(crate) fn switch_cancel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.switch_waits().then(|| {
            crate::ui::style::tabbable(crate::ui::style::button("switch-cancel", "Cancel", false))
                .debug_selector(|| "switch-cancel".into())
                .aria_label("Cancel the switch and keep the current source")
                .text_sm()
                .py_1()
                .on_click(cx.listener(|this, _, window, cx| this.cancel_switch(window, cx)))
        })
    }

    /// The title still opening opens from `target` instead: this source is
    /// given up, and the player stays, saying so.
    fn open_from(&mut self, target: SavedSource, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(work), Some(id)) = (self.session_work(), self.session.as_ref().map(|s| s.id))
        else {
            return;
        };
        if let Some(session) = self.session.as_mut() {
            session.switcher.status = format!("Opening {}", describe(&target)).into();
        }
        let reply = self
            .store
            .run(move |r| r.use_source(work, &target.info_hash, target.file));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.session.as_ref().map(|s| s.id) != Some(id) {
                    return;
                }
                match saved {
                    Ok(_) => {
                        shell.panel = None;
                        shell.after_stop = crate::ui::home::AfterStop::Again;
                        shell.perform(torflix_player::Action::Quit, window, cx);
                    }
                    Err(e) => shell.report(format!("Cannot save the new source: {e:#}"), cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Follow the player's switch state: save the new source once it plays,
    /// report a rollback, and save the measured runtime.
    pub(crate) fn follow_switch(
        &mut self,
        state: &torflix_player::Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let work = self.session_work();
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let switcher = &mut session.switcher;
        if state.generation != switcher.generation {
            // Another file loaded: a switch or a rollback. The time moved
            // without a seek the viewer made.
            switcher.generation = state.generation;
            session.watch.seeked();
            switcher.recorded = false;
            session.bars = Default::default();
        }
        let ours = |label: &str| switcher.pending.as_ref().is_some_and(|p| p.token == label);
        match &state.switch {
            SwitchStatus::Switched {
                label,
                from,
                to,
                seconds,
            } if ours(label) => {
                let pending = switcher.pending.take().expect("checked above");
                log::info!("Switched at {from:.2} s to {to:.2} s in {seconds:.2} s");
                switcher.origin = pending.origin;
                session.captions.moved(
                    subtitles::media_key(Some(&pending.info_hash), pending.file, None),
                    pending.delays,
                );
                // Streaming now, maybe after a download: guard the cache drive.
                if session.space.is_none() {
                    session.space = Some(crate::ui::playback::SpaceGuard::new(
                        self.config.folder(),
                        self.device.free_space_floor_mib.saturating_mul(1 << 20),
                    ));
                }
                let said = format!("Now playing {}", pending.label);
                self.switch_came(said, None, cx);
                if let Some(work) = work {
                    let (hash, file) = (pending.info_hash, pending.file);
                    let reply = self.store.run(move |r| r.use_source(work, &hash, file));
                    cx.spawn_in(window, async move |this, cx| {
                        let saved = reply.await;
                        let _ = this.update_in(cx, |shell, window, cx| match saved {
                            Ok(_) => shell.load_sources(window, cx),
                            Err(e) => {
                                shell.report(format!("Cannot save the new source: {e:#}"), cx)
                            }
                        });
                    })
                    .detach();
                }
            }
            SwitchStatus::RolledBack { label, reason } if ours(label) => {
                let pending = switcher.pending.take().expect("checked above");
                // The player found another runtime once the file opened. Ask,
                // as for a runtime known up front, instead of failing again.
                if is_runtime_gap(reason)
                    && let Some(index) = switcher
                        .sources
                        .iter()
                        .position(|s| s.info_hash == pending.info_hash && s.file == pending.file)
                {
                    switcher.confirm = Some((index, reason.clone()));
                    switcher.status = SharedString::default();
                    self.panel = Some(crate::ui::controls::Panel::Sources);
                    self.chrome.panel_on = None;
                } else {
                    self.switch_came(not_switched(reason), Some(reason.clone()), cx);
                }
            }
            _ => {}
        }
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let switcher = &mut session.switcher;
        if !switcher.recorded
            && switcher.pending.is_none()
            && let (
                Some(duration),
                Some(Origin::Torrent {
                    info_hash, file, ..
                }),
            ) = (state.duration.filter(|d| *d > 0.), &switcher.origin)
        {
            switcher.recorded = true;
            let (hash, file) = (info_hash.clone(), *file);
            let ms = (duration * 1000.) as u64;
            let reply = self.store.run(move |r| r.record_duration(&hash, file, ms));
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = reply.await {
                        log::warn!("Cannot save the runtime: {e:#}");
                    }
                })
                .detach();
        }
    }

    pub(crate) fn sources_panel(
        &mut self,
        cursor: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let keys = self.panel_keys(true);
        let session = self.session.as_ref().expect("a session");
        let switcher = &session.switcher;
        let busy = switcher.pending.is_some();
        let mut list = div()
            .on_children_prepainted(self.chrome.panel_rows.record())
            .id("sources-list")
            .role(Role::RadioGroup)
            .aria_label("Sources")
            .flex()
            .flex_col()
            .gap_2();
        for (index, source) in switcher.sources.iter().enumerate() {
            let text = describe(source);
            let on = source.current;
            list = list.child(
                crate::ui::style::chip_style(on)
                    .id(("source-option", index))
                    .role(Role::RadioButton)
                    .aria_label(SharedString::from(format!(
                        "{text}{}",
                        match (on, busy) {
                            (true, _) => ", playing",
                            (_, true) => ", not until the switch under way is done",
                            _ => "",
                        }
                    )))
                    // Not to be chosen while a switch is under way.
                    .when(busy && !on, |b| b.opacity(0.55).cursor_default())
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .aria_selected(cursor == Some(index))
                    .when(cursor == Some(index), |b| {
                        b.border_color(rgb(crate::ui::style::FOCUS))
                            .aria_active_descendant()
                    })
                    .when(!busy && !on, |b| {
                        b.on_click(cx.listener(move |this, _, window, cx| {
                            this.switch_to(index, false, window, cx)
                        }))
                    })
                    .child(div().child(text))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if on {
                                crate::ui::style::CHOSEN_TEXT
                            } else {
                                MUTED
                            }))
                            .truncate()
                            .child(source.path.clone()),
                    ),
            );
        }
        match switcher.read {
            Read::Done if switcher.sources.is_empty() => {
                list = list.child(
                    div()
                        .text_color(rgb(MUTED))
                        .child("This title has one source so far."),
                );
            }
            Read::Asked if switcher.sources.is_empty() => {
                list = list.child(
                    crate::ui::motion::waiting(
                        "sources-reading-ring",
                        "Reading its saved sources…",
                        0xffffff,
                    )
                    .id("sources-reading")
                    .debug_selector(|| "sources-reading".into())
                    .role(Role::Status)
                    .aria_label("Reading its saved sources")
                    .text_color(rgb(MUTED)),
                );
            }
            Read::Failed => {
                list = list.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("sources-unread")
                                .role(Role::Alert)
                                .aria_label("Its saved sources could not be read.")
                                .text_color(rgb(style::CAUTION))
                                .child("Its saved sources could not be read."),
                        )
                        .child(
                            style::tab_button("sources-again", "Try again", false)
                                .debug_selector(|| "sources-again".into())
                                .aria_label("Read its saved sources again")
                                .text_sm()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.load_sources(window, cx);
                                    cx.notify();
                                })),
                        ),
                );
            }
            Read::Asked | Read::Done => {}
        }
        // More are looked for here, over the picture, while this one plays
        // on; one chosen takes over at the same moment.
        let first = switcher.sources.len();
        let open = self.card(session.card).and_then(|card| card.open);
        let more = match self.found_view(first, cursor, cx) {
            Some(found) => Some(found),
            None => open.map(|open| {
                crate::ui::style::tab_button("find-sources", "Find another source…", false)
                    .debug_selector(|| "find-sources".into())
                    .aria_label("Find another source while this one plays")
                    .text_sm()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.find_in_player(open.clone(), window, cx)
                    }))
                    .into_any_element()
            }),
        };
        let finding = self.finding_in_player();
        let session = self.session.as_ref().expect("a session");
        let switcher = &session.switcher;
        let options = !switcher.sources.is_empty() || !self.found_in_player().is_empty();
        let confirm = switcher.confirm.clone().map(|(index, why)| {
            div()
                .id("confirm-cut")
                .role(Role::AlertDialog)
                .aria_label(SharedString::from(format!(
                    "{why}. Start it from the beginning?"
                )))
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_md()
                .bg(rgb(0x2a2236))
                .child(format!("{why}. It cannot continue at this point."))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Enter or Space plays it from the beginning · Esc keeps this one"),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button_style(true)
                                .id("confirm-cut-start")
                                .role(Role::Button)
                                .aria_label("Play it from the beginning")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.switch_to(index, true, window, cx)
                                }))
                                .child("Play from the beginning"),
                        )
                        .child(
                            button_style(false)
                                .id("confirm-cut-cancel")
                                .role(Role::Button)
                                .aria_label("Keep the current source")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(s) = this.session.as_mut() {
                                        s.switcher.confirm = None;
                                    }
                                    cx.notify();
                                }))
                                .child("Keep this one"),
                        ),
                )
        });
        crate::ui::controls::panel_frame(
            "sources-panel",
            "Sources",
            crate::ui::controls::SOURCES_WIDTH,
            &self.chrome.panel_scroll,
        )
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Sources"))
        // What a switch does to what plays, until sources are looked for
        // here: their own line says it then.
        .when(!finding && !self.opening(), |panel| {
            panel.child(div().text_color(rgb(MUTED)).child(
                "Another encode of the same cut continues at this moment, paused or playing as \
                 now.",
            ))
        })
        .child(list)
        .children(more)
        .when(options, |panel| {
            panel.child(div().text_xs().text_color(rgb(MUTED)).child(keys))
        })
        .children(confirm)
        .when_some(switcher.came.as_ref(), |panel, came| {
            panel.child(
                came_said(came).children(
                    self.came_details(cx)
                        .map(|button| div().flex().child(button)),
                ),
            )
        })
        .when(!switcher.status.is_empty(), |panel| {
            panel.child(
                div()
                    .id("switch-status")
                    .role(Role::Status)
                    .aria_label(switcher.status.clone())
                    .text_color(rgb(0xff956b))
                    .map(|line| match busy {
                        true => line.child(crate::ui::motion::waiting(
                            "switch-ring",
                            switcher.status.clone(),
                            0xff956b,
                        )),
                        false => line.child(switcher.status.clone()),
                    }),
            )
        })
        .children(
            self.switch_cancel(cx)
                .map(|button| div().flex().child(button)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_same_runtime_or_an_unknown_one_switches_at_the_same_time() {
        let maybe = Compat::Uncertain("The runtimes differ by 40 s".into());
        let other = Compat::Incompatible("The runtimes differ by 5 min".into());
        assert_eq!(plan(&Compat::Compatible, true, false), Plan::SameTime);
        assert_eq!(plan(&maybe, true, false), Plan::SameTime);
        // Another or unknown edition with an unknown runtime still asks.
        let edition =
            Compat::Uncertain("It may be another cut: unknown rather than Director's".into());
        assert_eq!(
            plan(&edition, false, false),
            Plan::Ask("It may be another cut: unknown rather than Director's".into())
        );
        assert_eq!(plan(&edition, false, true), Plan::FromStart);
        assert_eq!(
            plan(&maybe, false, false),
            Plan::Ask("The runtimes differ by 40 s".into())
        );
        assert_eq!(
            plan(&other, false, false),
            Plan::Ask("The runtimes differ by 5 min".into())
        );
        assert_eq!(
            plan(&other, true, false),
            Plan::Ask("The runtimes differ by 5 min".into())
        );
        assert_eq!(plan(&other, false, true), Plan::FromStart);
        assert_eq!(plan(&maybe, false, true), Plan::FromStart);
        // After a runtime rollback the target's runtime is still unknown.
        assert_eq!(plan(&maybe, true, true), Plan::FromStart);
    }

    #[test]
    fn a_runtime_rollback_offers_the_other_cut() {
        assert!(is_runtime_gap("The runtimes differ by 6 s: another cut"));
        assert!(is_runtime_gap(
            "The runtimes differ by 40 s, so it may be another cut"
        ));
        assert!(!is_runtime_gap("It holds S01E03, not S01E02"));
        assert!(!is_runtime_gap("No data in 20 s"));
    }
}
