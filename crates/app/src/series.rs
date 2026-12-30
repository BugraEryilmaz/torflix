//! What the pages show of a series and its episodes: what was watched, what
//! comes next, and what there is to download.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind, ids};
use torflix_core::policy::follow::{
    Left, Number, Readiness, available_from, episode_after, film_from, find, left, next_airing,
    next_episode, regular,
};
use torflix_core::policy::jobs::Job;
use torflix_core::settings::DeviceSettings;
use torflix_core::{ProfileId, WorkId};
use torflix_store::{CatalogId, CatalogLink, Follow, Repo, SavedCatalog, TitleRef};

use crate::background::readiness::{Show, shows};
use crate::home::{Open, TRANSIENT, Work};
use crate::seasons;
use crate::status::{Said, Tone, ahead, air_day, clock, now_ms, of, today};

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
    /// What `profile` has watched and has of a series, and the series as it
    /// is saved. `allowed` is whether this device may transfer, `fullscreen`
    /// whether another app holds the preparations back.
    pub fn read(
        r: &Repo,
        profile: ProfileId,
        catalog: CatalogId,
        device: &DeviceSettings,
        allowed: bool,
        fullscreen: bool,
    ) -> anyhow::Result<(Self, Option<Arc<SavedCatalog>>)> {
        let follow = r.follow_of(profile, catalog)?;
        let show = match &follow {
            Some(_) => shows(r, profile, device, allowed, fullscreen, now_ms())?
                .into_iter()
                .find(|s| s.follow.catalog == catalog),
            None => None,
        };
        let watched = r.watched_episodes(profile, catalog)?;
        let saved = r.catalog(catalog)?;
        let episodes = saved.as_ref().map_or(&[][..], |saved| &saved.episodes);
        let next = next_episode(episodes, &watched);
        let left = left(episodes, &watched, now_ms());
        let following = Self {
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
    }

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
    pub fn tone(&self, number: Number) -> Option<Tone> {
        let watching = matches!(
            self.progress.get(&number),
            Some((position, Some(duration))) if *position > 0 && *duration > 0
        );
        self.said(number)
            .filter(|_| !watching)
            .map(|said| said.tone)
    }

    fn said(&self, number: Number) -> Option<Said> {
        let show = self.show.as_ref().filter(|s| s.next == Some(number))?;
        match show.readiness {
            Readiness::CaughtUp | Readiness::Unannounced | Readiness::Scheduled { .. } => None,
            _ => Some(of(show, now_ms())),
        }
    }
}

/// Whether a refresh gave the `shown` episodes other numbers. One that only
/// added episodes or changed what is said of them did not.
pub fn numbered_otherwise(shown: &[CatalogEpisode], saved: &[CatalogEpisode]) -> bool {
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

/// Which episode comes after one.
#[derive(Clone, Copy)]
pub enum After {
    /// The next one not watched yet: what an episode that ended offers.
    Unwatched,
    /// The one right after it, watched or not: the player's Next button.
    Following,
}

/// The regular episode `after` the one `finished` is, for `profile`, if it
/// has aired.
pub fn next_card(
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
        None => Work::opening(TRANSIENT - 1, &title.name, name, open),
    };
    Ok(Some((card, line)))
}

/// What a season's page offers to download of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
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
    pub fn text(&self) -> String {
        match self {
            Offer::Season(_) => "Download season".into(),
            Offer::Unwatched(some) => format!("Download {} unwatched", some.len()),
            Offer::Rest(some) => format!("Download the rest ({})", some.len()),
            Offer::Here => "In Downloads".into(),
        }
    }

    /// The same where the season is not beside it.
    pub fn of(&self, season: u32) -> String {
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
pub fn offer(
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
pub fn can_download(episode: &CatalogEpisode, now: i64) -> bool {
    !episode.special
        && episode.season > 0
        && episode.number.is_some()
        && available_from(episode).is_some_and(|at| at <= now)
}

/// What a film's page says of downloading it. All but the first two are said
/// of a download that is there, and lead to its row, which can stop it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilmOffer {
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
    pub fn text(self) -> &'static str {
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
    pub fn of(self, name: &str) -> String {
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
pub fn unreleased(film: &CatalogTitle, now: i64) -> Option<String> {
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

/// Episodes of one season, or a film, that wait for a source.
#[derive(Clone, Debug, PartialEq)]
pub struct WantedSeason {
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
    pub fn name(&self) -> String {
        match self.episodes.as_slice() {
            _ if self.title.kind == TitleKind::Movie => self.title.name.clone(),
            [one] => format!("{} · S{} E{one}", self.title.name, self.season),
            _ => format!("{} · Season {}", self.title.name, self.season),
        }
    }

    /// "Episodes 1–3, 5 and 7", when there are several.
    pub fn which(&self) -> Option<String> {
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
    pub fn state(&self, allowed: bool, paused: bool) -> (String, bool) {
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
pub fn wanted(r: &Repo, profile: ProfileId) -> anyhow::Result<Vec<WantedSeason>> {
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
