//! The next episode, offered when one plays to its end. With autoplay on
//! and a source in the library, a countdown starts it unless the viewer
//! cancels; otherwise Home offers it, and Enter opens its page to find a
//! source. Stopping early never offers anything.

use std::time::{Duration, Instant};

use gpui::{Context, FontWeight, Role, SharedString, Task, Window, div, prelude::*, rgb};
use torflix_core::policy::follow::{available_from, episode_after, find, next_episode};
use torflix_core::{ProfileId, WorkId};
use torflix_player::Action;
use torflix_store::{CatalogLink, Repo, TitleRef};

use crate::ui::card::{ACCENT, MUTED};
use crate::ui::home::{AfterStop, Page, Shell, button_style};
use crate::ui::library::{Open, Work};

pub struct Countdown {
    /// The next episode's card: it plays, or opens its page.
    pub card: Work,
    /// "Coastline · S1 E3 · The Pier".
    pub line: String,
    /// When it plays on its own. None when it only waits to be chosen.
    pub until: Option<Instant>,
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
    if available_from(episode).is_none_or(|at| at > now) {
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
    let card = match r.work_for(&CatalogLink {
        id: catalog.id,
        episode: Some(number),
    })? {
        Some(work) => {
            let progress = r.progress(profile, work.id)?;
            let mut card = Work::saved(&work, &progress);
            card.open = Some(open);
            card.artwork = title.poster.clone();
            card
        }
        None => Work::opening(crate::ui::library::TRANSIENT - 1, &title.name, name, open),
    };
    Ok(Some((card, line)))
}

impl Shell {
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
            _ => false,
        }
    }

    /// Offer the episode after `finished`, counting down when it can play.
    pub(crate) fn offer_next(
        &mut self,
        finished: WorkId,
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
                    // Offered where playback returned: Home, or the
                    // series' page it was started from.
                    if shell.session.is_some()
                        || !matches!(shell.page, Page::Home | Page::Title)
                        || shell.profile.as_ref().map(|p| p.id) != Some(profile)
                    {
                        return;
                    }
                    shell.start_countdown(card, line, window, cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seconds = u64::from(self.settings.autoplay_seconds);
        let counts = self.settings.autoplay && card.source.is_some();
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
        self.notice = if counts {
            format!("Up next: {line}").into()
        } else {
            format!("Up next: {line}. Enter opens it.").into()
        };
        self.autoplay = Some(Countdown {
            card,
            line,
            until,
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
        self.after_stop = AfterStop::Next;
        self.send(Action::Quit);
        cx.notify();
    }

    /// Play the episode after `work`, which just stopped: from its saved
    /// source, or from its page, which finds one.
    pub(crate) fn play_following(
        &mut self,
        profile: ProfileId,
        work: WorkId,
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
                let here = shell.session.is_none()
                    && shell.profile.as_ref().map(|p| p.id) == Some(profile);
                match next.filter(|_| here) {
                    Some((card, _)) => {
                        // Its page finds a source in the window, not over
                        // the whole screen.
                        if card.source.is_none() && window.is_fullscreen() {
                            window.toggle_fullscreen();
                        }
                        shell.play_card(&card, window, cx);
                    }
                    None if window.is_fullscreen() => window.toggle_fullscreen(),
                    None => {}
                }
            });
        })
        .detach();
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
        Some(
            div()
                .id("autoplay")
                .role(Role::Alert)
                .aria_label(SharedString::from(format!(
                    "{status}: {line}. Enter: {}. Escape cancels.",
                    action.trim_start_matches("▶ ")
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
                        .aria_keyshortcuts("Enter")
                        .on_click(cx.listener(|this, _, w, cx| this.autoplay_now(w, cx)))
                        .child(action),
                )
                .child(
                    button_style(false)
                        .id("autoplay-cancel")
                        .role(Role::Button)
                        .aria_label("Cancel the next episode")
                        .aria_keyshortcuts("Escape")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_autoplay(cx)))
                        .child("Cancel"),
                ),
        )
    }
}
