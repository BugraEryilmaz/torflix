//! Following a series from its title page: Follow, whether its next
//! episode is prepared and announced, its readiness, and correcting which
//! episodes were watched.

use std::collections::{HashMap, HashSet};

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, rgb};
use torflix_core::ProfileId;
use torflix_core::catalog::{CatalogEpisode, TitleKind};
use torflix_core::policy::follow::{Left, Number, left, next_airing, next_episode, regular};
use torflix_store::{CatalogId, Follow, Repo};

use crate::background::Command as BackgroundCommand;
use crate::background::readiness::{Show, shows};
use crate::ui::card::MUTED;
use crate::ui::home::Shell;
use crate::ui::icons::{Icon, icon};
use crate::ui::questions;
use crate::ui::settings::{choices, note, plain_chip as chip, setting};
use crate::ui::status::{now_ms, of};
use crate::ui::style;

/// The active profile's follow of the open series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Following {
    pub follow: Option<Follow>,
    pub watched: HashSet<Number>,
    /// Its next episode and readiness, when followed.
    pub show: Option<Show>,
    /// The episode to watch next, followed or not.
    pub next: Option<Number>,
    /// How many aired episodes there are from it on, followed or not.
    pub left: Option<Left>,
    /// When its next episode airs, and there is one more.
    pub airs: Option<i64>,
    /// Episodes in the library: saved position and duration, milliseconds.
    pub progress: HashMap<Number, (u64, Option<u64>)>,
    /// Episodes with a confident source found by background searches.
    pub found: HashSet<Number>,
    /// Episodes that are files here, or among the profile's downloads or
    /// what it waits to download.
    pub offline: HashSet<Number>,
}

impl Following {
    /// What the active profile's episode list says of one episode.
    pub fn status(&self, number: Number) -> Option<String> {
        if self.watched.contains(&number) {
            return Some("Watched".into());
        }
        let mut parts = Vec::new();
        if self.next == Some(number) {
            parts.push("Next".to_owned());
        }
        match self.progress.get(&number) {
            Some((position, Some(duration))) if *position > 0 && *duration > 0 => {
                let percent = (*position as f64 / *duration as f64 * 100.).clamp(1., 99.);
                parts.push(format!("{percent:.0}% watched"));
            }
            // The followed next episode says what the page says of it above.
            _ if self.readiness(number).is_some() => {
                parts.extend(self.readiness(number));
            }
            Some(_) => parts.push("In the library".into()),
            None if self.found.contains(&number) => parts.push("Available".into()),
            None => {}
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// The followed next episode's readiness in a few words, when it has
    /// aired: its date is on its row already.
    fn readiness(&self, number: Number) -> Option<String> {
        self.said(number).map(|said| said.short)
    }

    /// The colour of that state, the same wherever the episode is shown.
    pub fn tone(&self, number: Number) -> Option<style::Tone> {
        let watching = matches!(
            self.progress.get(&number),
            Some((position, Some(duration))) if *position > 0 && *duration > 0
        );
        self.said(number)
            .filter(|_| !watching)
            .map(|said| said.tone)
    }

    fn said(&self, number: Number) -> Option<crate::ui::status::Said> {
        use torflix_core::policy::follow::Readiness;
        let show = self.show.as_ref().filter(|s| s.next == Some(number))?;
        match show.readiness {
            Readiness::CaughtUp | Readiness::Unannounced | Readiness::Scheduled { .. } => None,
            _ => Some(of(show, now_ms())),
        }
    }
}

/// Whether a refresh gave the `shown` episodes other numbers. One that only
/// added episodes or changed what is said of them did not.
fn numbered_otherwise(shown: &[CatalogEpisode], saved: &[CatalogEpisode]) -> bool {
    let numbers = |episodes: &[CatalogEpisode]| -> HashMap<Number, Option<Number>> {
        regular(episodes)
            .into_iter()
            .filter_map(|e| Some(((e.season, e.number?), e.released)))
            .collect()
    };
    let saved = numbers(saved);
    numbers(shown)
        .iter()
        .any(|(number, released)| saved.get(number) != Some(released))
}

impl Shell {
    /// The open title's page was opened. A followed series is not left alone
    /// then, which decides how much of it is prepared.
    pub(crate) fn touch_series(&mut self, cx: &mut Context<Self>) {
        let (Some(profile), Some(view)) = (
            self.profile.as_ref().map(|p| p.id),
            self.discover.title.as_ref(),
        ) else {
            return;
        };
        let catalog = view.catalog.id;
        let kept = self.store.run(move |r| r.open_follow(profile, catalog));
        cx.spawn(async move |this, cx| {
            let kept = kept.await;
            let _ = this.update(cx, |shell, _| match kept {
                Ok(true) => shell.background(BackgroundCommand::Reconcile),
                Ok(false) => {}
                Err(e) => log::warn!("Cannot keep that a series was opened: {e:#}"),
            });
        })
        .detach();
    }

    /// Read the open series' follow and watched episodes.
    pub(crate) fn load_following(&mut self, cx: &mut Context<Self>) {
        let (Some(profile), Some(view)) = (
            self.profile.as_ref().map(|p| p.id),
            self.discover.title.as_ref(),
        ) else {
            return;
        };
        if view.catalog.title.kind != TitleKind::Series {
            // What a film's page says of its download is on that list.
            return self.reload_downloads(cx);
        }
        let catalog = view.catalog.id;
        let device = self.device.clone();
        let allowed = device.torrents_allowed || !self.config.peers.is_empty();
        let fullscreen = self.held_by_fullscreen();
        let reply = self.store.run(move |r| {
            let follow = r.follow_of(profile, catalog)?;
            let show = match &follow {
                Some(_) => shows(r, profile, &device, allowed, fullscreen, now_ms())?
                    .into_iter()
                    .find(|s| s.follow.catalog == catalog),
                None => None,
            };
            let watched = r.watched_episodes(profile, catalog)?;
            let saved = r.catalog(catalog)?;
            let episodes = saved.as_ref().map_or(&[][..], |saved| &saved.episodes);
            let next = next_episode(episodes, &watched);
            let left = left(episodes, &watched, now_ms());
            let following = Following {
                follow,
                watched,
                show,
                next,
                left,
                airs: next_airing(episodes, now_ms()),
                progress: r
                    .episode_progress(profile, catalog)?
                    .into_iter()
                    .map(|(n, (_, position, duration))| (n, (position, duration)))
                    .collect(),
                found: r.finds(catalog)?.into_keys().collect(),
                offline: crate::seasons::held(r, profile, catalog)?,
            };
            Ok((following, saved))
        });
        cx.spawn(async move |this, cx| {
            let read = reply.await;
            let _ = this.update(cx, |shell, cx| match read {
                Ok((read, saved)) => {
                    let same = shell.profile.as_ref().map(|p| p.id) == Some(profile);
                    let title = shell.discover.title.as_ref();
                    let Some(view) = title.filter(|v| same && v.catalog.id == catalog) else {
                        return;
                    };
                    // What is marked, added and played goes by number, so the
                    // page cannot keep a list numbered otherwise.
                    let saved =
                        saved.filter(|s| numbered_otherwise(&view.catalog.episodes, &s.episodes));
                    let busy =
                        view.autoplay || view.search.as_ref().is_some_and(|s| s.adding.is_some());
                    if saved.is_some() {
                        shell.discover.stop_playing_on_activation();
                        if busy {
                            shell.notice = "Its episodes were just numbered again. Choose one \
                                            and press Play once more."
                                .into();
                        }
                    }
                    if let Some(view) = shell.discover.title.as_mut() {
                        view.following = read;
                        if let Some(saved) = saved {
                            view.catalog = saved;
                            (view.season, view.episode) = (None, None);
                            (view.work, view.search) = (None, None);
                            view.season_picked = false;
                            view.trouble = None;
                        }
                        // The page opens at the episode the viewer is on.
                        if !view.season_picked
                            && view.episode.is_none()
                            && let Some((season, _)) = view.following.next
                        {
                            view.season = Some(season);
                        }
                        cx.notify();
                    }
                }
                Err(e) => shell.report(format!("Cannot read this series' follow: {e:#}"), cx),
            });
        })
        .detach();
    }

    /// Save a change to the open series' follow or marks.
    fn change_following(
        &mut self,
        change: impl FnOnce(&Repo, ProfileId, CatalogId) -> anyhow::Result<()> + Send + 'static,
        done: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.discover.title.as_ref() {
            self.change_series(view.catalog.id, change, done, window, cx);
        }
    }

    /// Save a change to a title's follow or marks, or a no to a question
    /// about it, then read it again and let background work and Home catch
    /// up.
    pub(crate) fn change_series(
        &mut self,
        catalog: CatalogId,
        change: impl FnOnce(&Repo, ProfileId, CatalogId) -> anyhow::Result<()> + Send + 'static,
        done: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let done = done.into();
        let reply = self.store.run(move |r| change(r, profile, catalog));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match saved {
                Ok(()) => {
                    shell.notice = done;
                    shell.background(BackgroundCommand::Reconcile);
                    shell.sync_command(crate::sync::Command::Nudge);
                    shell.load_following(cx);
                    shell.refresh(None, window, cx);
                    // Follows and finished series seed suggestions.
                    shell.refresh_suggestions(window, cx);
                }
                Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn toggle_follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        let name = view.catalog.title.name.clone();
        if view.following.follow.is_some() {
            self.change_following(
                |r, profile, catalog| r.unfollow(profile, catalog),
                format!("Stopped following “{name}”"),
                window,
                cx,
            );
        } else {
            self.change_following(
                |r, profile, catalog| r.follow(profile, catalog),
                format!("Following “{name}”"),
                window,
                cx,
            );
        }
    }

    /// The viewer answered the offer to follow a series: yes does what
    /// Follow on its page does, and no is kept.
    fn answer_follow(
        &mut self,
        (catalog, name): (CatalogId, &str),
        yes: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if yes {
            let done = format!("Following “{name}”");
            self.change_series(catalog, |r, p, id| r.follow(p, id), done, window, cx);
        } else {
            let done = format!("Not following “{name}”. Its page has Follow.");
            self.change_series(
                catalog,
                |r, p, id| r.decline_follow(p, id),
                done,
                window,
                cx,
            );
        }
        // The button that had the keys goes.
        self.restore_focus(window, cx);
    }

    /// The offer to follow a series the profile watched two episodes of:
    /// part of Home until it is answered, and nothing waits for the answer.
    /// The series' own page has Follow already, and says what it is for.
    pub(crate) fn follow_offer(
        &self,
        catalog: CatalogId,
        name: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const WHY: &str = "Torflix then looks for its new episodes and says when one is out.";
        let ask = format!("Follow “{name}”?");
        // Another series may be asked about next, in the same place: the
        // second press of a double click must not answer for it.
        let answer = |yes: bool| {
            let name = name.to_owned();
            cx.listener(move |this, event: &gpui::ClickEvent, w, cx| {
                if event.click_count() < 2 {
                    this.answer_follow((catalog, &name), yes, w, cx);
                }
            })
        };
        let answers = div()
            .child(
                style::button("follow-yes", "Follow", false)
                    .track_focus(&self.question_buttons[0])
                    .aria_label(SharedString::from(format!("Follow “{name}”")))
                    .on_click(answer(true)),
            )
            .child(
                style::quiet("follow-no", "No thanks")
                    .track_focus(&self.question_buttons[1])
                    .debug_selector(|| "follow-no".into())
                    .aria_label(SharedString::from(format!(
                        "No thanks, do not follow “{name}”"
                    )))
                    .on_click(answer(false)),
            );
        questions::row("follow-offer", "follow-words", ask, WHY, answers)
    }

    fn set_follow(
        &mut self,
        prepare: Option<bool>,
        notify: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_following(
            move |r, profile, catalog| r.set_follow(profile, catalog, prepare, notify),
            "Saved",
            window,
            cx,
        );
    }

    /// Mark episodes watched or not, for the active profile.
    fn mark(
        &mut self,
        episodes: Vec<Number>,
        watched: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if episodes.is_empty() {
            return;
        }
        let count = episodes.len();
        let done = match (count, watched) {
            (1, true) => "Marked watched".to_owned(),
            (1, false) => "Marked unwatched".to_owned(),
            (n, true) => format!("Marked {n} episodes watched"),
            (n, false) => format!("Marked {n} episodes unwatched"),
        };
        self.change_following(
            move |r, profile, catalog| r.mark_episodes(profile, catalog, &episodes, watched),
            done,
            window,
            cx,
        );
    }

    /// The episode at catalog `index`, when it has a number.
    fn numbered(&self, index: usize) -> Option<Number> {
        let view = self.discover.title.as_ref()?;
        let e = view.catalog.episodes.get(index)?;
        Some((e.season, e.number?))
    }

    /// Mark one episode watched or unwatched.
    pub(crate) fn mark_episode(
        &mut self,
        index: usize,
        watched: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(number) = self.numbered(index) {
            self.mark(vec![number], watched, window, cx);
        }
    }

    /// Mark every regular episode up to and including this one watched.
    pub(crate) fn mark_through(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(this), Some(view)) = (self.numbered(index), self.discover.title.as_ref()) else {
            return;
        };
        let before: Vec<Number> = regular(&view.catalog.episodes)
            .iter()
            .map(|e| (e.season, e.number.unwrap_or_default()))
            .filter(|n| *n <= this)
            .collect();
        self.mark(before, true, window, cx);
    }

    /// Mark a whole season watched or unwatched.
    pub(crate) fn mark_season(
        &mut self,
        season: u32,
        watched: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        let episodes: Vec<Number> = view
            .catalog
            .episodes
            .iter()
            .filter(|e| e.season == season)
            .filter_map(|e| Some((e.season, e.number?)))
            .collect();
        self.mark(episodes, watched, window, cx);
    }

    /// Follow, beside Play: one quiet toggle.
    /// Follow, and once followed the way to what following does for this
    /// series, right beside it.
    pub(crate) fn follow_toggle(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.discover.title.as_ref()?;
        if view.catalog.title.kind != TitleKind::Series {
            return None;
        }
        let on = view.following.follow.is_some();
        let open = view.follow_options;
        let toggle = style::toggle(
            "follow",
            if on { "Following" } else { "Follow" },
            if on { Icon::Check } else { Icon::Plus },
            if on { "Following" } else { "Follow" },
            on,
        )
        .on_click(cx.listener(|this, _, w, cx| this.toggle_follow(w, cx)));
        if !on {
            return Some(toggle.into_any_element());
        }
        Some(
            div()
                .flex()
                .items_center()
                .child(toggle)
                .child(
                    style::quiet("follow-options", "")
                        .child(icon(
                            if open { Icon::Up } else { Icon::Down },
                            14.,
                            crate::ui::card::MUTED,
                        ))
                        .debug_selector(|| "follow-options".into())
                        .aria_label("Options for following this series")
                        .aria_expanded(open)
                        .px_2()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(view) = this.discover.title.as_mut() {
                                view.follow_options = !view.follow_options;
                            }
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// Under a series' actions: its next episode and how ready it is, and
    /// the choices a follow carries once they are asked for. `quiet` leaves
    /// the state out: a start under way or one that failed says it above.
    pub(crate) fn follow_strip(
        &mut self,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.discover.title.as_ref()?;
        if view.catalog.title.kind != TitleKind::Series {
            return None;
        }
        let following = &view.following;
        let name = view.catalog.title.name.clone();
        let Some(follow) = &following.follow else {
            return Some(
                note(
                    "follow-note",
                    format!(
                        "Follow “{name}” to hear when a new episode is out and to have it ready \
                         to play."
                    ),
                )
                .text_sm()
                .into_any_element(),
            );
        };
        let (prepare, notify) = (follow.prepare, follow.notify);
        let open = view.follow_options;
        let profile_prepares = self.settings.prepare;
        let mut row = None;
        if let Some(show) = following.show.as_ref().filter(|_| !quiet) {
            let said = of(show, now_ms());
            let episode = match show.next {
                Some((season, number)) if show.episode.is_empty() => {
                    format!("Next: S{season} E{number}")
                }
                Some((season, number)) => {
                    format!("Next: S{season} E{number} · {}", show.episode)
                }
                None => String::new(),
            };
            let mut detail = said.detail.clone();
            if let Some(from) = &show.moved_from {
                detail = format!("{detail} It moved from {from}.").trim().to_owned();
            }
            let line = [episode.as_str(), said.short.as_str(), detail.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .map(|part| part.trim_end_matches('.'))
                .collect::<Vec<_>>()
                .join(". ");
            row = Some(
                div()
                    .id("follow-readiness")
                    .debug_selector(|| "follow-readiness".into())
                    .role(Role::Status)
                    .aria_label(SharedString::from(line))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .gap_y_1()
                    .child(style::pill(said.short.clone(), said.tone))
                    .when(!episode.is_empty(), |status| {
                        status.child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(episode.clone()),
                        )
                    })
                    .when(!detail.is_empty(), |status| {
                        status.child(
                            // A long line goes on below, in large text too.
                            div()
                                .max_w_full()
                                .min_w_0()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(detail.clone()),
                        )
                    }),
            );
        }
        if row.is_none() && !open {
            return None;
        }
        let mut strip = div().flex().flex_col().gap_3().children(row);
        if open {
            let default = format!(
                "Profile default ({})",
                if profile_prepares { "on" } else { "off" }
            );
            let prepare_choices =
                choices()
                    .child(
                        chip(
                            "prepare-default".into(),
                            default,
                            Role::RadioButton,
                            prepare.is_none(),
                        )
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.set_follow(None, notify, w, cx)),
                        ),
                    )
                    .child(
                        chip(
                            "prepare-on".into(),
                            "On".into(),
                            Role::RadioButton,
                            prepare == Some(true),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.set_follow(Some(true), notify, w, cx)
                        })),
                    )
                    .child(
                        chip(
                            "prepare-off".into(),
                            "Off".into(),
                            Role::RadioButton,
                            prepare == Some(false),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.set_follow(Some(false), notify, w, cx)
                        })),
                    );
            let notify_choice = choices().child(
                chip(
                    "follow-notify".into(),
                    "Notify me".into(),
                    Role::CheckBox,
                    notify,
                )
                .on_click(
                    cx.listener(move |this, _, w, cx| this.set_follow(prepare, !notify, w, cx)),
                ),
            );
            strip = strip.child(
                div()
                    .id("follow-choices")
                    .role(Role::Group)
                    .aria_label("Options for following this series")
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .bg(gpui::rgba(0x100f1c99))
                    .child(setting("Have the next episode ready", prepare_choices))
                    .child(setting("When it is out", notify_choice))
                    .child(
                        note(
                            "follow-choices-note",
                            "Ready means its first minutes, or all of it, are saved on this computer while \
                             Torflix runs.",
                        )
                        .text_xs(),
                    ),
            );
        }
        Some(strip.into_any_element())
    }
}
