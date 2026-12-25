//! Downloading a season, or one episode, from a series' page, or a film from
//! its own, and what the Downloads page says of the ones no source is known of
//! yet. See `crate::seasons` for what asking for them does.

use std::collections::BTreeMap;

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, px, rgb};
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind, ids};
use torflix_core::policy::download::State;
use torflix_core::policy::follow::{FILM, Number, available_from, film_from};
use torflix_core::policy::jobs::Job;
use torflix_core::{ProfileId, WorkKind};
use torflix_store::{Repo, TitleRef, now_ms};

use crate::background::Command as BackgroundCommand;
use crate::downloads;
use crate::seasons::{self, Asked};
use crate::ui::card::MUTED;
use crate::ui::following::Following;
use crate::ui::home::{Page, Retry, Shell};
use crate::ui::library::Open;
use crate::ui::menu::{Command, MenuItem};
use crate::ui::status::{ahead, air_day, clock, today};
use crate::ui::style;

/// What a season's page offers to download of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// Every episode that aired.
    Season(Vec<Number>),
    /// The ones the profile has not watched, when it watched others.
    Unwatched(Vec<Number>),
    /// The ones not asked for yet.
    Rest(Vec<Number>),
    /// All of them are on this computer or among the downloads.
    Here,
}

impl Offer {
    fn text(&self) -> String {
        match self {
            Offer::Season(_) => "Download season".into(),
            Offer::Unwatched(some) => format!("Download {} unwatched", some.len()),
            Offer::Rest(some) => format!("Download the rest ({})", some.len()),
            Offer::Here => "In Downloads".into(),
        }
    }

    /// The same where the season is not beside it.
    pub(crate) fn of(&self, season: u32) -> String {
        match self {
            Offer::Season(_) => format!("Download season {season}"),
            Offer::Unwatched(some) => {
                format!("Download {} unwatched of season {season}", some.len())
            }
            Offer::Rest(some) => format!("Download the rest of season {season} ({})", some.len()),
            Offer::Here => format!("Season {season} is in Downloads"),
        }
    }
}

/// What is offered of `season`: its aired episodes, without the watched ones
/// unless all are. Nothing for specials, which are not searched for, and for
/// a season none of which aired.
pub(crate) fn offer(
    episodes: &[CatalogEpisode],
    following: &Following,
    season: u32,
    now: i64,
) -> Option<Offer> {
    let aired: Vec<Number> = episodes
        .iter()
        .filter(|e| e.season == season && can_download(e, now))
        .filter_map(|e| Some((e.season, e.number?)))
        .collect();
    if aired.is_empty() {
        return None;
    }
    let unwatched: Vec<Number> = aired
        .iter()
        .copied()
        .filter(|n| !following.watched.contains(n))
        .collect();
    let some = !unwatched.is_empty() && unwatched.len() < aired.len();
    let pool = if some { unwatched } else { aired };
    let rest: Vec<Number> = pool
        .iter()
        .copied()
        .filter(|n| !following.offline.contains(n))
        .collect();
    Some(match (rest.len(), some) {
        (0, _) => Offer::Here,
        (n, _) if n < pool.len() => Offer::Rest(rest),
        (_, true) => Offer::Unwatched(rest),
        (_, false) => Offer::Season(rest),
    })
}

/// It aired, and has a number to search for.
pub(crate) fn can_download(episode: &CatalogEpisode, now: i64) -> bool {
    !episode.special
        && episode.season > 0
        && episode.number.is_some()
        && available_from(episode).is_some_and(|at| at <= now)
}

/// What a film's page says of downloading it. All but the first two are said
/// of a download that is there, and lead to its row, which can stop it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FilmOffer {
    Download,
    /// It was downloaded, and its files are gone.
    Again,
    Queued(i64),
    Downloading(i64),
    /// Paused, failed or done.
    Here(i64),
    /// No source is known yet.
    Waiting,
    /// It is not out at home yet.
    Unreleased,
}

impl FilmOffer {
    fn text(self) -> &'static str {
        match self {
            Self::Download => "Download",
            Self::Again => "Download again",
            Self::Queued(_) => "Queued to download",
            Self::Downloading(_) => "Downloading",
            Self::Here(_) => "In Downloads",
            Self::Waiting => "Waiting for a source",
            Self::Unreleased => "Waiting for its release",
        }
    }

    /// The same for who does not see the page around it, with what a press
    /// does.
    fn of(self, name: &str) -> String {
        match self {
            Self::Download => format!("Download “{name}” for offline viewing"),
            Self::Again => format!("Download “{name}” again: its files are gone"),
            Self::Here(_) => format!("“{name}” is in Downloads. Show it there"),
            _ => format!("“{name}”: {}. Show or stop it in Downloads", self.text()),
        }
    }
}

/// What a film that is not out yet waits for, or nothing for one that is
/// looked for.
fn unreleased(film: &CatalogTitle, now: i64) -> Option<String> {
    match film_from(film) {
        Some(at) if at <= now => None,
        Some(at) => {
            let day = air_day(at, true);
            let when =
                ahead(day, today(now)).unwrap_or_else(|| day.strftime("on %-d %b %Y").to_string());
            Some(format!(
                "It is not out at home yet. The search for a source starts {when}."
            ))
        }
        None => Some(
            "It is not out yet and has no release date. Torflix asks for one every day.".into(),
        ),
    }
}

/// What asking for the film `name` did.
fn film_said(name: &str, film: &CatalogTitle, asked: Asked, paused: bool) -> String {
    if asked.started > 0 {
        return format!(
            "Downloading “{name}” ({}). Downloads (G) shows the progress",
            style::size(asked.size)
        );
    }
    if asked.searching == 0 {
        return format!("“{name}” is already in Downloads");
    }
    let looks = match paused {
        true => " Background work is paused: it looks once you resume it.",
        false => "",
    };
    match unreleased(film, now_ms()) {
        Some(waits) => format!("“{name}”: {waits}{looks} Downloads (G) shows it"),
        None => format!(
            "Looking for a source of “{name}”. It is downloaded once one is found.{looks} \
             Downloads (G) shows it"
        ),
    }
}

/// What asking for `what` did, in a sentence or two.
fn said(what: &str, asked: Asked, paused: bool) -> String {
    let episodes = |n: usize| match n {
        1 => "1 episode".to_owned(),
        n => format!("{n} episodes"),
    };
    let looks = match paused {
        true => " Background work is paused: it looks for sources once you resume it.",
        false => "",
    };
    match (asked.started, asked.searching) {
        (0, 0) => format!("{what} is already in Downloads"),
        (started, 0) => format!(
            "Downloading {what}: {} ({}). Downloads (G) shows the progress",
            episodes(started),
            style::size(asked.size)
        ),
        (0, searching) => format!(
            "Looking for sources of {what}: {}, each downloaded once one is found.{looks} \
             Downloads (G) shows them",
            episodes(searching)
        ),
        (started, searching) => format!(
            "Downloading {what}: {} ({}) now, and {searching} more once a source is \
             found.{looks} Downloads (G) shows them",
            episodes(started),
            style::size(asked.size)
        ),
    }
}

/// Episodes of one season, or a film, that wait for a source.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WantedSeason {
    /// Who asked for them.
    pub profile: ProfileId,
    pub title: TitleRef,
    pub catalog: i64,
    /// A film's season and episode are those of [`FILM`].
    pub season: u32,
    pub episodes: Vec<u32>,
    /// What a film that is not out yet waits for.
    pub unreleased: Option<String>,
    /// One of them is being looked for now.
    pub looking: bool,
    /// How the last search went, and when the next one is.
    pub error: Option<String>,
    pub again_ms: Option<i64>,
}

impl WantedSeason {
    fn name(&self) -> String {
        match self.episodes.as_slice() {
            _ if self.title.kind == TitleKind::Movie => self.title.name.clone(),
            [one] => format!("{} · S{} E{one}", self.title.name, self.season),
            _ => format!("{} · Season {}", self.title.name, self.season),
        }
    }

    /// "Episodes 1–3, 5 and 7", when there are several.
    fn which(&self) -> Option<String> {
        if self.episodes.len() < 2 {
            return None;
        }
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for &n in &self.episodes {
            match runs.last_mut() {
                Some((_, end)) if *end + 1 == n => *end = n,
                _ => runs.push((n, n)),
            }
        }
        let mut said: Vec<String> = runs
            .into_iter()
            .map(|(start, end)| match end - start {
                0 => start.to_string(),
                1 => format!("{start}, {end}"),
                _ => format!("{start}–{end}"),
            })
            .collect();
        let last = said.pop()?;
        Some(match said.is_empty() {
            true => format!("Episodes {last}"),
            false => format!("Episodes {} and {last}", said.join(", ")),
        })
    }

    /// What is happening about them, and whether it waits on the viewer.
    fn state(&self, allowed: bool, paused: bool) -> (String, bool) {
        if !allowed {
            return (
                "Torrent transfers are off. Settings turns them on.".into(),
                true,
            );
        }
        if paused {
            let them = match self.title.kind {
                TitleKind::Movie => "a source",
                TitleKind::Series => "them",
            };
            return (
                format!(
                    "Background work is paused. It looks for {them} once you resume it, in \
                     Activity."
                ),
                true,
            );
        }
        if let Some(waits) = &self.unreleased {
            return (waits.clone(), false);
        }
        if self.looking {
            return ("Asking the indexers now.".into(), false);
        }
        match (&self.error, self.again_ms) {
            (Some(error), Some(again)) => (
                format!(
                    "{}. It looks again at {}.",
                    error.trim_end_matches('.'),
                    clock(again)
                ),
                false,
            ),
            _ => ("The search starts by itself.".into(), false),
        }
    }
}

/// The seasons and films `profile` waits for a source of, asked for first
/// first.
pub(crate) fn wanted(r: &Repo, profile: ProfileId) -> anyhow::Result<Vec<WantedSeason>> {
    let mut jobs = BTreeMap::new();
    let mut seasons: Vec<WantedSeason> = Vec::new();
    for want in r.wanted_downloads()? {
        if want.profile != profile {
            continue;
        }
        if jobs.is_empty() {
            jobs = r
                .jobs()?
                .into_iter()
                .filter(|q| matches!(q.job, Job::Lookup { .. }))
                .map(|q| (q.job.key(), q))
                .collect();
        }
        let (season, episode) = want.episode;
        let at = match seasons
            .iter()
            .position(|s| s.catalog == want.catalog && s.season == season)
        {
            Some(at) => at,
            None => {
                let Some(saved) = r.catalog(want.catalog)? else {
                    continue;
                };
                let film = saved.title.kind == TitleKind::Movie;
                seasons.push(WantedSeason {
                    profile,
                    unreleased: film.then(|| unreleased(&saved.title, now_ms())).flatten(),
                    title: TitleRef {
                        kind: saved.title.kind,
                        tmdb_id: saved
                            .title
                            .id(ids::tmdb(saved.title.kind))
                            .and_then(|id| id.parse().ok())
                            .unwrap_or(0),
                        name: saved.title.name.clone(),
                        year: saved.title.year,
                        overview: saved.title.overview.clone(),
                        poster: saved.title.poster.clone(),
                        genres: saved.title.genres.clone(),
                    },
                    catalog: want.catalog,
                    season,
                    episodes: Vec::new(),
                    looking: false,
                    error: None,
                    again_ms: None,
                });
                seasons.len() - 1
            }
        };
        let row = &mut seasons[at];
        row.episodes.push(episode);
        if let Some(queued) = jobs.get(&seasons::lookup(want.catalog, want.episode).key()) {
            row.looking |= queued.running;
            row.again_ms = Some(
                row.again_ms
                    .map_or(queued.next_ms, |at| at.min(queued.next_ms)),
            );
            if row.error.is_none() {
                row.error = queued.last_error.clone();
            }
        }
    }
    for row in &mut seasons {
        row.episodes.sort();
    }
    Ok(seasons)
}

impl Shell {
    /// What the open series offers of the season its page shows.
    fn season_offer(&self) -> Option<(u32, Offer)> {
        let view = self.discover.title.as_ref()?;
        if view.catalog.title.kind != TitleKind::Series {
            return None;
        }
        let season = view.season?;
        let offer = offer(&view.catalog.episodes, &view.following, season, now_ms())?;
        Some((season, offer))
    }

    /// The button beside the seasons.
    pub(crate) fn season_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (season, offer) = self.season_offer()?;
        Some(
            style::quiet("season-download", "")
                .debug_selector(|| "season-download".into())
                .aria_label(SharedString::from(offer.of(season)))
                .aria_keyshortcuts("W")
                .flex_none()
                .text_sm()
                .child(offer.text())
                .on_click(cx.listener(|this, _, w, cx| this.download_season(w, cx)))
                .into_any_element(),
        )
    }

    /// Download what the page offers of the season it shows, or show where
    /// it is downloaded.
    pub(crate) fn download_season(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((season, offer)) = self.season_offer() else {
            return;
        };
        match offer {
            Offer::Here => self.show_downloads(window, cx),
            Offer::Season(some) | Offer::Unwatched(some) | Offer::Rest(some) => {
                let what = self.of_series(format!("season {season}"));
                self.ask_downloads(some, what, window, cx)
            }
        }
    }

    fn of_series(&self, what: String) -> String {
        match &self.discover.title {
            Some(view) => format!("{what} of {}", view.catalog.title.name),
            None => what,
        }
    }

    /// What the open film's page says of downloading it. Nothing for one that
    /// is a file of the viewer's own.
    pub(crate) fn film_offer(&self) -> Option<FilmOffer> {
        let view = self.discover.title.as_ref()?;
        if view.catalog.title.kind != TitleKind::Movie {
            return None;
        }
        let me = self.profile.as_ref()?.id;
        let kept = match &view.work {
            Some(work) if matches!(work.kind, WorkKind::LocalFile { .. }) => return None,
            // One that is there goes before one whose files are gone.
            Some(work) => self
                .downloads
                .list
                .iter()
                .filter(|d| d.work == Some(work.id) && d.kept_by(me))
                .min_by_key(|d| d.state == State::Missing),
            None => None,
        };
        if let Some(d) = kept {
            return Some(match d.state {
                State::Missing => FilmOffer::Again,
                State::Queued => FilmOffer::Queued(d.id),
                State::Running | State::Verifying => FilmOffer::Downloading(d.id),
                State::Paused | State::Failed | State::Complete => FilmOffer::Here(d.id),
            });
        }
        let mut wanted = self.downloads.wanted.iter();
        Some(
            match wanted.find(|w| w.profile == me && w.catalog == view.catalog.id) {
                Some(w) if w.unreleased.is_some() => FilmOffer::Unreleased,
                Some(_) => FilmOffer::Waiting,
                None => FilmOffer::Download,
            },
        )
    }

    /// The button among the open film's others.
    pub(crate) fn film_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let offer = self.film_offer()?;
        let name = &self.discover.title.as_ref()?.catalog.title.name;
        Some(
            style::quiet("film-download", offer.text())
                .debug_selector(|| "film-download".into())
                .aria_label(SharedString::from(offer.of(name)))
                .aria_keyshortcuts("W")
                .on_click(cx.listener(|this, _, w, cx| this.download_film(w, cx)))
                .into_any_element(),
        )
    }

    /// Download the open film, or show where it is downloaded or waits.
    pub(crate) fn download_film(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        let name = view.catalog.title.name.clone();
        match self.film_offer() {
            None => {
                self.notice = format!("“{name}” is a file on this computer already").into();
                cx.notify();
            }
            Some(FilmOffer::Download | FilmOffer::Again) => {
                self.ask_downloads(vec![FILM], name, window, cx)
            }
            Some(FilmOffer::Waiting | FilmOffer::Unreleased) => self.show_downloads(window, cx),
            Some(FilmOffer::Queued(id) | FilmOffer::Downloading(id) | FilmOffer::Here(id)) => {
                self.show_download(id, window, cx)
            }
        }
    }

    /// The menu of the open film, at `position`.
    pub(crate) fn film_menu(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut items = vec![MenuItem::new("Play", Some("Enter"), Command::PlayTitle)];
        items.extend(self.film_offer().map(|offer| {
            let text = match offer {
                FilmOffer::Download => "Download for offline",
                FilmOffer::Again => "Download again",
                _ => "Show in Downloads",
            };
            MenuItem::new(text, Some("W"), Command::DownloadFilm)
        }));
        items.push(MenuItem::new(
            "Choose a source…",
            Some("S"),
            Command::ChooseTitleSource,
        ));
        self.open_menu(position, items, window, cx);
    }

    /// Download episode `index` of the open series.
    pub(crate) fn download_episode(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let number = self
            .discover
            .title
            .as_ref()
            .and_then(|view| view.catalog.episodes.get(index))
            .and_then(|e| Some((e.season, e.number?)));
        if let Some(number) = number {
            let what = format!("S{} E{}", number.0, number.1);
            self.ask_downloads(vec![number], self.of_series(what), window, cx);
        }
    }

    /// Download `numbers` of the open title, which are `what`.
    fn ask_downloads(
        &mut self,
        numbers: Vec<Number>,
        what: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(profile), Some(view)) = (
            self.profile.as_ref().map(|p| p.id),
            self.discover.title.as_ref(),
        ) else {
            return;
        };
        if !self.device.torrents_allowed && self.config.peers.is_empty() {
            self.notice = format!(
                "{}. Peers, at the end of this page, allows them.",
                crate::torrents::NOT_ALLOWED
            )
            .into();
            cx.notify();
            return;
        }
        let catalog = view.catalog.id;
        let film =
            (view.catalog.title.kind == TitleKind::Movie).then(|| view.catalog.title.clone());
        let root = downloads::root(&self.device);
        let reply = self
            .store
            .run(move |r| seasons::ask(r, profile, catalog, &numbers, &root));
        cx.spawn_in(window, async move |this, cx| {
            let asked = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                match asked {
                    Ok(asked) => {
                        let paused = shell.device.background_paused;
                        shell.notice = match &film {
                            Some(film) => film_said(&what, film, asked, paused),
                            None => said(&what, asked, paused),
                        }
                        .into();
                        if asked.searching > 0 {
                            shell.background(BackgroundCommand::Reconcile);
                        }
                        // A pack's episodes are new in the library.
                        if asked.started > 0 {
                            shell.refresh(None, window, cx);
                        }
                    }
                    Err(e) => shell.fail(
                        format!("Cannot download {what}."),
                        Retry::Downloads,
                        format!("{e:#}"),
                        cx,
                    ),
                }
                shell.reload_downloads(cx);
                shell.load_following(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// No longer look for a source of a season's episodes to download.
    pub(crate) fn stop_wanting(&mut self, wanted: &WantedSeason, cx: &mut Context<Self>) {
        let (profile, catalog, season) = (wanted.profile, wanted.catalog, wanted.season);
        let episodes = wanted.episodes.clone();
        let reply = self.store.run(move |r| {
            for episode in episodes {
                r.forget_wanted(profile, catalog, (season, episode))?;
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let stopped = reply.await;
            let _ = this.update(cx, |shell, cx| {
                match stopped {
                    Ok(()) => shell.background(BackgroundCommand::Reconcile),
                    Err(e) => shell.report(format!("Cannot stop looking for them: {e:#}"), cx),
                }
                shell.reload_downloads(cx);
                // The way back may lead to its page.
                shell.load_following(cx);
            });
        })
        .detach();
    }

    /// A season on the Downloads page whose episodes wait for a source, or a
    /// film that does.
    pub(crate) fn wanted_row(
        &self,
        wanted: &WantedSeason,
        art: crate::ui::poster::Poster,
        size: (f32, f32),
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let allowed = self.device.torrents_allowed || !self.config.peers.is_empty();
        let (state, trouble) = wanted.state(allowed, self.device.background_paused);
        let name = wanted.name();
        let which = wanted.which();
        let id = format!("wanted-{}-{}", wanted.catalog, wanted.season);
        let button = |what: &str, text: &'static str, said: String| {
            let selector = format!("{id}-{what}");
            style::tab_button_style(false)
                .debug_selector({
                    let selector = selector.clone();
                    move || selector
                })
                .id(SharedString::from(selector))
                .role(Role::Button)
                .aria_label(SharedString::from(said))
                .text_sm()
                .child(text)
        };
        let open = Open {
            title: wanted.title.clone(),
            catalog: Some(wanted.catalog),
            episode: wanted
                .episodes
                .first()
                .map(|n| (wanted.season, *n))
                .filter(|number| *number != FILM),
        };
        let stop = button("stop", "Stop looking", format!("Stop looking for {name}")).on_click({
            let wanted = wanted.clone();
            cx.listener(move |this, _, window, cx| {
                // Its row goes with the button that had the keys.
                this.downloads.focus.focus(window, cx);
                this.stop_wanting(&wanted, cx)
            })
        });
        let choose = button(
            "open",
            "Choose a source yourself",
            format!("Open {name} to choose a source yourself"),
        )
        .on_click(cx.listener(move |this, _, w, cx| this.open_card(open.clone(), false, w, cx)));
        let label = [Some(name.clone()), which.clone(), Some(state.clone())]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(". ");
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector({
                let id = id.clone();
                move || id
            })
            .role(Role::ListItem)
            .aria_label(SharedString::from(label))
            .flex()
            .gap_4()
            .p_4()
            .rounded_lg()
            .bg(rgb(style::ROW))
            .child(
                div()
                    .flex_none()
                    .w(px(size.0))
                    .h(px(size.1))
                    .rounded_md()
                    .overflow_hidden()
                    .bg(rgb(crate::ui::card::SURFACE))
                    .children(art.filling()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(style::pill(
                                match wanted.unreleased {
                                    Some(_) => "Waiting for its release",
                                    None => "Looking for a source",
                                },
                                match wanted.looking && !trouble {
                                    true => style::Tone::Accent,
                                    false => style::Tone::Quiet,
                                },
                            ))
                            .children(which),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(if trouble { style::CAUTION } else { MUTED }))
                            .child(state),
                    )
                    .child(div().flex().flex_wrap().gap_2().child(choose).child(stop)),
            )
    }

    /// The wanted seasons changed under an open Downloads page.
    pub(crate) fn wanted_changed(&mut self, cx: &mut Context<Self>) {
        if self.page == Page::Downloads {
            self.reload_downloads(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aired(number: u32) -> CatalogEpisode {
        CatalogEpisode {
            season: 1,
            number: Some(number),
            name: String::new(),
            date: Some("2020-01-01".into()),
            stamp_ms: None,
            special: false,
            providers: Vec::new(),
            conflict: None,
            released: None,
        }
    }

    #[test]
    fn what_is_offered_follows_what_was_watched_and_asked_for() {
        let now = now_ms();
        let mut episodes: Vec<_> = (1..=3).map(aired).collect();
        episodes.push(CatalogEpisode {
            date: Some("2999-01-01".into()),
            ..aired(4)
        });
        episodes.push(CatalogEpisode {
            season: 0,
            special: true,
            ..aired(1)
        });
        let mut following = Following::default();
        let of = |following: &Following, season| offer(&episodes, following, season, now);
        assert_eq!(
            of(&following, 1),
            Some(Offer::Season(vec![(1, 1), (1, 2), (1, 3)]))
        );
        assert_eq!(of(&following, 0), None, "specials are not searched for");
        assert_eq!(of(&following, 2), None);
        following.watched.insert((1, 1));
        assert_eq!(
            of(&following, 1),
            Some(Offer::Unwatched(vec![(1, 2), (1, 3)]))
        );
        following.offline.insert((1, 2));
        assert_eq!(of(&following, 1), Some(Offer::Rest(vec![(1, 3)])));
        following.offline.insert((1, 3));
        assert_eq!(of(&following, 1), Some(Offer::Here));
        // Watched to the end, it is offered whole again.
        following.offline.clear();
        following.watched.extend([(1, 2), (1, 3)]);
        assert_eq!(of(&following, 1).unwrap().text(), "Download season");
    }

    #[test]
    fn a_row_says_which_episodes_and_what_happens_to_them() {
        let mut row = WantedSeason {
            profile: ProfileId(1),
            title: TitleRef {
                kind: TitleKind::Series,
                tmdb_id: 1,
                name: "Coastline".into(),
                year: None,
                overview: String::new(),
                poster: None,
                genres: Vec::new(),
            },
            catalog: 1,
            season: 2,
            episodes: vec![1, 2, 3, 5, 7, 8],
            unreleased: None,
            looking: false,
            error: None,
            again_ms: None,
        };
        assert_eq!(row.which().unwrap(), "Episodes 1–3, 5 and 7, 8");
        assert_eq!(row.name(), "Coastline · Season 2");
        assert!(row.state(false, false).1, "it waits on the viewer");
        assert!(row.state(true, true).0.contains("paused"));
        row.error = Some("No source is listed".into());
        row.again_ms = Some(now_ms());
        let said = row.state(true, false).0;
        assert!(said.starts_with("No source is listed. It looks again at "));
        row.episodes = vec![4];
        assert_eq!(
            (row.name(), row.which()),
            ("Coastline · S2 E4".into(), None)
        );
    }
}
