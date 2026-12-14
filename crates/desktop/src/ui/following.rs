//! Following a series from its title page: Follow, whether its next
//! episode is prepared and announced, its readiness, and correcting which
//! episodes were watched.

use std::collections::{HashMap, HashSet};

use gpui::{Context, Role, SharedString, Window, div, prelude::*};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::{Number, regular};
use torflix_store::{Follow, now_ms};

use crate::background::Command as BackgroundCommand;
use crate::background::readiness::{Show, shows};
use crate::ui::activity::describe;
use crate::ui::home::Shell;
use crate::ui::settings::{chip, choices, note, section, setting};

/// The active profile's follow of the open series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Following {
    pub follow: Option<Follow>,
    pub watched: HashSet<Number>,
    /// Its next episode and readiness, when followed.
    pub show: Option<Show>,
    /// The episode to watch next, followed or not.
    pub next: Option<Number>,
    /// Episodes in the library: saved position and duration, milliseconds.
    pub progress: HashMap<Number, (u64, Option<u64>)>,
    /// Episodes with a confident source found by background searches.
    pub found: HashSet<Number>,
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
            Some(_) => parts.push("In the library".into()),
            None if self.found.contains(&number) => parts.push("Source found".into()),
            None => {}
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

impl Shell {
    /// Read the open series' follow and watched episodes.
    pub(crate) fn load_following(&mut self, cx: &mut Context<Self>) {
        let (Some(profile), Some(view)) = (
            self.profile.as_ref().map(|p| p.id),
            self.discover.title.as_ref(),
        ) else {
            return;
        };
        if view.catalog.title.kind != TitleKind::Series {
            return;
        }
        let catalog = view.catalog.id;
        let device = self.device.clone();
        let allowed = device.torrents_allowed || !self.config.peers.is_empty();
        let reply = self.store.run(move |r| {
            let follow = r.follow_of(profile, catalog)?;
            let show = match &follow {
                Some(_) => shows(r, profile, &device, allowed, now_ms())?
                    .into_iter()
                    .find(|s| s.follow.catalog == catalog),
                None => None,
            };
            let watched = r.watched_episodes(profile, catalog)?;
            let next = match r.catalog(catalog)? {
                Some(saved) => {
                    torflix_core::policy::follow::next_episode(&saved.episodes, &watched)
                }
                None => None,
            };
            Ok(Following {
                follow,
                watched,
                show,
                next,
                progress: r
                    .episode_progress(profile, catalog)?
                    .into_iter()
                    .map(|(n, (_, position, duration))| (n, (position, duration)))
                    .collect(),
                found: r.finds(catalog)?.into_keys().collect(),
            })
        });
        cx.spawn(async move |this, cx| {
            let read = reply.await;
            let _ = this.update(cx, |shell, cx| match read {
                Ok(read) => {
                    if let Some(view) = shell.discover.title.as_mut()
                        && view.catalog.id == catalog
                        && shell.profile.as_ref().map(|p| p.id) == Some(profile)
                    {
                        view.following = read;
                        cx.notify();
                    }
                }
                Err(e) => shell.report(format!("Cannot read this series' follow: {e:#}"), cx),
            });
        })
        .detach();
    }

    /// Save a change to the open series' follow or marks, then read it
    /// again and let background work and Home catch up.
    fn change_following(
        &mut self,
        change: impl FnOnce(&torflix_store::Repo, torflix_core::ProfileId, i64) -> anyhow::Result<()>
        + Send
        + 'static,
        done: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(profile), Some(view)) = (
            self.profile.as_ref().map(|p| p.id),
            self.discover.title.as_ref(),
        ) else {
            return;
        };
        let catalog = view.catalog.id;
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

    /// The Following section of a series' title page.
    pub(crate) fn following_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = self.discover.title.as_ref().expect("a title");
        let following = &view.following;
        let name = view.catalog.title.name.clone();
        let profile_prepares = self.settings.prepare;
        let mut part = section("Following").child(
            choices().child(
                chip(
                    "follow".into(),
                    if following.follow.is_some() {
                        "Following".into()
                    } else {
                        "Follow".into()
                    },
                    Role::CheckBox,
                    following.follow.is_some(),
                )
                .on_click(cx.listener(|this, _, w, cx| this.toggle_follow(w, cx))),
            ),
        );
        match &following.follow {
            None => {
                part = part.child(note(
                    "follow-note",
                    format!(
                        "Follow “{name}” to hear when its next episode has a source, and to have \
                         its start prepared while Torflix runs."
                    ),
                ));
            }
            Some(follow) => {
                let (prepare, notify) = (follow.prepare, follow.notify);
                let default = format!(
                    "Profile default ({})",
                    if profile_prepares { "on" } else { "off" }
                );
                let prepare_choices = choices()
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
                part = part
                    .child(setting("Prepare the next episode", prepare_choices))
                    .child(setting("Notifications", notify_choice));
                if let Some(show) = &following.show {
                    let line = match show.next {
                        Some((season, number)) => format!(
                            "Next: S{season:02}E{number:02} · {}",
                            describe(&show.readiness)
                        ),
                        None => describe(&show.readiness),
                    };
                    let line = match &show.moved_from {
                        Some(from) => format!("{line} · moved from {from}"),
                        None => line,
                    };
                    part = part.child(
                        div()
                            .id("follow-readiness")
                            .role(Role::Status)
                            .aria_label(SharedString::from(line.clone()))
                            .child(line),
                    );
                }
            }
        }
        // Watched corrections for the selected episode and its season.
        if let Some(episode) = view.episode.and_then(|i| view.catalog.episodes.get(i))
            && let Some(number) = episode.number
        {
            let this = (episode.season, number);
            let watched = following.watched.contains(&this);
            let regular_eps = regular(&view.catalog.episodes);
            let before: Vec<Number> = regular_eps
                .iter()
                .map(|e| (e.season, e.number.unwrap_or_default()))
                .filter(|n| *n <= this)
                .collect();
            let season: Vec<Number> = view
                .catalog
                .episodes
                .iter()
                .filter(|e| e.season == episode.season)
                .filter_map(|e| Some((e.season, e.number?)))
                .collect();
            let season_watched = season.iter().all(|n| following.watched.contains(n));
            let marks = choices()
                .child(
                    chip(
                        "mark-episode".into(),
                        if watched {
                            "Mark unwatched".into()
                        } else {
                            "Mark watched".into()
                        },
                        Role::Button,
                        false,
                    )
                    .on_click(
                        cx.listener(move |this_, _, w, cx| this_.mark(vec![this], !watched, w, cx)),
                    ),
                )
                .child(
                    chip(
                        "mark-up-to".into(),
                        "Watched up to here".into(),
                        Role::Button,
                        false,
                    )
                    .on_click(
                        cx.listener(move |this_, _, w, cx| this_.mark(before.clone(), true, w, cx)),
                    ),
                )
                .child(
                    chip(
                        "mark-season".into(),
                        if season_watched {
                            "Mark season unwatched".into()
                        } else {
                            "Mark season watched".into()
                        },
                        Role::Button,
                        false,
                    )
                    .on_click(cx.listener(move |this_, _, w, cx| {
                        this_.mark(season.clone(), !season_watched, w, cx)
                    })),
                );
            part = part.child(setting("Watched", marks));
        }
        part
    }
}
