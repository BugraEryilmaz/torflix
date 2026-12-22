//! Home beyond the library: Up Next, Newly Available, Coming Soon,
//! Recommended, Watchlist and Favorites, the marks on titles, opening a card's
//! title page, and fetching TMDB's suggestions in the background.
//!
//! Everything Home shows is read from the database, so it works offline.
//! Suggestions are fetched when TMDB is set up and kept for later.

use std::collections::{HashMap, HashSet};

use gpui::{Context, SharedString, Window};
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::follow::{RECENT_MS, Readiness, available_from, find, next_episode};
use torflix_core::policy::suggest::{self, Candidate, Key, Seed, SeedKind, Taste};
use torflix_core::{ProfileId, ProfileSettings};
use torflix_store::{CatalogLink, POPULAR, Repo, TitleRef, seed_key, seed_name};

use crate::background::readiness::shows;
use crate::ui::home::Shell;
use crate::ui::library::{Badge, Open, Saved, TRANSIENT, Work};
use crate::ui::settings::TMDB;
use crate::ui::status::{day, of};
use crate::ui::style::Tone;

/// Recommended holds at most this many cards.
const RECOMMENDED: usize = 40;
/// A seed's related titles are fetched again after this long.
const RELATED_EVERY_MS: i64 = 3 * 86_400_000;
/// Popular titles are fetched again after this long.
const POPULAR_EVERY_MS: i64 = 86_400_000;

/// A stable card ID for a title on one shelf.
pub(crate) fn card_id(shelf: u64, key: Key, episode: Option<(u32, u32)>) -> u64 {
    let (season, number) = episode.unwrap_or_default();
    let mut x = (key.1)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(match key.0 {
            TitleKind::Movie => 1,
            TitleKind::Series => 2,
        })
        .wrapping_add((season as u64) << 20 | number as u64);
    x ^= x >> 31;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 29;
    TRANSIENT + (shelf << 36) + (x & ((1 << 36) - 1))
}

pub(crate) fn kind_name(kind: TitleKind) -> &'static str {
    match kind {
        TitleKind::Movie => "Movie",
        TitleKind::Series => "Series",
    }
}

fn episode_name(number: (u32, u32), name: &str) -> String {
    if name.is_empty() {
        format!("S{} E{}", number.0, number.1)
    } else {
        format!("S{} E{} · {name}", number.0, number.1)
    }
}

/// The seeds of a profile's suggestions: favorites, finished titles and
/// follows.
fn taste_seeds(r: &Repo, profile: ProfileId) -> anyhow::Result<Vec<Seed>> {
    let mut all = Vec::new();
    for feedback in r.feedback(profile)? {
        if feedback.favorite {
            all.push(Seed {
                key: feedback.title.key(),
                name: feedback.title.name.clone(),
                genres: feedback.title.genres.clone(),
                kind: SeedKind::Favorite,
                at_ms: feedback.updated_ms,
            });
        }
    }
    for (catalog, at) in r.finished_titles(profile)? {
        if let Some(saved) = r.catalog(catalog)?
            && let Some(title) = TitleRef::of_catalog(&saved.title)
        {
            all.push(Seed {
                key: title.key(),
                name: title.name,
                genres: title.genres,
                kind: SeedKind::Finished,
                at_ms: at,
            });
        }
    }
    for follow in r.follows(profile)? {
        if let Some(saved) = r.catalog(follow.catalog)?
            && let Some(title) = TitleRef::of_catalog(&saved.title)
        {
            all.push(Seed {
                key: title.key(),
                name: title.name,
                genres: title.genres,
                kind: SeedKind::Following,
                at_ms: follow.added_ms,
            });
        }
    }
    Ok(suggest::seeds(all))
}

/// Fill Home's suggested shelves for `profile` from the database.
pub(crate) fn load(
    r: &Repo,
    profile: ProfileId,
    settings: &ProfileSettings,
    saved: &mut Saved,
    now: i64,
) -> anyhow::Result<()> {
    let device = r.device_settings()?;
    let allowed = device.torrents_allowed;
    let followed: HashMap<i64, crate::background::readiness::Show> =
        shows(r, profile, &device, allowed, now)?
            .into_iter()
            .map(|s| (s.follow.catalog, s))
            .collect();
    let continuing: HashSet<_> = saved.continuing.iter().map(|(w, _)| w.id).collect();
    let mut series = r.started_series(profile)?;
    for follow in r.follows(profile)? {
        if !series.contains(&follow.catalog) {
            series.push(follow.catalog);
        }
    }
    let mut coming = Vec::new();
    let mut newly = Vec::new();
    let mut up_next: Vec<(u8, Work)> = Vec::new();
    for id in series {
        let Some(catalog) = r.catalog(id)? else {
            continue;
        };
        let Some(title) = TitleRef::of_catalog(&catalog.title) else {
            continue;
        };
        let watched = r.watched_episodes(profile, id)?;
        let next = next_episode(&catalog.episodes, &watched);
        let open = |episode| Open {
            title: title.clone(),
            catalog: Some(id),
            episode: Some(episode),
        };
        if let Some(number) = next
            && let Some(episode) = find(&catalog.episodes, number)
        {
            let name = episode_name(number, &episode.name);
            match available_from(episode) {
                Some(at) if at <= now => {
                    let link = CatalogLink {
                        id,
                        episode: Some(number),
                    };
                    let work = r.work_for(&link)?;
                    // How ready a followed series' episode is, over its
                    // poster. One that aired these days is news: it says so.
                    let fresh = now - at <= RECENT_MS;
                    let badge = match followed.get(&id) {
                        Some(s) => {
                            let said = of(s, now);
                            if fresh {
                                Badge::new(format!("New · {}", said.short), said.tone)
                            } else {
                                Badge::new(said.short, said.tone)
                            }
                        }
                        // Nothing prepares an episode of a series that is
                        // not followed, and its card says why it has no
                        // word of how ready it is: Play looks for a source
                        // when it is pressed.
                        None if fresh => Badge::new("New · Not followed", Tone::Quiet),
                        None => Badge::new("Not followed", Tone::Quiet),
                    };
                    let card = match work {
                        // Continue Watching already shows it, and says there
                        // how ready it is to go on.
                        Some(work) if continuing.contains(&work.id) => {
                            if let Some(show) = followed.get(&id) {
                                let said = of(show, now);
                                saved
                                    .badges
                                    .insert(work.id, Badge::new(said.short, said.tone));
                            }
                            None
                        }
                        Some(work) => {
                            let progress = r.progress(profile, work.id)?;
                            let mut card = Work::saved(&work, &progress);
                            card.title = title.name.clone().into();
                            card.detail = name.into();
                            card.open = Some(open(number));
                            card.artwork = title.poster.clone();
                            Some(card)
                        }
                        None => Some(Work::opening(
                            card_id(1, title.key(), Some(number)),
                            &title.name,
                            name,
                            open(number),
                        )),
                    };
                    let order = followed
                        .get(&id)
                        .map_or(UNFOLLOWED, |s| order(&s.readiness));
                    up_next.extend(card.map(|mut card| {
                        card.badge = Some(badge);
                        (order, card)
                    }));
                }
                Some(at) => {
                    let mut card = Work::opening(
                        card_id(3, title.key(), Some(number)),
                        &title.name,
                        name,
                        open(number),
                    );
                    card.badge = Some(Badge::new(day(at), Tone::Quiet));
                    coming.push((at, card));
                }
                None => {}
            }
        }
        // Episodes a followed series has had found lately, after the one
        // that is next.
        if followed.contains_key(&id) {
            for (number, found) in r.finds(id)? {
                let Some(episode) = find(&catalog.episodes, number) else {
                    continue;
                };
                let Some(at) = available_from(episode).filter(|at| *at <= now) else {
                    continue;
                };
                if now - at > RECENT_MS || watched.contains(&number) || Some(number) == next {
                    continue;
                }
                let mut detail = episode_name(number, &episode.name);
                if !found.quality.is_empty() {
                    detail += &format!(" · {}", found.quality);
                }
                let mut card = Work::opening(
                    card_id(2, title.key(), Some(number)),
                    &title.name,
                    detail,
                    open(number),
                );
                card.badge = Some(Badge::new("New", Tone::Accent));
                newly.push((at, card));
            }
        }
    }
    // What can be watched now leads, and what has no source yet is last.
    // Within each, the series watched most recently stays first.
    up_next.sort_by_key(|(order, _)| *order);
    saved
        .up_next
        .extend(up_next.into_iter().map(|(_, card)| card));
    coming.sort_by_key(|(at, card)| (*at, card.id));
    saved.coming = coming.into_iter().map(|(_, c)| c).collect();
    newly.sort_by_key(|(at, card)| (std::cmp::Reverse(*at), card.id));
    saved.newly = newly.into_iter().map(|(_, c)| c).collect();

    // Watchlist, Favorites and Recommended.
    let feedback = r.feedback(profile)?;
    let catalog_of = |title: &TitleRef| -> anyhow::Result<Option<i64>> {
        r.catalog_by_id(ids::tmdb(title.kind), &title.tmdb_id.to_string())
    };
    let marked = |shelf: u64, title: &TitleRef| -> anyhow::Result<Work> {
        let year = title.year.map(|y| format!(" · {y}")).unwrap_or_default();
        let mut card = Work::opening(
            card_id(shelf, title.key(), None),
            &title.name,
            format!("{}{year}", kind_name(title.kind)),
            Open {
                title: title.clone(),
                catalog: catalog_of(title)?,
                episode: None,
            },
        );
        card.suggestion = false;
        Ok(card)
    };
    for f in feedback.iter().filter(|f| f.favorite) {
        saved.favorites.push(marked(5, &f.title)?);
    }
    let mut watchlist: Vec<_> = feedback
        .iter()
        .filter_map(|f| Some((f.watchlist?, &f.title)))
        .collect();
    watchlist.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for (_, title) in watchlist {
        saved.watchlist.push(marked(7, title)?);
    }
    let seeds = taste_seeds(r, profile)?;
    let mut names: Vec<String> = seeds.iter().map(|s| seed_name(s.key)).collect();
    names.push(POPULAR.into());
    let mut titles: HashMap<Key, TitleRef> = HashMap::new();
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut index: HashMap<Key, usize> = HashMap::new();
    for row in r.suggestions(&names)? {
        let key = row.title.key();
        let at = *index.entry(key).or_insert_with(|| {
            candidates.push(Candidate {
                key,
                genres: row.title.genres.clone(),
                related: Vec::new(),
                popular: None,
            });
            candidates.len() - 1
        });
        match seed_key(&row.seed) {
            Some(seed) => candidates[at].related.push((seed, row.position)),
            None => candidates[at].popular = Some(row.position),
        }
        titles.entry(key).or_insert(row.title);
    }
    let mut exclude: HashSet<Key> = feedback
        .iter()
        .filter(|f| f.favorite || f.dismissed || f.watchlist.is_some())
        .map(|f| f.title.key())
        .collect();
    for (catalog, _) in r.finished_titles(profile)? {
        if let Some(saved) = r.catalog(catalog)?
            && let Some(title) = TitleRef::of_catalog(&saved.title)
        {
            exclude.insert(title.key());
        }
    }
    let taste = Taste {
        seeds,
        genres: settings.genres.clone(),
        exclude,
        now_ms: now,
    };
    for suggestion in suggest::recommend(&candidates, &taste, RECOMMENDED) {
        let Some(title) = titles.remove(&suggestion.key) else {
            continue;
        };
        let year = title.year.map(|y| format!(" · {y}")).unwrap_or_default();
        let name = title.name.clone();
        let mut card = Work::opening(
            card_id(4, title.key(), None),
            &name,
            format!("{}{year} · {}", kind_name(title.kind), suggestion.reason),
            Open {
                catalog: catalog_of(&title)?,
                title,
                episode: None,
            },
        );
        card.suggestion = true;
        card.caption = Some(suggestion.short.into());
        saved.recommended.push(card);
    }
    saved.fresh = !settings.started && !r.has_history(profile)?;
    Ok(())
}

/// Where an aired next episode stands in Up Next: the ones that play at
/// once, then the ones with a source that is being made ready, then the
/// ones of series that are not followed (Play looks for a source when it is
/// pressed), then the ones whose source gave out, then the ones nothing was
/// found for.
fn order(readiness: &Readiness) -> u8 {
    match readiness {
        Readiness::Ready { .. } | Readiness::Downloaded => 0,
        Readiness::Searching { .. } => 4,
        Readiness::Unavailable(_) => 3,
        _ if crate::ui::status::replacing(readiness) => 3,
        _ => 1,
    }
}

/// The place in Up Next of a next episode whose series is not followed:
/// see [`order`].
const UNFOLLOWED: u8 = 2;

/// Which suggestion lists are due, for the profile's seeds.
fn due(r: &Repo, profile: ProfileId, now: i64) -> anyhow::Result<Vec<(String, Option<Key>)>> {
    let mut due = Vec::new();
    for seed in taste_seeds(r, profile)? {
        let name = seed_name(seed.key);
        if r.suggestions_fetched(&name)?
            .is_none_or(|at| now - at > RELATED_EVERY_MS)
        {
            due.push((name, Some(seed.key)));
        }
    }
    if r.suggestions_fetched(POPULAR)?
        .is_none_or(|at| now - at > POPULAR_EVERY_MS)
    {
        due.push((POPULAR.into(), None));
    }
    Ok(due)
}

fn title_ref(suggested: torflix_providers::tmdb::Suggested) -> TitleRef {
    let hit = suggested.hit;
    TitleRef {
        kind: match hit.kind {
            torflix_providers::Kind::Movie => TitleKind::Movie,
            torflix_providers::Kind::Series => TitleKind::Series,
        },
        tmdb_id: hit.id,
        name: hit.name,
        year: hit.year,
        overview: hit.overview,
        poster: hit.poster,
        genres: suggested.genres,
    }
}

/// The cached copy of a TMDB poster, without fetching it.
pub(crate) fn cached_artwork(folder: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    let file = folder.join(format!("w342-{}", crate::ui::discover::artwork_name(path)?));
    file.is_file().then_some(file)
}

impl Shell {
    /// Fetch the suggestion lists that are due, then show them. Nothing is
    /// asked without a TMDB token, and a failure keeps the saved lists.
    pub(crate) fn refresh_suggestions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        if self.suggesting {
            self.suggest_again = true;
            return;
        }
        let Some(key) = self.credentials.get(TMDB).filter(|k| !k.trim().is_empty()) else {
            return;
        };
        self.suggesting = true;
        let (store, http) = (self.store.clone(), self.http.clone());
        let (send, receive) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let now = torflix_store::now_ms();
            let lists = match store.run_blocking(move |r| due(r, profile, now)) {
                Ok(lists) => lists,
                Err(e) => {
                    let _ = send.send_blocking(Err(format!("{e:#}")));
                    return;
                }
            };
            let mut fetched = 0;
            let mut failure = None;
            for (name, seed) in lists {
                let listed = match seed {
                    Some((kind, id)) => torflix_providers::meta::related(&http, &key, kind, id),
                    None => torflix_providers::meta::popular(&http, &key),
                };
                match listed {
                    Ok(listed) => {
                        let titles: Vec<TitleRef> = listed.into_iter().map(title_ref).collect();
                        if store
                            .run_blocking(move |r| r.save_suggestions(&name, &titles))
                            .is_ok()
                        {
                            fetched += 1;
                        }
                    }
                    // The saved list stays; the others are still tried.
                    Err(e) => failure = Some(e.to_string()),
                }
            }
            let _ = send.send_blocking(Ok((fetched, failure)));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = receive.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.suggesting = false;
                if std::mem::take(&mut shell.suggest_again) {
                    shell.refresh_suggestions(window, cx);
                }
                match result {
                    Ok((fetched, failure)) => {
                        if let Some(why) = failure {
                            log::info!("Suggestions not refreshed: {why}");
                        }
                        if fetched > 0 {
                            shell.refresh(None, window, cx);
                        }
                    }
                    Err(e) => log::warn!("Cannot read the suggestion seeds: {e}"),
                }
            });
        })
        .detach();
    }

    /// Play from anywhere but its page: the player's opening card answers
    /// at once and holds the screen while the page finds a source under it.
    pub(crate) fn hold_opening(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::home::Page;
        if self.session.is_some() || matches!(self.page, Page::Title | Page::Player) {
            return;
        }
        self.navigate(Page::Player);
        self.discover.looking = None;
        self.handoff = true;
        self.ask(window, cx);
        self.holding = Some(name.into());
        self.player_focus.focus(window, cx);
    }

    /// Open the title page a card stands for. A saved title opens from the
    /// database, so it works offline; one only suggested is looked up. With
    /// `play`, a movie then plays its best source.
    pub(crate) fn open_card(
        &mut self,
        open: Open,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if play {
            self.hold_opening(open.title.name.clone(), window, cx);
        }
        let again = open.clone();
        let title = open.title.clone();
        let wanted = open.catalog;
        let reply = self.store.run(move |r| {
            let id = match wanted {
                Some(id) => Some(id),
                None => r.catalog_by_id(ids::tmdb(title.kind), &title.tmdb_id.to_string())?,
            };
            match id {
                Some(id) => r.catalog(id),
                None => Ok(None),
            }
        });
        let artwork = self.paths.cache.join("artwork");
        // Whichever title the viewer opened last wins, saved or looked up.
        // A title search still running is superseded.
        self.discover.generation += 1;
        self.discover.searching = false;
        self.discover.status = format!("Opening “{}” · Esc to stop", open.title.name).into();
        self.notice = format!("Opening “{}”… Esc stops", open.title.name).into();
        cx.notify();
        let generation = self.discover.generation;
        // The title opens only where, and while, it was asked for.
        let from = self.page;
        let epoch = self.discover.open_epoch;
        cx.spawn_in(window, async move |this, cx| {
            let found = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match found {
                _ if shell.discover.generation != generation => {}
                _ if shell.page != from || shell.discover.open_epoch != epoch => {
                    shell.discover.status = SharedString::default();
                    shell.discover.choosing = false;
                    if shell.notice.starts_with("Opening") {
                        shell.notice = SharedString::default();
                    }
                    cx.notify();
                }
                Ok(Some(catalog)) => {
                    let poster = catalog
                        .title
                        .poster
                        .as_deref()
                        .and_then(|p| cached_artwork(&artwork, p));
                    let episode = open.episode.and_then(|(season, number)| {
                        catalog
                            .episodes
                            .iter()
                            .position(|e| e.season == season && e.number == Some(number))
                    });
                    shell.discover.status = SharedString::default();
                    // The title page takes the wish to choose a source; an
                    // episode's card acts on it once the episode is chosen.
                    let choosing = shell.discover.choosing;
                    shell.show_title(catalog, poster, play, window, cx);
                    if let Some(index) = episode {
                        if let Some(view) = shell.discover.title.as_mut() {
                            view.season = open.episode.map(|(s, _)| s);
                        }
                        // An episode's card plays it, as a movie's does.
                        if play {
                            shell.play_episode(index, window, cx);
                        } else {
                            shell.select_episode(index, window, cx);
                            if choosing {
                                shell.choose_source(window, cx);
                            }
                        }
                    }
                }
                Ok(None) => {
                    shell.discover.status = SharedString::default();
                    shell.open_suggested(&open.title, play, window, cx)
                }
                Err(e) => {
                    shell.end_handoff(window, cx);
                    shell.discover.choosing = false;
                    shell.discover.status = SharedString::default();
                    shell.fail(
                        format!("“{}” could not be opened. Try again.", again.title.name),
                        crate::ui::home::Retry::OpenCard(Box::new(again), play),
                        format!("{e:#}"),
                        cx,
                    )
                }
            });
        })
        .detach();
    }

    /// Look up a title that is not saved yet, as a search result opens.
    fn open_suggested(
        &mut self,
        title: &TitleRef,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.credentials.get(TMDB).is_none() {
            self.end_handoff(window, cx);
            self.report(
                format!(
                    "“{}” is not saved on this computer yet. Add a TMDB token in Settings (S) \
                     to open it.",
                    title.name
                ),
                cx,
            );
            return;
        }
        let hit = torflix_providers::tmdb::Hit {
            id: title.tmdb_id,
            kind: match title.kind {
                TitleKind::Movie => torflix_providers::Kind::Movie,
                TitleKind::Series => torflix_providers::Kind::Series,
            },
            name: title.name.clone(),
            year: title.year,
            overview: title.overview.clone(),
            poster: title.poster.clone(),
        };
        self.look_up(hit, play, window, cx);
    }

    /// The card selected on Home.
    fn selected_open(&self) -> Option<(Open, bool)> {
        let work = self.selected_work()?;
        Some((work.open.clone()?, work.suggestion))
    }

    /// T on Home: the selected card's title page.
    pub(crate) fn details_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected_open() {
            Some((open, _)) => self.open_card(open, false, window, cx),
            None => {
                self.notice = "This card has no title page. Correct its title with E to link it \
                               to the catalog."
                    .into();
                cx.notify();
            }
        }
    }

    /// Save a favorite or dismissal, then reload Home.
    fn feedback(
        &mut self,
        title: TitleRef,
        favorite: Option<bool>,
        dismissed: Option<bool>,
        done: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self
            .store
            .run(move |r| r.set_feedback(profile, &title, favorite, dismissed));
        self.notice = done.into();
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match saved {
                Ok(()) => {
                    shell.refresh(None, window, cx);
                    // Liking a title adds a seed: fetch its related titles.
                    shell.refresh_suggestions(window, cx);
                    shell.load_marks(cx);
                }
                Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// F on Home: like the selected card's title, or stop liking it.
    pub(crate) fn favorite_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((open, _)) = self.selected_open().filter(|(o, _)| o.title.tmdb_id != 0) else {
            self.notice = "Only TMDB catalog titles can be favorites".into();
            cx.notify();
            return;
        };
        let on = !self.favorites.contains(&open.title.key());
        self.set_favorite(open.title, on, window, cx);
    }

    pub(crate) fn set_favorite(
        &mut self,
        title: TitleRef,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let done = if on {
            format!("Added “{}” to Favorites", title.name)
        } else {
            format!("Removed “{}” from Favorites", title.name)
        };
        if on {
            self.favorites.insert(title.key());
        } else {
            self.favorites.remove(&title.key());
        }
        self.feedback(title, Some(on), None, done, window, cx);
    }

    /// V on Home: keep the selected card's title for later, or no longer.
    pub(crate) fn watchlist_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((open, _)) = self.selected_open().filter(|(o, _)| o.title.tmdb_id != 0) else {
            self.notice = "Only TMDB catalog titles can be on the watchlist".into();
            cx.notify();
            return;
        };
        self.toggle_watchlist(open.title, window, cx);
    }

    /// Put `title` on the watchlist, or take it off. It says nothing of what
    /// the viewer likes, so suggestions stay as they are.
    pub(crate) fn toggle_watchlist(
        &mut self,
        title: TitleRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let on = !self.watchlist.contains(&title.key());
        if on {
            self.watchlist.insert(title.key());
            self.notice = format!("Added “{}” to the watchlist", title.name).into();
        } else {
            self.watchlist.remove(&title.key());
            self.notice = format!("Removed “{}” from the watchlist", title.name).into();
        }
        let reply = self
            .store
            .run(move |r| r.set_watchlist(profile, &title, on));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                match saved {
                    Ok(()) => shell.refresh(None, window, cx),
                    Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
                }
                shell.load_marks(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// X on Home: hide the selected suggestion. U brings it back.
    pub(crate) fn dismiss_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((open, true)) = self.selected_open() else {
            self.notice = "Only suggestions can be dismissed".into();
            cx.notify();
            return;
        };
        let done = format!("Dismissed “{}”. U brings it back.", open.title.name);
        self.dismissed.push(open.title.clone());
        self.feedback(open.title, None, Some(true), done, window, cx);
    }

    /// U on Home: bring back the last dismissed suggestion.
    pub(crate) fn undo_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.dismissed.pop() else {
            self.notice = "Nothing to bring back".into();
            cx.notify();
            return;
        };
        let done = format!("Brought back “{}”", title.name);
        self.feedback(title, None, Some(false), done, window, cx);
    }

    /// Read which titles the active profile likes, and keeps for later.
    pub(crate) fn load_marks(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self.store.run(move |r| r.feedback(profile));
        cx.spawn(async move |this, cx| {
            let Ok(feedback) = reply.await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                if shell.profile.as_ref().map(|p| p.id) != Some(profile) {
                    return;
                }
                shell.favorites = feedback
                    .iter()
                    .filter(|f| f.favorite)
                    .map(|f| f.title.key())
                    .collect();
                shell.watchlist = feedback
                    .iter()
                    .filter(|f| f.watchlist.is_some())
                    .map(|f| f.title.key())
                    .collect();
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_ids_are_stable_transient_and_per_shelf() {
        let key = (TitleKind::Series, 77);
        let a = card_id(1, key, Some((1, 2)));
        assert_eq!(a, card_id(1, key, Some((1, 2))));
        assert!(a >= TRANSIENT);
        assert_ne!(a, card_id(2, key, Some((1, 2))));
        assert_ne!(a, card_id(1, key, Some((1, 3))));
        assert_ne!(
            card_id(4, (TitleKind::Movie, 77), None),
            card_id(4, (TitleKind::Series, 77), None)
        );
    }
}
