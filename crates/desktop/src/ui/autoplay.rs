//! The next episode. Over an episode's end credits the player offers it in
//! a card, which with autoplay on counts down to the episode's end and then
//! plays it in place, in the same window or fullscreen: nothing of this one
//! is cut short unless the viewer chooses Play now. A viewer who chose to
//! watch the credits, or has autoplay off, is offered it again on the page
//! it was played from, where it opens the episode's page to find a source
//! when it has none. Stopping early never offers anything.

use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, Context, FontWeight, Role, SharedString, Task, Window, div, prelude::*, rgb,
};
use torflix_core::policy::follow::{available_from, episode_after, find, next_episode};
use torflix_core::{ProfileId, WorkId};
use torflix_player::Action;
use torflix_store::{CatalogLink, Repo, TitleRef};

use crate::ui::card::{ACCENT, MUTED};
use crate::ui::home::{AfterStop, Page, Shell, button_style};
use crate::ui::library::{Open, Work};

/// The player offers the next episode over this many final seconds of an
/// episode: where end credits run.
pub(crate) const CREDITS: f64 = 40.;

/// The next episode's card over the end credits, in a playing session.
#[derive(Default)]
pub struct Credits {
    /// The playback time the card appeared at. Its countdown follows
    /// playback, so pausing holds it.
    pub shown_at: Option<f64>,
    /// The viewer chose to watch the credits.
    pub dismissed: bool,
    /// Left during the credits for the next episode: this one counts as
    /// finished, however short it was.
    pub moved_on: bool,
}

/// What the credits card shows.
#[derive(Clone)]
pub(crate) struct CreditsCard {
    /// "Coastline · S1 E3 · The Pier".
    pub line: String,
    /// Seconds until it plays, when this episode ends, with autoplay on.
    pub left: Option<u32>,
}

pub struct Countdown {
    /// The next episode's card: it plays, or opens its page.
    pub card: Work,
    /// "Coastline · S1 E3 · The Pier".
    pub line: String,
    /// When it plays on its own. None when it only waits to be chosen.
    pub until: Option<Instant>,
    /// The page it is offered on.
    page: Page,
    _ticks: Option<Task<()>>,
}

/// Which episode comes after one.
#[derive(Clone, Copy)]
enum After {
    /// The next one not watched yet: what an episode that ended offers.
    Unwatched,
    /// The one right after it, watched or not: the player's Next button.
    Following,
}

/// The regular episode `after` the one `finished` is, for `profile`, if it
/// has aired.
fn next_card(
    r: &Repo,
    profile: ProfileId,
    finished: WorkId,
    now: i64,
    after: After,
) -> anyhow::Result<Option<(Work, String)>> {
    let Some(link) = r.work_link(finished)? else {
        return Ok(None);
    };
    let Some(ended) = link.episode else {
        return Ok(None);
    };
    let Some(catalog) = r.catalog(link.id)? else {
        return Ok(None);
    };
    let number = match after {
        After::Unwatched => {
            let watched = r.watched_episodes(profile, catalog.id)?;
            // Only an episode after the one that ended: one whose ending
            // did not count as watched is not offered again.
            next_episode(&catalog.episodes, &watched).filter(|n| *n > ended)
        }
        After::Following => episode_after(&catalog.episodes, ended),
    };
    let Some(number) = number else {
        return Ok(None);
    };
    let Some(episode) = find(&catalog.episodes, number) else {
        return Ok(None);
    };
    let link = CatalogLink {
        id: catalog.id,
        episode: Some(number),
    };
    let saved = match r.work_for(&link)? {
        Some(work) => {
            let progress = r.progress(profile, work.id)?;
            Some(Work::saved(&work, &progress))
        }
        None => None,
    };
    // One that is here plays, whatever is known of when it aired.
    let here = saved.as_ref().is_some_and(|card| card.source.is_some());
    if !here && available_from(episode).is_none_or(|at| at > now) {
        return Ok(None);
    }
    let Some(title) = TitleRef::of_catalog(&catalog.title) else {
        return Ok(None);
    };
    let name = if episode.name.is_empty() {
        format!("S{} E{}", number.0, number.1)
    } else {
        format!("S{} E{} · {}", number.0, number.1, episode.name)
    };
    let line = format!("{} · {name}", title.name);
    let open = Open {
        title: title.clone(),
        catalog: Some(catalog.id),
        episode: Some(number),
    };
    let card = match saved {
        Some(mut card) => {
            card.open = Some(open);
            card.artwork = title.poster.clone();
            card
        }
        None => Work::opening(crate::ui::library::TRANSIENT - 1, &title.name, name, open),
    };
    Ok(Some((card, line)))
}

impl Shell {
    /// The credits card, while it shows.
    pub(crate) fn credits_card(&self) -> Option<CreditsCard> {
        let session = self.session.as_ref()?;
        let line = session.next.clone()?;
        if session.credits.shown_at.is_none() || session.credits.dismissed {
            return None;
        }
        let (time, duration) = (session.state.time?, session.state.duration?);
        let left = self
            .settings
            .autoplay
            .then(|| (duration - time).ceil().max(0.) as u32);
        Some(CreditsCard { line, left })
    }

    /// Follow playback into the end credits: show the card there, and hide
    /// it again after a seek back. The next episode plays when this one
    /// ends (see `continues_after_end`), so no story is cut off where the
    /// credits start late or a scene follows them.
    pub(crate) fn follow_credits(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let (Some(time), Some(duration)) = (session.state.time, session.state.duration) else {
            return;
        };
        if session.next.is_none() {
            return;
        }
        // A short episode's credits are short too: its last quarter.
        let short = CREDITS.min(duration / 4.);
        // The file's own chapter for them, in its second half, knows best.
        let marked = session.state.credits.map(|at| duration - at);
        let window = marked
            .filter(|left| *left > 5. && *left < duration / 2.)
            .unwrap_or(short);
        let left = duration - time;
        let credits = &mut session.credits;
        if left > window + 5. {
            // Back before the credits: the card comes again when they do.
            if credits.shown_at.is_some() || credits.dismissed {
                *credits = Credits::default();
                cx.notify();
            }
            return;
        }
        if left <= window && credits.shown_at.is_none() {
            credits.shown_at = Some(time);
        }
        // The countdown follows playback.
        if credits.shown_at.is_some() {
            cx.notify();
        }
    }

    /// "Watch credits": the card goes, and the episode plays to its end.
    pub(crate) fn watch_credits(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.as_mut() {
            session.credits.dismissed = true;
            cx.notify();
        }
    }

    /// An episode played to its end goes on to the next one in place,
    /// unless the viewer chose to watch the credits or turned autoplay off.
    pub(crate) fn continues_after_end(&self) -> bool {
        self.settings.autoplay
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.next.is_some() && !s.credits.dismissed)
    }

    /// The card over the credits: what is next, and when it plays.
    pub(crate) fn credits_view(
        &mut self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        // Enter is the card's only while no panel is open and no bar
        // control has the keys; the card says so only then.
        let enter = self.panel.is_none() && !self.control_focused(window, cx);
        if let Some(card) = self.credits_card() {
            self.chrome.credits_was = Some(card.clone());
            self.chrome.credits_leaving = None;
            let card = Self::credits_drawn(card, enter, cx);
            return Some(crate::ui::motion::appear("credits-in", card).into_any_element());
        }
        // Sent away over the same picture, it fades where it stood.
        let here = self.session.as_ref().is_some_and(|s| s.credits.dismissed);
        if let Some(was) = self.chrome.credits_was.take()
            && here
            && !cx.reduce_motion()
        {
            let gone = cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::ui::motion::LEAVE)
                    .await;
                let _ = this.update(cx, |shell, cx| {
                    shell.chrome.credits_leaving = None;
                    cx.notify();
                });
            });
            self.chrome.credits_leaving = Some((was, gone));
        }
        let (was, _) = self.chrome.credits_leaving.as_ref().filter(|_| here)?;
        let was = was.clone();
        let picture =
            crate::ui::style::picture(|| Self::credits_drawn(was, enter, cx).into_any_element());
        Some(
            div()
                .debug_selector(|| "credits-leaving".into())
                .child(picture)
                .with_animation(
                    "credits-out",
                    gpui::Animation::new(crate::ui::motion::LEAVE),
                    |card, gone| card.opacity((1. - gone).clamp(0., 1.)),
                )
                .into_any_element(),
        )
    }

    fn credits_drawn(
        card: CreditsCard,
        enter: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let status = match card.left {
            Some(left) => format!("Next episode in {left} s"),
            None => "Next episode".to_owned(),
        };
        div()
            .id("credits-card")
            .debug_selector(|| "credits-card".into())
            .role(Role::Alert)
            .aria_label(SharedString::from(format!(
                "{status}: {}. {} Escape watches the credits.",
                card.line,
                if enter {
                    "Enter plays it now;"
                } else {
                    "Play now plays it;"
                }
            )))
            .w(gpui::rems(22.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded_lg()
            .bg(gpui::rgba(0x100f1ceb))
            .border_1()
            .border_color(gpui::rgba(0xffffff26))
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().text_color(rgb(MUTED)).child(status))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_clamp(2)
                            .child(card.line),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        crate::ui::style::tab_button_style(true)
                            .id("credits-next")
                            .debug_selector(|| "credits-next".into())
                            .role(Role::Button)
                            .aria_label("Play the next episode now")
                            .when(enter, |b| b.aria_keyshortcuts("Enter"))
                            .font_weight(FontWeight::SEMIBOLD)
                            .on_click(cx.listener(|this, _, w, cx| this.play_next(w, cx)))
                            .flex()
                            .child("▶ Play now")
                            // The key's hint keeps its room when Enter is
                            // another control's, so a click that focuses
                            // the button lands where it was aimed.
                            .child(div().when(!enter, |d| d.opacity(0.)).child("\u{a0}· Enter")),
                    )
                    .child(
                        crate::ui::style::tab_button_style(false)
                            .id("credits-stay")
                            .debug_selector(|| "credits-stay".into())
                            .role(Role::Button)
                            .aria_keyshortcuts("Escape")
                            .aria_label("Watch the credits")
                            .on_click(cx.listener(|this, _, _, cx| this.watch_credits(cx)))
                            .child("Watch credits · Esc"),
                    ),
            )
    }

    /// Home, or the page of the series whose next episode is offered.
    pub(crate) fn countdown_belongs_here(&self) -> bool {
        match self.page {
            Page::Home => true,
            Page::Title => {
                let shown = self.discover.title.as_ref().map(|t| t.catalog.id);
                let offered = self
                    .autoplay
                    .as_ref()
                    .and_then(|c| c.card.open.as_ref())
                    .and_then(|o| o.catalog);
                shown.is_some() && shown == offered
            }
            page if page.takes_offer() => self.autoplay.as_ref().is_some_and(|c| c.page == page),
            _ => false,
        }
    }

    /// The offer, a line under the page's bar: in sight wherever the page
    /// is scrolled to when it comes.
    pub(crate) fn offer_line(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let offer = self.autoplay_view(cx)?;
        Some(div().flex_none().px_6().pt_2().pb_4().child(offer))
    }

    /// Offer the episode after `finished` on the page playback returned to,
    /// counting down when it can play, unless the viewer chose to watch the
    /// credits (`stayed`). Nothing is offered over what was asked for since
    /// `opening`, nor on a page gone to since `visit`.
    pub(crate) fn offer_next(
        &mut self,
        finished: WorkId,
        stayed: bool,
        opening: u64,
        visit: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let now = torflix_store::now_ms();
        let reply = self
            .store
            .run(move |r| next_card(r, profile, finished, now, After::Unwatched));
        cx.spawn_in(window, async move |this, cx| {
            let next = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match next {
                Ok(Some((card, line))) => {
                    if shell.session.is_some()
                        || shell.openings != opening
                        || shell.discover.open_epoch != visit
                        || shell.handoff
                        || !shell.page.takes_offer()
                        || shell.profile.as_ref().map(|p| p.id) != Some(profile)
                    {
                        return;
                    }
                    shell.start_countdown(card, line, stayed, window, cx);
                }
                Ok(None) => {}
                Err(e) => log::warn!("Cannot find the next episode: {e:#}"),
            });
        })
        .detach();
    }

    fn start_countdown(
        &mut self,
        card: Work,
        line: String,
        stayed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seconds = u64::from(self.settings.autoplay_seconds);
        let counts = self.settings.autoplay && card.source.is_some() && !stayed;
        let until = counts.then(|| cx.background_executor().now() + Duration::from_secs(seconds));
        let ticks = counts.then(|| {
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let go = this.update_in(cx, |shell, window, cx| {
                        let now = cx.background_executor().now();
                        let Some(until) = shell.autoplay.as_ref().and_then(|c| c.until) else {
                            return Some(false);
                        };
                        if !shell.countdown_belongs_here() || shell.session.is_some() {
                            // The viewer went elsewhere: the offer lapses.
                            shell.autoplay = None;
                            cx.notify();
                            return Some(false);
                        }
                        if now >= until {
                            shell.autoplay_now(window, cx);
                            return Some(false);
                        }
                        cx.notify();
                        Some(true)
                    });
                    if go.ok().flatten() != Some(true) {
                        break;
                    }
                }
            })
        });
        // The offer says it, in sight on every page that has it.
        self.notice = SharedString::default();
        self.autoplay = Some(Countdown {
            card,
            line,
            until,
            page: self.page,
            _ticks: ticks,
        });
        cx.notify();
    }

    /// Find the episode after the one playing, for the bar's Next button.
    pub(crate) fn find_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let playing = self.session.as_ref().and_then(|s| {
            let saving = s.saving.as_ref()?;
            Some((s.id, saving.profile, saving.work))
        });
        let Some((id, profile, work)) = playing else {
            return;
        };
        let now = torflix_store::now_ms();
        let reply = self
            .store
            .run(move |r| next_card(r, profile, work, now, After::Following));
        cx.spawn_in(window, async move |this, cx| {
            let next = reply.await;
            let _ = this.update(cx, |shell, cx| {
                let session = shell.session.as_mut().filter(|s| s.id == id);
                if let (Ok(Some((_, line))), Some(session)) = (next, session) {
                    session.next = Some(line);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Stop this episode and go on to the one after it.
    pub(crate) fn play_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.as_ref().is_none_or(|s| s.next.is_none()) {
            self.activity(window, cx);
            return;
        }
        if let Some(session) = self.session.as_mut()
            && session.credits.shown_at.is_some()
        {
            session.credits.moved_on = true;
        }
        self.after_stop = AfterStop::Next;
        self.send(Action::Quit);
        cx.notify();
    }

    /// Play the episode after `work`, which just stopped: from its saved
    /// source, or from its page, which finds one. `opening` is the wait it
    /// belongs to: given up, or another title chosen, nothing starts.
    pub(crate) fn play_following(
        &mut self,
        profile: ProfileId,
        work: WorkId,
        opening: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = torflix_store::now_ms();
        let reply = self
            .store
            .run(move |r| next_card(r, profile, work, now, After::Following));
        cx.spawn_in(window, async move |this, cx| {
            let next = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                let next = next.unwrap_or_else(|e| {
                    log::warn!("Cannot find the next episode: {e:#}");
                    None
                });
                // Still waiting for it: not given up with Escape, nor left
                // for another page or profile.
                let here = shell.session.is_none()
                    && shell.handoff
                    && shell.openings == opening
                    && shell.profile.as_ref().map(|p| p.id) == Some(profile);
                match next.filter(|_| here) {
                    // One without a source yet opens its page, which finds
                    // one and plays it, on the screen the last one played on.
                    Some((card, _)) => {
                        shell.next_fullscreen = card.source.is_none() && window.is_fullscreen();
                        let playable = card.source.is_some();
                        shell.play_card(&card, window, cx);
                        // One without a source keeps saying so until its page
                        // opens. One that could not start returns where it
                        // was started from.
                        if playable {
                            shell.handoff = false;
                            if shell.session.is_none() && shell.page == Page::Player {
                                shell.page = shell.previous();
                                shell.restore_focus(window, cx);
                            }
                        }
                    }
                    None if here => shell.end_handoff(window, cx),
                    // Given up on, or another page or profile took over.
                    None => {}
                }
            });
        })
        .detach();
    }

    /// The next episode, offered on the whole screen, is taken.
    pub(crate) fn take_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((profile, work)) = self.next_asks.take() else {
            return;
        };
        self.ask(window, cx);
        self.player_focus.focus(window, cx);
        self.play_following(profile, work, self.openings, window, cx);
        cx.notify();
    }

    /// Open library title `card` again, from the source it was just given,
    /// while `opening` is still what the viewer waits for.
    pub(crate) fn play_again(
        &mut self,
        card: u64,
        opening: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self
            .store
            .run(move |r| crate::ui::home::load_saved(r, profile));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                // Given up with Escape, or left, meanwhile.
                let wanted = shell.handoff && shell.openings == opening && shell.session.is_none();
                match saved {
                    Ok(saved) => {
                        let data = crate::ui::library::shelves(&saved, shell.samples);
                        shell.set_shelves(data, wanted.then_some(card), window, cx);
                    }
                    Err(e) if !wanted => log::warn!("Cannot load the library: {e:#}"),
                    Err(e) => shell.report(format!("Cannot load the library: {e:#}"), cx),
                }
                if !wanted {
                    return;
                }
                if let Some(found) = shell.card(card).filter(|c| c.source.is_some()) {
                    shell.play_card(&found, window, cx);
                }
                if shell.session.is_none() {
                    shell.end_handoff(window, cx);
                }
            });
        })
        .detach();
    }

    /// The next episode's page is finding its source under the player's
    /// Up next card: the viewer sees the player, not the page.
    pub(crate) fn finding_next(&self) -> bool {
        self.handoff
            && self.session.is_none()
            && self.page == Page::Title
            && (self.starting() || self.discover.loading_saved || self.discover.picking.is_some())
    }

    /// No next episode after all, or the viewer gave up waiting for it:
    /// back to the page it was started from, out of fullscreen.
    pub(crate) fn end_handoff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.handoff {
            return;
        }
        self.handoff = false;
        self.holding = None;
        self.next_asks = None;
        self.discover.picking = None;
        if self.play_after.take().is_some() {
            // What was playing stops all the same: its page comes back.
            self.after_stop = crate::ui::home::AfterStop::Return;
        }
        if std::mem::take(&mut self.hold_here) {
            // Play was pressed on this page: stopping stays on it, at its
            // sources.
            if self.session.is_none() && self.page == Page::Title {
                self.cancel_autoplay_start(cx);
                self.restore_focus(window, cx);
            }
        } else if self.session.is_none() && self.page == Page::Title {
            // The next episode's page was looking for a source under the
            // Up next card: that stops, and the viewer goes back.
            self.cancel_autoplay_start(cx);
            self.next_fullscreen = false;
            self.page = self.previous();
            self.restore_focus(window, cx);
        } else if self.session.is_none() && self.page == Page::Player {
            self.drop_opening();
            self.page = self.previous();
            self.restore_focus(window, cx);
        }
        if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    /// Give fullscreen back once the next episode's page stops looking for
    /// a source without playing one: nothing found, Escape, or another page.
    pub(crate) fn release_fullscreen(&mut self, window: &mut Window) {
        if !self.next_fullscreen {
            return;
        }
        if self.session.is_some() || !window.is_fullscreen() {
            self.next_fullscreen = false;
            return;
        }
        let opening = self.discover.status.starts_with("Opening");
        // The Up next card stands for as long as this does: a saved episode
        // being read from the library is still on its way to playing.
        let finding = self.page == Page::Title
            && (self.discover.loading_saved
                || self.discover.picking.is_some()
                || self.discover.title.as_ref().is_some_and(|view| {
                    view.autoplay || view.search.as_ref().is_some_and(|s| s.adding.is_some())
                }));
        if !opening && !finding {
            self.next_fullscreen = false;
            window.toggle_fullscreen();
        }
    }

    /// Play the offered episode now, or open its page to find a source.
    pub(crate) fn autoplay_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(countdown) = self.autoplay.take() else {
            return;
        };
        self.play_card(&countdown.card, window, cx);
    }

    /// Escape on Home: no next episode this time.
    pub(crate) fn cancel_autoplay(&mut self, cx: &mut Context<Self>) {
        if let Some(countdown) = self.autoplay.take() {
            self.notice = format!("Cancelled. {} stays in Up Next.", countdown.line).into();
            cx.notify();
        }
    }

    pub(crate) fn autoplay_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let countdown = self.autoplay.as_ref()?;
        let now = cx.background_executor().now();
        let left = countdown
            .until
            .map(|until| until.saturating_duration_since(now).as_secs_f32().ceil() as u32);
        let (status, action) = match (left, countdown.card.source.is_some()) {
            (Some(left), _) => (format!("Next episode in {left} s"), "▶ Play now"),
            (None, true) => ("Next episode".to_owned(), "▶ Play"),
            (None, false) => ("Next episode · no source yet".to_owned(), "Find sources"),
        };
        let line = countdown.line.clone();
        // On Discover Enter opens the result chosen there.
        let enter = self.page != Page::Discover;
        Some(crate::ui::motion::appear(
            "autoplay-in",
            div()
                .id("autoplay")
                .role(Role::Alert)
                .aria_label(SharedString::from(format!(
                    "{status}: {line}. {}Escape cancels.",
                    match enter {
                        true => format!("Enter: {}. ", action.trim_start_matches("▶ ")),
                        false => String::new(),
                    }
                )))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .p_4()
                .rounded_lg()
                .bg(rgb(0x1f1d33))
                .border_1()
                .border_color(rgb(ACCENT))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().text_color(rgb(MUTED)).child(status))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(line),
                        ),
                )
                .child(
                    button_style(true)
                        .id("autoplay-now")
                        .role(Role::Button)
                        .aria_label(action.trim_start_matches("▶ "))
                        .when(enter, |b| b.aria_keyshortcuts("Enter"))
                        .debug_selector(|| "autoplay-now".into())
                        .on_click(cx.listener(|this, _, w, cx| this.autoplay_now(w, cx)))
                        .child(action),
                )
                .child(
                    button_style(false)
                        .id("autoplay-cancel")
                        .role(Role::Button)
                        .aria_label("Cancel the next episode")
                        .aria_keyshortcuts("Escape")
                        .debug_selector(|| "autoplay-cancel".into())
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.cancel_autoplay(cx);
                            // The button that had the keys is gone.
                            this.restore_focus(w, cx);
                        }))
                        .child("Cancel"),
                ),
        ))
    }
}
