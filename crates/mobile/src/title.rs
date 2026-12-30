//! A title's page: what it is, its episodes, its sources, and playing it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use torflix_app::films::{Among, Finder, What};
use torflix_app::home::{self, card_id, kind_name};
use torflix_app::series::{FilmOffer, Following, Offer, offer, unreleased};
use torflix_app::sources::{self, Chosen, Step};
use torflix_app::status::{episode_day, now_ms, of, today};
use torflix_app::taste::Marks;
use torflix_app::{downloads, recommend, seasons, words};
use torflix_core::catalog::{CatalogEpisode, TitleKind, Video, choose_trailer, ids};
use torflix_core::policy::download::State as DownloadState;
use torflix_core::policy::follow::{FILM, Number};
use torflix_core::policy::health::{Health, Outcome};
use torflix_core::policy::release::{Candidate, Ranked, Tier, Verified, merge, rank};
use torflix_core::policy::torrent::videos;
use torflix_core::{ProfileId, WorkId, WorkKind};
use torflix_providers::meta;
use torflix_providers::search::{Event as Found, manual};
use torflix_store::{CatalogLink, SavedCatalog, TitleRef};
use torflix_torrent::{Cancel, Metainfo};

use crate::cards::{Card, Target, Tone};
use crate::core::{Inner, Torflix, lock};
use crate::playback::{Playback, Playing};
use crate::{PhoneError, Result, failed, said};

/// The page changed: read it again. Called on any thread.
#[uniffi::export(with_foreign)]
pub trait PageListener: Send + Sync {
    fn changed(&self);
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Season {
    pub number: u32,
    pub name: String,
    pub episodes: Vec<Episode>,
    /// "Download season", when there is something to download of it.
    pub download: Option<String>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Episode {
    pub season: u32,
    /// None for a special without one, which cannot be searched for.
    pub number: Option<u32>,
    pub name: String,
    pub day: String,
    /// "Next · 40% watched".
    pub status: Option<String>,
    pub tone: Tone,
    pub watched: bool,
    pub progress: Option<f32>,
    pub rating: Option<u8>,
}

/// What an episode is about.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Note {
    pub number: u32,
    pub overview: String,
    pub minutes: Option<u32>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct SourceRow {
    /// What it is asked for by.
    pub key: String,
    /// "1080p · HDR10".
    pub quality: String,
    /// "WEB-DL · H.265".
    pub made: String,
    /// "4.2 GB · 120 seeders · 1337x".
    pub facts: String,
    /// What a check found, or how well it is shared.
    pub mark: String,
    pub tone: Tone,
    pub notes: Vec<String>,
    /// The release's own name.
    pub release: String,
    pub best: bool,
    /// Why it is set aside, when it is.
    pub rejected: Option<String>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct ProviderRow {
    pub name: String,
    pub state: String,
    pub failed: bool,
}

/// One of the saved sources of the title.
#[derive(Clone, Debug, uniffi::Record)]
pub struct SavedSource {
    pub info_hash: String,
    pub file: u32,
    pub said: String,
    pub current: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct FileRow {
    pub file: u32,
    pub name: String,
    pub size: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Sources {
    pub rows: Vec<SourceRow>,
    pub providers: Vec<ProviderRow>,
    pub searching: bool,
    /// The computer asked them, not this phone.
    pub by_computer: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct TitleView {
    pub target: Target,
    pub name: String,
    pub year: Option<i32>,
    /// "Movie · 1 h 32 min · Drama".
    pub facts: String,
    pub release: Option<String>,
    pub overview: String,
    pub poster: Option<String>,
    pub cast: Vec<String>,
    /// "Directed by …".
    pub makers: Vec<String>,
    /// A YouTube address.
    pub trailer: Option<String>,
    pub favorite: bool,
    pub watchlist: bool,
    pub rating: Option<u8>,
    pub seen: bool,
    pub stopped: bool,
    pub seasons: Vec<Season>,
    /// The chosen episode, or the one Play would start.
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub followed: bool,
    pub notifies: bool,
    pub prepares: bool,
    /// How ready the next episode of a followed series is.
    pub ready: Option<String>,
    pub ready_tone: Tone,
    /// "8 left in season 2".
    pub left: Option<String>,
    /// "Play S1 E3", "Resume".
    pub play: String,
    /// The title, or its episode, was started and can be begun again.
    pub resumes: bool,
    /// What a press on Download does or says, for a film.
    pub download: Option<String>,
    /// It is among the downloads or waited for already.
    pub downloading: bool,
    /// Why it is suggested.
    pub why: Option<String>,
    /// What is being done to play it.
    pub status: String,
    /// Why the last Play did not start.
    pub trouble: Option<String>,
    pub sources: Option<Sources>,
    pub saved: Vec<SavedSource>,
    /// The videos of the torrent being added, to choose from.
    pub files: Vec<FileRow>,
}

struct Search {
    candidates: Vec<Candidate>,
    ranked: Vec<Ranked>,
    /// With what each found, or why it did not.
    providers: Vec<(String, Answer)>,
    done: bool,
    started: Instant,
    trusted: Vec<String>,
    by_computer: bool,
    cancel: Cancel,
}

#[derive(Clone, PartialEq)]
enum Answer {
    Searching,
    Found(usize),
    Failed(String),
    Skipped(String),
}

struct Files {
    metainfo: Metainfo,
    candidate: Candidate,
}

struct State {
    catalog: Arc<SavedCatalog>,
    /// Index into the catalog's episodes.
    episode: Option<usize>,
    search: Option<Search>,
    files: Option<Files>,
    status: String,
    trouble: Option<String>,
    /// The sources that just failed to play, by torrent, with why.
    avoid: Vec<(String, String)>,
    /// Ends what is being done to play it.
    cancel: Cancel,
}

#[derive(uniffi::Object)]
pub struct TitlePage {
    core: Arc<Inner>,
    listener: Arc<dyn PageListener>,
    /// It is no page: this profile waits for the title to be downloaded.
    waits: Option<ProfileId>,
    state: Mutex<State>,
}

/// The viewer gave up on a download while a source was looked for.
pub(crate) const NOBODY_WAITS: &str = "Nobody waits for it any more";

/// What tells a source from every other of the list.
fn key_of(candidate: &Candidate) -> String {
    let hash = candidate.info_hash.as_deref().unwrap_or_default();
    let file = candidate.file.as_deref().unwrap_or_default();
    format!("{hash}|{}|{file}", candidate.name)
}

#[uniffi::export]
impl Torflix {
    /// The page of a title: from the library, or looked up and saved there.
    pub fn open_title(
        &self,
        target: Target,
        listener: Arc<dyn PageListener>,
    ) -> Result<Arc<TitlePage>> {
        let core = self.0.clone();
        let (catalog, fresh) = core.saved_title(&target)?;
        let episode = target.number().and_then(|n| place_of(&catalog, n));
        let page = TitlePage::new(core, catalog, episode, listener, None);
        page.touch();
        if !fresh {
            page.refresh();
        }
        Ok(page)
    }
}

fn place_of(catalog: &SavedCatalog, (season, number): Number) -> Option<usize> {
    let mut episodes = catalog.episodes.iter();
    episodes.position(|e| e.season == season && e.number == Some(number))
}

impl Inner {
    /// The title as the library has it, or as TMDB does once it was saved.
    /// The second says that it was just looked up.
    pub fn saved_title(&self, target: &Target) -> Result<(Arc<SavedCatalog>, bool)> {
        let (kind, id, known) = (target.title().kind, target.tmdb_id, target.catalog);
        let saved = self.read(move |r| {
            let known = match known {
                Some(known) => Some(known),
                None => r.catalog_by_id(ids::tmdb(kind), &id.to_string())?,
            };
            known.map_or(Ok(None), |known| r.catalog(known))
        })?;
        match saved {
            Some(saved) => Ok((saved, false)),
            None => Ok((self.look_up(kind, id)?, true)),
        }
    }

    fn look_up(&self, kind: TitleKind, id: u64) -> Result<Arc<SavedCatalog>> {
        let key = self.tmdb()?;
        let (title, episodes) = meta::lookup(&self.http, &key, kind, id).map_err(failed)?;
        self.read(move |r| {
            let id = r.save_catalog(&title, &episodes)?;
            r.catalog(id)?
                .ok_or_else(|| anyhow::anyhow!("The saved title is missing"))
        })
    }
}

#[uniffi::export]
impl TitlePage {
    /// Everything the page shows now.
    pub fn view(&self) -> Result<TitleView> {
        let core = &self.core;
        let profile = core.someone()?;
        let (catalog, chosen) = {
            let state = lock(&self.state);
            (state.catalog.clone(), state.episode)
        };
        let (id, kind) = (catalog.id, catalog.title.kind);
        let title = TitleRef::of_catalog(&catalog.title);
        let key = title.as_ref().map(TitleRef::key);
        let (device, allowed) = (core.device(), core.may_transfer());
        let shown = catalog.clone();
        let read = core.read(move |r| {
            let following = match kind {
                TitleKind::Series => Following::read(r, profile, id, &device, allowed, false)?.0,
                TitleKind::Movie => Following::default(),
            };
            let episode = chosen.or_else(|| to_play(&shown, &following));
            let link = link_of(&shown, episode);
            let work = r.work_for(&link)?;
            let progress = match &work {
                Some(work) => Some(r.progress(profile, work.id)?),
                None => None,
            };
            let saved = work.as_ref().map_or(Ok(Vec::new()), |w| r.sources(w.id))?;
            let download = match (&work, kind) {
                (Some(work), TitleKind::Movie) => r.download_for_work(work.id)?,
                _ => None,
            };
            let wanted = kind == TitleKind::Movie
                && r.wanted_downloads()?
                    .iter()
                    .any(|w| w.profile == profile && w.catalog == id && w.episode == FILM);
            let marks = Marks::of(r.marks(profile)?, Default::default());
            let stopped = r
                .history(profile, now_ms())?
                .iter()
                .any(|t| t.stopped && Some(t.key) == key);
            let feedback = r.feedback(profile)?.into_iter();
            let feedback = feedback
                .filter(|f| Some(f.title.key()) == key)
                .map(|f| (f.favorite, f.watchlist.is_some()))
                .next();
            let why = match key {
                Some(key) => recommend::why(r, profile, key)?,
                None => None,
            };
            Ok((
                following, episode, work, progress, saved, download, wanted, marks, stopped,
                feedback, why,
            ))
        })?;
        let (
            following,
            episode,
            work,
            progress,
            saved,
            download,
            wanted,
            marks,
            stopped,
            feedback,
            why,
        ) = read;
        let settings = core.settings();
        let now = now_ms();
        let t = &catalog.title;
        let mut facts = vec![kind_name(t.kind).to_owned()];
        facts.extend(
            t.runtime
                .map(|m| torflix_app::status::duration(f64::from(m) * 60.)),
        );
        if !t.genres.is_empty() {
            facts.push(t.genres.join(", "));
        }
        facts.extend(t.network.clone());
        if !t.status.is_empty() && t.status != "Released" {
            facts.push(t.status.clone());
        }
        let region = settings.region.as_deref();
        let release = match t.kind {
            TitleKind::Movie => words::release_said(&t.releases_in(region), region, today(now)),
            TitleKind::Series => None,
        };
        let makers = t.credits.iter().filter(|c| !c.cast);
        let cast = t.credits.iter().filter(|c| c.cast);
        let shown = episode.and_then(|at| catalog.episodes.get(at));
        let number = shown.and_then(|e| Some((e.season, e.number?)));
        let resumes = progress.as_ref().is_some_and(|p| p.position_ms > 0);
        let verb = if resumes { "Resume" } else { "Play" };
        let rating = |episode| marks.rating(key?, episode);
        let show = following.show.as_ref();
        let ready = show.map(|show| of(show, now));
        let film = (kind == TitleKind::Movie).then(|| film_offer(download.as_ref(), wanted));
        let follow = following.follow.as_ref();
        let (favorite, watchlist) = feedback.unwrap_or_default();
        let state = lock(&self.state);
        Ok(TitleView {
            target: Target {
                season: number.map(|n| n.0),
                episode: number.map(|n| n.1),
                ..self.target_of(&catalog)
            },
            name: t.name.clone(),
            year: t.year,
            facts: facts.join(" · "),
            release,
            overview: t.overview.clone(),
            poster: t.poster.clone(),
            cast: cast
                .take(12)
                .map(|c| match c.role.is_empty() {
                    true => c.name.clone(),
                    false => format!("{} as {}", c.name, c.role),
                })
                .collect(),
            makers: makers.map(|c| format!("{}: {}", c.role, c.name)).collect(),
            trailer: trailer(&catalog, &settings).map(|v| Video::page(&v.key)),
            favorite,
            watchlist,
            rating: rating(None),
            seen: key.is_some_and(|key| marks.seen.contains(&key)),
            stopped,
            seasons: seasons_of(&catalog, &following, &marks, key, now),
            season: shown.map(|e| e.season),
            episode: number.map(|n| n.1),
            followed: follow.is_some(),
            notifies: follow.is_some_and(|f| f.notify),
            prepares: follow.is_some_and(|f| f.prepare.unwrap_or(settings.prepare)),
            ready_tone: ready.as_ref().map_or(Tone::Quiet, |said| said.tone.into()),
            ready: ready.map(|said| match said.detail.is_empty() {
                true => said.short,
                false => said.detail,
            }),
            left: following.left.map(|left| left.label()),
            play: match number {
                Some((season, number)) => format!("{verb} S{season} E{number}"),
                None => verb.into(),
            },
            resumes,
            download: film.map(|offer| match offer {
                FilmOffer::Waiting => unreleased(t, now).unwrap_or_else(|| offer.text().into()),
                _ => offer.text().to_owned(),
            }),
            downloading: film.is_some_and(|f| !matches!(f, FilmOffer::Download | FilmOffer::Again)),
            why,
            status: state.status.clone(),
            trouble: state.trouble.clone(),
            sources: state.search.as_ref().map(sources_of),
            saved: match work.as_ref().map(|w| &w.kind) {
                Some(WorkKind::Torrent { .. }) => saved
                    .iter()
                    .map(|s| SavedSource {
                        info_hash: s.info_hash.clone(),
                        file: s.file as u32,
                        said: saved_said(s),
                        current: s.current,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            files: state.files.as_ref().map(files_of).unwrap_or_default(),
        })
    }

    /// What is being done to play it. Does not block.
    pub fn status(&self) -> String {
        lock(&self.state).status.clone()
    }

    /// Titles like this one.
    pub fn related(&self) -> Result<Vec<Card>> {
        let profile = self.core.someone()?;
        let title = TitleRef::of_catalog(&lock(&self.state).catalog.title);
        let Some(key) = title.map(|t| t.key()) else {
            return Ok(Vec::new());
        };
        let cards = self.core.read(move |r| {
            let hidden = r.suppressed(profile, now_ms())?;
            let rows = r.suggestions(&[torflix_store::seed_name(key)])?.into_iter();
            let rows =
                rows.filter(|row| row.title.key() != key && !hidden.contains(&row.title.key()));
            Ok(rows
                .take(18)
                .map(|row| {
                    let title = row.title;
                    let year = title.year.map(|y| format!(" · {y}")).unwrap_or_default();
                    let detail = format!("{}{year}", kind_name(title.kind));
                    let id = card_id(6, title.key(), None);
                    let open = home::Open {
                        title: title.clone(),
                        catalog: None,
                        episode: None,
                    };
                    Card::of(&home::Work::opening(id, &title.name, detail, open))
                })
                .collect())
        })?;
        Ok(cards)
    }

    /// What the episodes of a season are about.
    pub fn notes(&self, season: u32) -> Result<Vec<Note>> {
        let id = lock(&self.state)
            .catalog
            .title
            .id(ids::TMDB_TV)
            .map(str::to_owned);
        let Some(id) = id.and_then(|id| id.parse().ok()) else {
            return Ok(Vec::new());
        };
        let notes = meta::season_notes(&self.core.http, &self.core.tmdb()?, id, season);
        let notes = notes.map_err(failed)?.into_iter();
        Ok(notes
            .map(|n| Note {
                number: n.number,
                overview: n.overview,
                minutes: n.runtime,
            })
            .collect())
    }

    /// The episode that Play and the sources are of.
    pub fn choose_episode(&self, season: u32, number: u32) {
        let mut state = lock(&self.state);
        let at = place_of(&state.catalog, (season, number));
        if state.episode != at {
            state.episode = at;
            state.forget_sources();
        }
        drop(state);
        self.listener.changed();
    }

    pub fn follow(&self, on: bool) -> Result<()> {
        let id = lock(&self.state).catalog.id;
        self.change(move |r, profile| match on {
            true => r.follow(profile, id),
            false => r.unfollow(profile, id),
        })
    }

    /// Whether new episodes are told of, and prepared ahead.
    pub fn set_follow(&self, notifies: bool, prepares: bool) -> Result<()> {
        let id = lock(&self.state).catalog.id;
        self.change(move |r, profile| r.set_follow(profile, id, Some(prepares), notifies))
    }

    pub fn mark_episode(&self, season: u32, number: u32, watched: bool) -> Result<()> {
        self.mark(vec![(season, number)], watched)
    }

    /// Every episode of a season that aired.
    pub fn mark_season(&self, season: u32, watched: bool) -> Result<()> {
        let episodes = self.aired(|n| n.0 == season);
        self.mark(episodes, watched)
    }

    /// This episode and every one before it.
    pub fn mark_up_to(&self, season: u32, number: u32) -> Result<()> {
        let episodes = self.aired(|n| n.0 > 0 && n <= (season, number));
        self.mark(episodes, true)
    }

    /// Watched, or not, for a film.
    pub fn mark_film(&self, watched: bool) -> Result<()> {
        let link = {
            let state = lock(&self.state);
            link_of(&state.catalog, None)
        };
        let target = self.target_of(&lock(&self.state).catalog);
        let work = self.core.read(move |r| r.work_for(&link))?;
        match work {
            Some(work) => {
                self.change(move |r, profile| r.mark(profile, work.id, watched).map(drop))
            }
            // It has no place in the library: the profile says it was seen.
            None => self.core.set_seen(&target, watched),
        }
    }

    /// Download the film, or the chosen episode.
    pub fn download(&self) -> Result<String> {
        let (catalog, episode) = self.playing_now()?;
        let number = match episode {
            Some(at) => {
                let e = &catalog.episodes[at];
                (e.season, e.number.unwrap_or_default())
            }
            None => FILM,
        };
        self.ask_for(catalog.id, vec![number])
    }

    /// Download what the page offers of a season.
    pub fn download_season(&self, season: u32) -> Result<String> {
        let profile = self.core.someone()?;
        let catalog = lock(&self.state).catalog.clone();
        let (id, device, allowed) = (catalog.id, self.core.device(), self.core.may_transfer());
        let following = self
            .core
            .read(move |r| Ok(Following::read(r, profile, id, &device, allowed, false)?.0))?;
        match offer(&catalog.episodes, &following, season, now_ms()) {
            Some(Offer::Season(some) | Offer::Unwatched(some) | Offer::Rest(some)) => {
                self.ask_for(id, some)
            }
            _ => Err(said("There is nothing left to download of it")),
        }
    }

    /// Look for sources, in the background.
    pub fn find_sources(self: Arc<Self>) -> Result<()> {
        self.playing_now()?;
        self.start_search(&Cancel::new())
    }

    /// Add a magnet link or a `.torrent` address of one's own to the
    /// sources. Answers with its key there.
    pub fn add_link(&self, link: String) -> Result<String> {
        let mut candidate = manual(link.trim())
            .ok_or_else(|| said("Paste a magnet link or an http(s) .torrent address"))?;
        let mut state = lock(&self.state);
        candidate.title = state.catalog.title.name.clone();
        let key = key_of(&candidate);
        let found = std::iter::once(candidate);
        let search = state
            .search
            .get_or_insert_with(|| Search::empty(&self.core));
        let all = found.chain(std::mem::take(&mut search.candidates));
        search.candidates = merge(all.collect());
        self.rerank(&mut state);
        drop(state);
        self.listener.changed();
        Ok(key)
    }

    /// Give up whatever is being done to play it. Does not block.
    pub fn stop(&self) {
        let mut state = lock(&self.state);
        state.cancel.cancel();
        state.status.clear();
        state.files = None;
        drop(state);
        self.listener.changed();
    }

    /// The page was left: its searches end too.
    pub fn leave(&self) {
        self.stop();
        if let Some(search) = &lock(&self.state).search {
            search.cancel.cancel();
        }
    }

    /// Play it: from the source it has, or the best one found now.
    pub fn play(self: Arc<Self>, from_start: bool) -> Result<Arc<Playback>> {
        self.clone()
            .playing(|cancel| self.play_now(from_start, cancel))
    }

    /// Play this source of the list and no other.
    pub fn play_source(self: Arc<Self>, key: String) -> Result<Arc<Playback>> {
        self.clone().playing(|cancel| {
            let candidate = {
                let state = lock(&self.state);
                let candidates = state.search.iter().flat_map(|s| &s.candidates);
                candidates.clone().find(|c| key_of(c) == key).cloned()
            };
            let candidate = candidate.ok_or_else(|| said("That source is no longer listed"))?;
            self.says(format!("Asking for {}", words::source_label(&candidate)));
            let (finder, _) = self.core.finder(cancel)?;
            let played = finder
                .resolve(&candidate, cancel)
                .map_err(said)
                .and_then(|metainfo| {
                    self.play_candidate(&*finder, candidate.clone(), metainfo, None, cancel)
                });
            if let Err(PhoneError::Failed(why)) = &played {
                self.mark_failed(&candidate, why);
            }
            played
        })
    }

    /// The file of an unclear torrent that holds the title.
    pub fn play_file(self: Arc<Self>, file: u32) -> Result<Arc<Playback>> {
        let files = lock(&self.state).files.take();
        let files = files.ok_or_else(|| said("Choose the source again"))?;
        self.clone().playing(|cancel| {
            let (finder, _) = self.core.finder(cancel)?;
            let file = Some(file as usize);
            self.play_candidate(&*finder, files.candidate, files.metainfo, file, cancel)
        })
    }

    /// Play the title from another of its saved sources.
    pub fn play_saved(self: Arc<Self>, info_hash: String, file: u32) -> Result<Arc<Playback>> {
        self.clone().playing(|cancel| {
            let (catalog, episode) = self.playing_now()?;
            let link = link_of(&catalog, episode);
            let work = self.core.read(move |r| r.work_for(&link))?;
            let work = work
                .ok_or_else(|| said("It is no longer in the library"))?
                .id;
            let chosen = self
                .core
                .read(move |r| r.use_source(work, &info_hash, file as usize))?;
            self.says("Opening the source");
            self.open(chosen.id, false, None, cancel)
        })
    }

    /// `playback` does not play, and why: play another source in its place.
    pub fn replace(self: Arc<Self>, playback: Arc<Playback>, why: String) -> Result<Arc<Playback>> {
        self.clone().playing(|cancel| {
            let why = sources::plain(&why);
            if let Some(hash) = playback.info_hash() {
                lock(&self.state).avoid.push((hash, why.clone()));
            }
            // Its engine or connection ends before another begins.
            playback.close();
            self.says(format!("The source did not play: {why}. Finding another."));
            self.find_and_play(cancel)
        })
    }
}

/// The episode Play on a series page starts: the next to watch, else the
/// first.
fn to_play(catalog: &SavedCatalog, following: &Following) -> Option<usize> {
    if catalog.title.kind == TitleKind::Movie {
        return None;
    }
    let first = || {
        let regular = catalog.episodes.iter().enumerate();
        let regular = regular.filter(|(_, e)| e.season > 0 && e.number.is_some());
        regular
            .min_by_key(|(_, e)| (e.season, e.number))
            .map(|(at, _)| at)
    };
    following
        .next
        .and_then(|next| place_of(catalog, next))
        .or_else(first)
}

fn link_of(catalog: &SavedCatalog, episode: Option<usize>) -> CatalogLink {
    let episode = episode.and_then(|at| catalog.episodes.get(at));
    CatalogLink {
        id: catalog.id,
        episode: episode.and_then(|e| Some((e.season, e.number?))),
    }
}

fn film_offer(download: Option<&torflix_store::Download>, wanted: bool) -> FilmOffer {
    match download {
        Some(d) => match d.state {
            DownloadState::Missing => FilmOffer::Again,
            DownloadState::Queued => FilmOffer::Queued(d.id),
            DownloadState::Running | DownloadState::Verifying => FilmOffer::Downloading(d.id),
            _ => FilmOffer::Here(d.id),
        },
        None if wanted => FilmOffer::Waiting,
        None => FilmOffer::Download,
    }
}

fn trailer<'a>(
    catalog: &'a SavedCatalog,
    settings: &torflix_core::ProfileSettings,
) -> Option<&'a Video> {
    let mut languages = settings.audio_languages.clone();
    languages.extend(settings.understood.iter().cloned());
    let title = &catalog.title;
    choose_trailer(
        title.videos.as_deref()?,
        &languages,
        title.original_language.as_deref(),
    )
}

fn seasons_of(
    catalog: &SavedCatalog,
    following: &Following,
    marks: &Marks,
    key: Option<torflix_core::policy::suggest::Key>,
    now: i64,
) -> Vec<Season> {
    let mut seasons: Vec<Season> = Vec::new();
    let mut episodes: Vec<&CatalogEpisode> = catalog.episodes.iter().collect();
    // Specials last, as nobody starts with them.
    episodes.sort_by_key(|e| (e.season == 0, e.season, e.number.is_none(), e.number));
    for e in episodes {
        if seasons.last().is_none_or(|s| s.number != e.season) {
            let offer = offer(&catalog.episodes, following, e.season, now);
            seasons.push(Season {
                number: e.season,
                name: match e.season {
                    0 => "Specials".into(),
                    n => format!("Season {n}"),
                },
                episodes: Vec::new(),
                download: offer
                    .filter(|offer| *offer != Offer::Here)
                    .map(|offer| offer.text()),
            });
        }
        let number = e.number.map(|n| (e.season, n));
        let place = number.and_then(|n| following.progress.get(&n));
        let progress = place.and_then(|(at, of)| {
            let of = of.filter(|of| *of > 0 && *at > 0)?;
            Some((*at as f32 / of as f32).clamp(0., 1.))
        });
        let season = seasons.last_mut().expect("pushed above");
        season.episodes.push(Episode {
            season: e.season,
            number: e.number,
            name: match e.name.is_empty() {
                true => "Untitled".into(),
                false => e.name.clone(),
            },
            day: episode_day(e.date.as_deref(), e.stamp_ms, now),
            status: number.and_then(|n| following.status(n)),
            tone: number
                .and_then(|n| following.tone(n))
                .map_or(Tone::Quiet, Tone::from),
            watched: number.is_some_and(|n| following.watched.contains(&n)),
            progress,
            rating: key.and_then(|key| marks.rating(key, Some(number?))),
        });
    }
    seasons
}

fn saved_said(source: &torflix_store::SavedSource) -> String {
    let quality = match source.quality.is_empty() {
        true => "Unknown quality",
        false => &source.quality,
    };
    let mut parts = vec![quality.to_owned(), words::size(source.size)];
    parts.extend(
        source
            .duration_ms
            .map(|ms| torflix_app::status::duration(ms as f64 / 1000.)),
    );
    parts.join(" · ")
}

fn sources_of(search: &Search) -> Sources {
    let best = torflix_core::policy::release::automatic(&search.ranked).map(|r| r.index);
    let rows = search.ranked.iter().filter_map(|ranked| {
        let candidate = search.candidates.get(ranked.index)?;
        let (quality, made) = words::plain_quality(candidate);
        let rejected = match &ranked.tier {
            Tier::Rejected(why) => Some(why.clone()),
            _ => None,
        };
        let (mark, tone) = match &candidate.verified {
            Some(Verified::Readable { rate_bps, .. }) => {
                (format!("Works · {}", words::rate(*rate_bps)), Tone::Good)
            }
            Some(Verified::Slow {
                rate_bps,
                needed_bps,
            }) => (
                format!(
                    "Too slow · {:.1} of {:.1} Mbit/s",
                    *rate_bps as f64 / 1e6,
                    *needed_bps as f64 / 1e6
                ),
                Tone::Caution,
            ),
            Some(Verified::Unanswered) => ("No answer".into(), Tone::Caution),
            Some(Verified::Failed(why)) => (words::failed_mark(why).into(), Tone::Caution),
            None => (words::health_word(candidate).into(), Tone::Quiet),
        };
        Some(SourceRow {
            key: key_of(candidate),
            quality,
            made,
            facts: format!(
                "{} · {} · {}",
                words::weight(candidate),
                words::seeders(candidate),
                candidate.providers()
            ),
            mark,
            tone,
            notes: words::brief_notes(ranked).into_iter().cloned().collect(),
            release: candidate.name.clone(),
            best: best == Some(ranked.index),
            rejected,
        })
    });
    let providers = search.providers.iter().map(|(name, answer)| ProviderRow {
        name: words::provider_name(name),
        state: match answer {
            Answer::Searching => "searching".into(),
            Answer::Found(1) => "1 release".into(),
            Answer::Found(n) => format!("{n} releases"),
            Answer::Failed(why) | Answer::Skipped(why) => why.clone(),
        },
        failed: matches!(answer, Answer::Failed(_) | Answer::Skipped(_)),
    });
    Sources {
        rows: rows.collect(),
        providers: providers.collect(),
        searching: !search.done,
        by_computer: search.by_computer,
    }
}

fn files_of(files: &Files) -> Vec<FileRow> {
    let all = &files.metainfo.files;
    let videos = videos(all).into_iter();
    videos
        .filter_map(|at| {
            let file = all.get(at)?;
            Some(FileRow {
                file: at as u32,
                name: file.path.rsplit('/').next().unwrap_or(&file.path).into(),
                size: words::size(file.size),
            })
        })
        .collect()
}

impl State {
    /// Another episode is chosen: what was found is of the one before.
    fn forget_sources(&mut self) {
        self.cancel.cancel();
        if let Some(search) = self.search.take() {
            search.cancel.cancel();
        }
        (self.files, self.trouble) = (None, None);
        self.status.clear();
        self.avoid.clear();
    }
}

impl Search {
    fn empty(core: &Inner) -> Self {
        let saved = sources::Saved::load(&lock(&core.credentials));
        Self {
            candidates: Vec::new(),
            ranked: Vec::new(),
            providers: Vec::new(),
            done: true,
            started: Instant::now(),
            trusted: sources::trusted(&saved),
            by_computer: false,
            cancel: Cancel::new(),
        }
    }
}

struct Nobody;

impl PageListener for Nobody {
    fn changed(&self) {}
}

impl TitlePage {
    fn new(
        core: Arc<Inner>,
        catalog: Arc<SavedCatalog>,
        episode: Option<usize>,
        listener: Arc<dyn PageListener>,
        waits: Option<ProfileId>,
    ) -> Arc<Self> {
        Arc::new(Self {
            listener,
            waits,
            state: Mutex::new(State {
                episode,
                search: None,
                files: None,
                status: String::new(),
                trouble: None,
                avoid: Vec::new(),
                cancel: Cancel::new(),
                catalog,
            }),
            core,
        })
    }

    /// A title no screen shows, to find a source of this episode, or of the
    /// film, for a profile that waits for it.
    pub(crate) fn unseen(
        core: Arc<Inner>,
        catalog: Arc<SavedCatalog>,
        number: Number,
        profile: ProfileId,
    ) -> Arc<Self> {
        let episode = place_of(&catalog, number);
        Self::new(core, catalog, episode, Arc::new(Nobody), Some(profile))
    }

    /// Find a source and keep it as the title's: the computer's own
    /// download, or the best one there is.
    pub(crate) fn find_to_download(self: &Arc<Self>, cancel: &Cancel) -> Result<()> {
        let (catalog, episode) = self.playing_now()?;
        if self.keep_kept(&catalog, episode, false, cancel)?.is_none() {
            self.find(cancel)?;
        }
        Ok(())
    }

    fn target_of(&self, catalog: &SavedCatalog) -> Target {
        let t = &catalog.title;
        let title = TitleRef::of_catalog(t).unwrap_or_else(|| TitleRef {
            kind: t.kind,
            tmdb_id: 0,
            name: t.name.clone(),
            year: t.year,
            overview: t.overview.clone(),
            poster: t.poster.clone(),
            genres: t.genres.clone(),
        });
        Target::of(&home::Open {
            title,
            catalog: Some(catalog.id),
            episode: None,
        })
    }

    /// A followed series was not left alone.
    fn touch(&self) {
        let id = lock(&self.state).catalog.id;
        let Some(profile) = self.core.profile() else {
            return;
        };
        if let Ok(true) = self.core.read(move |r| r.open_follow(profile, id)) {
            let command = torflix_app::background::Command::Reconcile;
            self.core.background.send(command);
        }
    }

    /// Look the title up again behind the page that shows it.
    fn refresh(self: &Arc<Self>) {
        let page = Arc::downgrade(self);
        let (core, title) = (self.core.clone(), lock(&self.state).catalog.clone());
        std::thread::spawn(move || {
            let kind = title.title.kind;
            let id = title
                .title
                .id(ids::tmdb(kind))
                .and_then(|id| id.parse().ok());
            let Some(Ok(saved)) = id.map(|id| core.look_up(kind, id)) else {
                return;
            };
            let Some(page) = page.upgrade() else {
                return;
            };
            let mut state = lock(&page.state);
            // The chosen episode is the same one under any other place.
            let chosen = link_of(&state.catalog, state.episode).episode;
            state.episode = chosen.and_then(|number| place_of(&saved, number));
            state.catalog = saved;
            drop(state);
            page.listener.changed();
        });
    }

    fn change(
        &self,
        change: impl FnOnce(&torflix_store::Repo, torflix_core::ProfileId) -> anyhow::Result<()>
        + Send
        + 'static,
    ) -> Result<()> {
        self.core.write(change)?;
        self.listener.changed();
        Ok(())
    }

    fn aired(&self, wanted: impl Fn(Number) -> bool) -> Vec<Number> {
        let state = lock(&self.state);
        let now = now_ms();
        let aired = state.catalog.episodes.iter().filter(|e| {
            torflix_core::policy::follow::available_from(e).is_some_and(|at| at <= now)
        });
        let numbers = aired.filter_map(|e| Some((e.season, e.number?)));
        numbers.filter(|n| wanted(*n)).collect()
    }

    fn mark(&self, episodes: Vec<Number>, watched: bool) -> Result<()> {
        let id = lock(&self.state).catalog.id;
        self.change(move |r, profile| r.mark_episodes(profile, id, &episodes, watched))?;
        self.core.suggest();
        Ok(())
    }

    fn ask_for(&self, catalog: i64, numbers: Vec<Number>) -> Result<String> {
        let root = downloads::root(&self.core.device());
        let asked = self
            .core
            .write(move |r, profile| seasons::ask(r, profile, catalog, &numbers, &root))?;
        self.core.pump();
        if asked.searching > 0 {
            self.core.seek_wanted();
        }
        self.core.changed(crate::Change::Downloads);
        self.listener.changed();
        Ok(match (asked.started, asked.searching) {
            (0, 0) => "It is in Downloads already.".into(),
            (_, 0) => format!("Downloading {}.", words::size(asked.size)),
            (0, _) => "Looking for a source. It is downloaded once one is found.".into(),
            (_, n) => format!(
                "Downloading {}, and {n} more once a source is found.",
                words::size(asked.size)
            ),
        })
    }

    /// The title and the episode that Play is of now.
    fn playing_now(&self) -> Result<(Arc<SavedCatalog>, Option<usize>)> {
        let (catalog, chosen) = {
            let state = lock(&self.state);
            (state.catalog.clone(), state.episode)
        };
        if catalog.title.kind == TitleKind::Movie {
            return Ok((catalog, None));
        }
        let at = match chosen {
            Some(at) => Some(at),
            None => {
                let profile = self.core.someone()?;
                let (id, device) = (catalog.id, self.core.device());
                let allowed = self.core.may_transfer();
                let following = self.core.read(move |r| {
                    Ok(Following::read(r, profile, id, &device, allowed, false)?.0)
                })?;
                to_play(&catalog, &following)
            }
        };
        let numbered = at.filter(|at| catalog.episodes[*at].number.is_some());
        let at = numbered.ok_or_else(|| said("Choose an episode first"))?;
        lock(&self.state).episode = Some(at);
        Ok((catalog, Some(at)))
    }

    fn says(&self, status: impl Into<String>) {
        lock(&self.state).status = status.into();
        self.listener.changed();
    }

    /// One try to play it, which `stop` ends.
    fn playing(
        self: Arc<Self>,
        play: impl FnOnce(&Cancel) -> Result<Arc<Playback>>,
    ) -> Result<Arc<Playback>> {
        let cancel = Cancel::new();
        {
            let mut state = lock(&self.state);
            state.cancel.cancel();
            state.cancel = cancel.clone();
            (state.trouble, state.files) = (None, None);
            state.status = "Opening".into();
        }
        self.listener.changed();
        let played = play(&cancel);
        let played = match played {
            Err(_) if cancel.is_cancelled() => Err(PhoneError::Cancelled),
            Ok(playback) if cancel.is_cancelled() => {
                playback.close();
                Err(PhoneError::Cancelled)
            }
            played => played,
        };
        if !cancel.is_cancelled() {
            let mut state = lock(&self.state);
            state.status.clear();
            if let Err(PhoneError::Failed(why)) = &played {
                state.trouble = Some(why.clone());
            }
        }
        self.listener.changed();
        played
    }

    fn play_now(self: &Arc<Self>, from_start: bool, cancel: &Cancel) -> Result<Arc<Playback>> {
        let (catalog, episode) = self.playing_now()?;
        let link = link_of(&catalog, episode);
        if let Some(work) = self.core.read(move |r| r.work_for(&link))? {
            self.says("Opening the saved source");
            let avoided = match &work.kind {
                WorkKind::Torrent { info_hash, .. } => {
                    let state = lock(&self.state);
                    state.avoid.iter().any(|(hash, _)| hash == info_hash)
                }
                WorkKind::LocalFile { .. } => false,
            };
            if !avoided {
                match self.open(work.id, from_start, None, cancel) {
                    Err(PhoneError::Failed(why)) => {
                        let WorkKind::Torrent { info_hash, .. } = work.kind else {
                            return Err(PhoneError::Failed(why));
                        };
                        let why = sources::plain(&why);
                        let status =
                            format!("The saved source did not play: {why}. Finding another.");
                        lock(&self.state).avoid.push((info_hash, why));
                        self.says(status);
                    }
                    opened => return opened,
                }
            }
        }
        if let Some(work) = self.keep_kept(&catalog, episode, true, cancel)? {
            return self.open(work, from_start, None, cancel);
        }
        self.find_and_play(cancel)
    }

    /// Keep the copy the computer has as the title's source, if it has one:
    /// a download, or one of the `files` of its owner's.
    fn keep_kept(
        &self,
        catalog: &SavedCatalog,
        episode: Option<usize>,
        files: bool,
        cancel: &Cancel,
    ) -> Result<Option<WorkId>> {
        let alone = lock(&self.core.state).phone.alone;
        if alone || !self.core.way.is_paired() || !lock(&self.state).avoid.is_empty() {
            return Ok(None);
        }
        self.says("Asking your computer");
        let kept = self.core.way.reach(cancel).and_then(|there| {
            let kept = there.kept(cancel).map_err(said)?;
            Ok((there, kept))
        });
        // Without it the film is looked for like any other.
        let Ok((there, kept)) = kept else {
            return Ok(None);
        };
        let title = &catalog.title;
        let id = title
            .id(ids::tmdb(title.kind))
            .and_then(|id| id.parse().ok());
        let link = link_of(catalog, episode);
        let copy = kept.into_iter().find(|kept| {
            kept.kind == Some(title.kind)
                && kept.tmdb_id == id
                && kept.episode == link.episode
                && (files || matches!(kept.what, What::Download(_)))
        });
        let Some(copy) = copy.filter(|_| id.is_some()) else {
            return Ok(None);
        };
        self.says("Opening your computer's copy");
        let name = sources::work_title(title, episode.map(|at| &catalog.episodes[at]));
        let kept = self.core.keep_copy(
            &there,
            &copy,
            Some((link, name)),
            self.waits.is_some(),
            cancel,
        );
        kept.map(Some)
    }

    fn find_and_play(self: &Arc<Self>, cancel: &Cancel) -> Result<Arc<Playback>> {
        let (work, slow) = self.find(cancel)?;
        self.open(work, false, slow, cancel)
    }

    /// Look for sources, and keep the best one that works as the title's.
    /// The second says that it is slow.
    fn find(self: &Arc<Self>, cancel: &Cancel) -> Result<(WorkId, Option<String>)> {
        let searched = {
            let mut state = lock(&self.state);
            let found = state.search.as_ref();
            let good = found.is_some_and(|s| !s.done || !s.candidates.is_empty());
            // What failed to play is not the one to try.
            let avoid = state.avoid.clone();
            if let Some(search) = state.search.as_mut() {
                for candidate in &mut search.candidates {
                    let failed = avoid.iter().find(|(hash, _)| {
                        let own = candidate.info_hash.as_deref();
                        own.is_some_and(|own| own.eq_ignore_ascii_case(hash))
                    });
                    if let Some((_, why)) = failed {
                        let why = format!("It did not play just now: {why}");
                        candidate.verified = Some(Verified::Failed(why));
                    }
                }
            }
            self.rerank(&mut state);
            good
        };
        if !searched {
            self.start_search(cancel)?;
        }
        self.says("Looking for sources");
        // The indexers get their time, unless one well shared is known.
        loop {
            if cancel.is_cancelled() {
                return Err(PhoneError::Cancelled);
            }
            let state = lock(&self.state);
            let Some(search) = &state.search else {
                return Err(PhoneError::Cancelled);
            };
            let shared = sources::well_shared(&search.ranked, &search.candidates);
            let waited = search.started.elapsed();
            let health = lock(&self.core.health);
            let awaiting = !search.done
                && search.providers.iter().any(|(name, answer)| {
                    *answer == Answer::Searching
                        && sources::awaited(health.get(name), waited, shared)
                });
            if sources::play_starts(&search.ranked, awaiting) {
                break;
            }
            if search.done {
                return Err(said(match search.candidates.is_empty() {
                    true => {
                        "No site lists a source for it yet. Try again later, or add a link \
                             of your own."
                    }
                    false => {
                        "No source is a confident match, so nothing started on its own. \
                              Choose one from the list: each says why it is uncertain."
                    }
                }));
            }
            drop((health, state));
            std::thread::sleep(Duration::from_millis(100));
        }
        let (catalog, episode) = self.playing_now()?;
        let episode = episode.map(|at| catalog.episodes[at].clone());
        let (asked, ranked) = {
            let state = lock(&self.state);
            let search = state.search.as_ref().ok_or(PhoneError::Cancelled)?;
            (search.candidates.clone(), search.ranked.clone())
        };
        let (finder, _) = self.core.finder(cancel)?;
        let among = Among {
            candidates: asked.clone(),
            ranked,
            title: catalog.title.clone(),
            episode,
        };
        let chosen = finder.choose(among, cancel, &mut |step| self.step(&asked, step));
        match chosen {
            Chosen::Play(picked) => {
                let candidate = asked.get(picked.index).cloned();
                let mut candidate = candidate.ok_or_else(|| said("The source is gone"))?;
                let slow = match &picked.verified {
                    Verified::Slow {
                        rate_bps,
                        needed_bps,
                    } => Some(format!(
                        "Every source is slow right now. This is the best of them, at {:.1} of \
                         the {:.1} Mbit/s it needs, so expect pauses.",
                        *rate_bps as f64 / 1e6,
                        *needed_bps as f64 / 1e6
                    )),
                    _ => None,
                };
                candidate.verified = Some(picked.verified);
                let work = self.keep(&candidate, &picked.metainfo, picked.file)?;
                self.says(format!("Starting {}", words::source_label(&candidate)));
                Ok((work, slow))
            }
            Chosen::Nothing(why) | Chosen::TooSlow(why) => Err(PhoneError::Failed(why)),
            Chosen::Cancelled => Err(PhoneError::Cancelled),
        }
    }

    /// Choosing the source moved on.
    fn step(&self, asked: &[Candidate], step: Step) {
        let mut state = lock(&self.state);
        match step {
            Step::Asking(1) => state.status = "Checking the best source".into(),
            Step::Asking(n) => state.status = format!("Checking {n} sources"),
            Step::Measuring(at) => {
                if let Some(candidate) = asked.get(at) {
                    state.status = format!("Starting {}", words::source_label(candidate));
                }
            }
            Step::Passed(_) => {}
            Step::Marked(at, verified) | Step::Measured(at, verified) => {
                let row = state.search.as_mut().and_then(|search| {
                    let mut candidates = search.candidates.iter_mut();
                    candidates.find(|c| asked.get(at).is_some_and(|a| c.same_release(a)))
                });
                if let Some(row) = row {
                    row.verified = Some(verified);
                }
                self.rerank(&mut state);
            }
        }
        drop(state);
        self.listener.changed();
    }

    fn mark_failed(&self, candidate: &Candidate, why: &str) {
        let mut state = lock(&self.state);
        if let Some(search) = state.search.as_mut() {
            let mut candidates = search.candidates.iter_mut();
            if let Some(row) = candidates.find(|c| c.same_release(candidate)) {
                row.verified = Some(Verified::Failed(why.into()));
            }
        }
        self.rerank(&mut state);
    }

    /// Check a resolved source, keep it as the title's, and open it.
    fn play_candidate(
        &self,
        finder: &dyn Finder,
        mut candidate: Candidate,
        metainfo: Metainfo,
        file: Option<usize>,
        cancel: &Cancel,
    ) -> Result<Arc<Playback>> {
        let (catalog, episode) = self.playing_now()?;
        let episode = episode.map(|at| &catalog.episodes[at]);
        let file = match file {
            Some(file) => file,
            None => {
                let files = &metainfo.files;
                let clear = sources::video_for(&candidate, files, &catalog.title, episode);
                match clear.map_err(said)? {
                    Some(file) => file,
                    None if videos(files).is_empty() => {
                        return Err(said("That torrent has no .mkv or .mp4 file"));
                    }
                    None => {
                        lock(&self.state).files = Some(Files {
                            metainfo,
                            candidate,
                        });
                        return Err(PhoneError::ChooseFile);
                    }
                }
            }
        };
        self.says(format!("Checking {}", words::source_label(&candidate)));
        let seconds = sources::runtime_seconds(&candidate, &catalog.title);
        let size = metainfo.files.get(file).map_or(0, |f| f.size);
        let needed = (seconds > 0).then(|| size * 8 / seconds);
        let verified = finder.verify(&metainfo, file, needed, cancel);
        let slow = match &verified {
            Verified::Failed(why) => return Err(PhoneError::Failed(why.clone())),
            Verified::Unanswered => return Err(said("Nobody who has it answers now")),
            Verified::Slow { .. } => {
                Some("This source is slow right now, so expect pauses.".to_owned())
            }
            Verified::Readable { .. } => None,
        };
        candidate.verified = Some(verified);
        let work = self.keep(&candidate, &metainfo, file)?;
        self.open(work, false, slow, cancel)
    }

    /// Save a source as the one the title plays from.
    fn keep(&self, candidate: &Candidate, metainfo: &Metainfo, file: usize) -> Result<WorkId> {
        let (catalog, episode) = self.playing_now()?;
        let link = link_of(&catalog, episode);
        let name = sources::work_title(&catalog.title, episode.map(|at| &catalog.episodes[at]));
        let source = sources::new_source(candidate, metainfo, file)
            .ok_or_else(|| said("It has no such file"))?;
        let waited = self.waits.is_some();
        self.core.read(move |r| {
            if waited {
                let kept = seasons::save_found(r, &link, &name, &source)?;
                return kept.ok_or_else(|| anyhow::anyhow!(NOBODY_WAITS));
            }
            let work = r.add_catalog_torrent(&link, &name, &source)?.work().id;
            let hash = &source.torrent.info_hash;
            Ok(r.use_source(work, hash, source.torrent.file)?.id)
        })
    }

    fn open(
        &self,
        work: WorkId,
        from_start: bool,
        notice: Option<String>,
        cancel: &Cancel,
    ) -> Result<Arc<Playback>> {
        self.core.play(
            Playing {
                work,
                from_start,
                notice,
                source: None,
            },
            cancel,
        )
    }

    fn rerank(&self, state: &mut State) {
        let settings = match self.waits {
            // Not always the profile in use.
            Some(profile) => self.core.read(move |r| r.profile_settings(profile)),
            None => Ok(self.core.settings()),
        };
        let mut prefs = sources::preferences(&settings.unwrap_or_default());
        let want = sources::want(&state.catalog.title);
        if let Some(search) = state.search.as_mut() {
            prefs.trusted = search.trusted.clone();
            search.ranked = rank(&search.candidates, &prefs, &self.core.capability, &want);
        }
    }

    /// Ask every site for sources of what Play is of, in the background.
    fn start_search(self: &Arc<Self>, cancel: &Cancel) -> Result<()> {
        let (catalog, episode) = self.playing_now()?;
        let request = sources::request(&catalog.title, episode.map(|at| &catalog.episodes[at]));
        let (finder, by_computer) = self.core.finder(cancel)?;
        let saved = sources::Saved::load(&lock(&self.core.credentials));
        // A computer has these too: the phone was set up from it.
        let names = sources::provider_names(&sources::sources(&self.core.device(), &saved));
        if names.is_empty() && !by_computer {
            return Err(said(
                "No sites are turned on to look for sources. Add some in Settings, or pair with \
                 your computer.",
            ));
        }
        let now = now_ms();
        let (mut providers, mut skip) = (Vec::new(), Vec::new());
        {
            let health = lock(&self.core.health);
            for name in names {
                let cooling = health.get(&name).filter(|h| h.cooling(now));
                let answer = match cooling {
                    Some(h) if !by_computer => {
                        skip.push(name.clone());
                        Answer::Skipped(h.describe(now))
                    }
                    _ => Answer::Searching,
                };
                providers.push((name, answer));
            }
        }
        let stop = Cancel::new();
        let search = Search {
            providers,
            done: false,
            by_computer,
            cancel: stop.clone(),
            ..Search::empty(&self.core)
        };
        {
            let mut state = lock(&self.state);
            if let Some(before) = state.search.replace(search) {
                before.cancel.cancel();
            }
        }
        self.listener.changed();
        let page = Arc::downgrade(self);
        std::thread::spawn(move || {
            let ended = finder.search(request, skip, &stop, &mut |event| {
                if let Some(page) = page.upgrade().filter(|_| !stop.is_cancelled()) {
                    page.heard(event);
                }
            });
            if let Some(page) = page.upgrade().filter(|_| !stop.is_cancelled()) {
                page.search_ended(ended.err());
            }
        });
        Ok(())
    }

    fn heard(&self, event: Found) {
        let (name, answer, outcome, elapsed) = match event {
            Found::Results {
                provider,
                candidates,
                elapsed,
            } => {
                let count = candidates.len();
                let mut state = lock(&self.state);
                if let Some(search) = state.search.as_mut() {
                    let mut all = std::mem::take(&mut search.candidates);
                    all.extend(candidates);
                    search.candidates = merge(all);
                }
                self.rerank(&mut state);
                (provider, Answer::Found(count), Outcome::Ok, Some(elapsed))
            }
            Found::Failed {
                provider,
                message,
                outcome,
                ..
            } => (provider, Answer::Failed(message), outcome, None),
            Found::Done => return,
        };
        self.core.record_health(&name, &outcome, elapsed);
        if let Some(search) = lock(&self.state).search.as_mut() {
            match search
                .providers
                .iter_mut()
                .find(|(known, _)| *known == name)
            {
                Some((_, slot)) => *slot = answer,
                None => search.providers.push((name, answer)),
            }
        }
        self.listener.changed();
    }

    fn search_ended(&self, failed: Option<String>) {
        if let Some(search) = lock(&self.state).search.as_mut() {
            search.done = true;
            for (_, answer) in &mut search.providers {
                if *answer == Answer::Searching {
                    *answer = Answer::Failed(failed.clone().unwrap_or_else(|| "No answer".into()));
                }
            }
        }
        self.listener.changed();
    }
}

impl Inner {
    fn record_health(&self, provider: &str, outcome: &Outcome, answered: Option<Duration>) {
        let mut all = lock(&self.health);
        let health = all
            .entry(provider.to_owned())
            .or_insert_with(|| Health::new(provider));
        health.record(outcome, now_ms());
        if let Some(elapsed) = answered {
            health.answered(elapsed.as_millis() as i64);
        }
        let health = health.clone();
        drop(self.store.run(move |r| r.save_health(&health)));
    }
}
