//! Home beyond the library: Up Next, Newly Available, Coming Soon,
//! Recommended, Watchlist and Favorites, the marks on titles, opening a card's
//! title page, and having suggestions made in the background.
//!
//! Everything Home shows is read from the database, so it works offline.

use std::collections::{HashMap, HashSet};

use gpui::{Context, SharedString, Window};
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::follow::{
    RECENT_MS, Readiness, available_from, find, left, next_airing, next_episode,
};
use torflix_core::policy::suggest::Key;
use torflix_core::{ProfileId, ProfileSettings};
use torflix_store::{CatalogLink, Repo, TitleRef};

use crate::background::readiness::shows;
use crate::recommend;
use crate::ui::home::{CONTINUING, Shell};
use crate::ui::library::{Badge, Open, Saved, TRANSIENT, Work};
use crate::ui::settings::TMDB;
use crate::ui::status::{air_day, capital, day, of};
use crate::ui::style::Tone;
use crate::ui::taste::TurnDown;

/// What the shell knows of the suggestions it makes.
#[derive(Default)]
pub(crate) struct Tasting {
    /// What they were last made from.
    pub stamp: Option<u64>,
    /// What they were made with, and what that still lacks.
    pub with: recommend::With,
    /// The index of series they were made from.
    pub index: Option<torflix_recommend::IndexAbout>,
    /// Why the chosen model could not be used.
    pub failed: Option<SharedString>,
    /// What TMDB said it does not have, not asked for again until Torflix
    /// starts anew.
    pub gone: HashSet<recommend::Fetch>,
}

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

/// Fill Home's suggested shelves for `profile` from the database.
pub(crate) fn load(
    r: &Repo,
    profile: ProfileId,
    settings: &ProfileSettings,
    saved: &mut Saved,
    fullscreen: bool,
    now: i64,
) -> anyhow::Result<()> {
    let history = r.history(profile, now)?;
    // What the viewer stopped is not offered again until they go back to it.
    let stopped: HashSet<Key> = history
        .iter()
        .filter(|t| t.stopped)
        .map(|t| t.key)
        .collect();
    let titles = &saved.titles;
    saved.continuing.retain(|(work, _)| {
        let title = titles.get(&work.id);
        title.is_none_or(|(_, title)| !stopped.contains(&title.key()))
    });
    for (link, title, progress) in r.begun_elsewhere(profile, CONTINUING)? {
        if stopped.contains(&title.key()) {
            continue;
        }
        let detail = match link.episode {
            Some(number) => {
                let catalog = r.catalog(link.id)?;
                let episode = catalog.as_ref().and_then(|c| find(&c.episodes, number));
                episode_name(number, episode.map_or("", |e| e.name.as_str()))
            }
            None => title.year.map(|y| y.to_string()).unwrap_or_default(),
        };
        let mut card = Work::opening(
            card_id(13, title.key(), link.episode),
            &title.name.clone(),
            detail,
            Open {
                title,
                catalog: Some(link.id),
                episode: link.episode,
            },
        );
        card.played = progress.resume_at();
        card.duration = progress.duration_ms.map(|d| d as f64 / 1000.);
        saved.elsewhere.push((progress.last_played_ms, card));
    }
    let device = r.device_settings()?;
    let allowed = device.torrents_allowed;
    let followed: HashMap<i64, crate::background::readiness::Show> =
        shows(r, profile, &device, allowed, fullscreen, now)?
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
    let offers = r.follow_offers(profile)?;
    let mut unrated = r.unrated(profile, now)?.into_iter();
    saved.unrated = unrated.find(|of| !stopped.contains(&of.title.key()));
    let mut coming = Vec::new();
    let mut newly = Vec::new();
    let mut up_next: Vec<(u8, Work)> = Vec::new();
    for id in series {
        let Some(catalog) = r.catalog(id)? else {
            continue;
        };
        saved.airs = [saved.airs, next_airing(&catalog.episodes, now)]
            .into_iter()
            .flatten()
            .min();
        let Some(title) = TitleRef::of_catalog(&catalog.title) else {
            continue;
        };
        if stopped.contains(&title.key()) {
            continue;
        }
        if offers.contains(&id) {
            saved.follow_offers.push((id, title.name.clone()));
        }
        // What is followed was gone through just above.
        let (watched, next, left) = match followed.get(&id) {
            Some(show) => (show.watched.clone(), show.next, show.left),
            None => {
                let watched = r.watched_episodes(profile, id)?;
                let next = next_episode(&catalog.episodes, &watched);
                let left = left(&catalog.episodes, &watched, now);
                (watched.into(), next, left)
            }
        };
        let left: Option<SharedString> = left.map(|left| left.label().into());
        if let Some(left) = &left {
            saved.left.insert(id, left.clone());
        }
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
                    // Begun on another device: Continue Watching has it.
                    let begun = saved.elsewhere.iter_mut().find(|(_, card)| {
                        let open = card.open.as_ref();
                        open.is_some_and(|o| o.catalog == Some(id) && o.episode == next)
                    });
                    let begun = begun.map(|(_, card)| {
                        if let Some(show) = followed.get(&id) {
                            let said = of(show, now);
                            card.badge = Some(Badge::new(said.short, said.tone));
                        }
                    });
                    let card = match work {
                        _ if begun.is_some() => None,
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
                        card.left_of_series = left;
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
                    let dated = episode.stamp_ms.is_none();
                    card.badge = Some(Badge::new(capital(&day(at, dated, now)), Tone::Quiet));
                    coming.push(((air_day(at, dated), at), card));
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
    // What was made in the background, without what has been watched, liked
    // or turned down since.
    let mut left_out = recommend::left_out(r, profile, &history)?;
    for (shelf, shown) in recommend::SHELVES {
        let number = match shelf {
            recommend::FOR_YOU => 4,
            recommend::NEW => 8,
            recommend::LESSER_KNOWN => 9,
            recommend::DIFFERENT => 10,
            first if first == recommend::INTERESTS[0] => 11,
            _ => 12,
        };
        let mut cards = Vec::new();
        for pick in r.picks(profile, shelf)? {
            // Nor on two shelves.
            if !left_out.insert(pick.key) {
                continue;
            }
            // TMDB may not have been asked about it yet.
            let title = r.suggested_title(pick.key)?.unwrap_or(TitleRef {
                kind: pick.key.0,
                tmdb_id: pick.key.1,
                name: pick.name,
                year: pick.year,
                overview: String::new(),
                poster: None,
                genres: Vec::new(),
            });
            let year = title.year.map(|y| format!(" · {y}")).unwrap_or_default();
            let mut card = Work::opening(
                card_id(number, title.key(), None),
                &title.name.clone(),
                format!(
                    "{}{year} · {}",
                    kind_name(title.kind),
                    recommend::reason(&pick.because, 3)
                ),
                Open {
                    catalog: catalog_of(&title)?,
                    title,
                    episode: None,
                },
            );
            card.suggestion = true;
            card.caption = Some(recommend::reason(&pick.because, 1).into());
            cards.push(card);
            if cards.len() == shown {
                break;
            }
        }
        match number {
            4 => saved.recommended = cards,
            8 => saved.new = cards,
            9 => saved.lesser = cards,
            10 => saved.different = cards,
            _ => {
                let name = r.shelf_name(profile, shelf)?;
                if let Some(name) = name.filter(|_| !cards.is_empty()) {
                    saved.interests.push((name.into(), cards));
                }
            }
        }
    }
    saved.stopped = stopped;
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

/// The cached copy of a TMDB poster, without fetching it.
pub(crate) fn cached_artwork(folder: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    let file = folder.join(format!("w342-{}", crate::ui::discover::artwork_name(path)?));
    file.is_file().then_some(file)
}

impl Shell {
    /// Make the profile's suggestions again if anything they are made from
    /// changed, ask TMDB for what is missing, and show them. Nothing is
    /// asked without a TMDB token, and what cannot be fetched is tried again
    /// the next time.
    pub(crate) fn refresh_suggestions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        // Generated sample shelves are for layout checks, not a profile.
        if self.samples > 0 {
            return;
        }
        if self.suggesting {
            self.suggest_again = true;
            return;
        }
        self.suggesting = true;
        cx.spawn_in(window, async move |this, cx| {
            let made = Self::suggest(&this, profile, cx).await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.suggesting = false;
                if let Err(e) = made {
                    log::warn!("Suggestions could not be made: {e:#}");
                }
                if std::mem::take(&mut shell.suggest_again) {
                    shell.refresh_suggestions(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Make and fetch in turn until nothing is missing.
    async fn suggest(
        this: &gpui::WeakEntity<Self>,
        profile: ProfileId,
        cx: &mut gpui::AsyncWindowContext,
    ) -> anyhow::Result<()> {
        let mut waiting = false;
        // Nothing is asked for twice, so this comes to an end.
        let mut asked: HashSet<recommend::Fetch> = HashSet::new();
        let mut last_round = false;
        loop {
            let (store, data, last, key, http, mut apart) = this.update(cx, |shell, _| {
                (
                    shell.store.clone(),
                    shell.paths.data.clone(),
                    shell.taste.stamp,
                    shell.credentials.get(TMDB).filter(|k| !k.trim().is_empty()),
                    shell.http.clone(),
                    shell.taste.gone.clone(),
                )
            })?;
            let executor = cx.background_executor().clone();
            if let Some(made) = recommend::make(&store, &executor, data, profile, last).await? {
                waiting |= made.changed;
                this.update_in(cx, |shell, window, cx| {
                    shell.taste.stamp = Some(made.stamp);
                    shell.taste.with = recommend::With {
                        model: made.model,
                        index: made.index.is_some(),
                        unknown: made.unknown,
                        numberless: made.numberless,
                    };
                    shell.taste.index = made.index;
                    if let Some(why) = &made.failed {
                        log::warn!("The recommendation model was not used: {why}");
                    }
                    shell.taste.failed = made.failed.map(SharedString::from);
                    // Shelves do not shift again and again while a long
                    // history is looked up: the first and the last show.
                    if shell.all_suggested.is_empty() && std::mem::take(&mut waiting) {
                        shell.refresh(None, window, cx);
                    }
                })?;
            }
            let with = this.update(cx, |shell, _| shell.taste.with.clone())?;
            let Some(key) = key.filter(|_| !last_round) else {
                break;
            };
            apart.extend(&asked);
            let now = torflix_store::now_ms();
            let batch = store
                .run(move |r| recommend::due(r, profile, &with, &apart, now))
                .await?;
            if batch.is_empty() {
                break;
            }
            asked.extend(&batch);
            // Their posters are all that Home lacks.
            let faces = batch.iter().all(|f| matches!(f, recommend::Fetch::Card(_)));
            let (send, receive) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = send.send_blocking(recommend::fetch(&http, &key, &store, &batch));
            });
            let fetched = receive.recv().await?;
            let active = this.update_in(cx, |shell, window, cx| {
                shell.taste.gone.extend(fetched.gone);
                waiting |= faces && fetched.saved > 0;
                if faces && std::mem::take(&mut waiting) {
                    shell.refresh(None, window, cx);
                }
                shell.profile.as_ref().is_some_and(|p| p.id == profile)
            })?;
            if let Some(why) = fetched.failure {
                log::info!("Suggestions not refreshed: {why}");
                // What did come is put to use.
                last_round = true;
            }
            if !active {
                break;
            }
        }
        if waiting {
            this.update_in(cx, |shell, window, cx| shell.refresh(None, window, cx))?;
        }
        Ok(())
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

    /// Remember which suggestions stood in sight on Home, so that those passed
    /// over day after day make room for others. One day counts once.
    pub(crate) fn note_shown(&self) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let bounds = self.card_bounds.borrow();
        let size = self.window_size;
        let seen = |id: &u64| {
            bounds.get(id).is_some_and(|b| {
                let middle = b.center();
                let zero = gpui::px(0.);
                (zero..size.width).contains(&middle.x) && (zero..size.height).contains(&middle.y)
            })
        };
        let works = self.shelves.iter().flat_map(|s| s.works.iter());
        let shown: Vec<Key> = works
            .filter(|w| w.suggestion && seen(&w.id))
            .filter_map(|w| Some(w.open.as_ref()?.title.key()))
            .collect();
        if !shown.is_empty() {
            let now = torflix_store::now_ms();
            // Nobody waits for it, and nothing is lost if it fails.
            drop(self.store.run(move |r| r.expose(profile, &shown, now)));
        }
    }

    /// Look up a title that is not saved yet, as a search result opens.
    fn open_suggested(
        &mut self,
        title: &TitleRef,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.credentials.has(TMDB) {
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

    /// Save a favorite, then reload Home.
    fn feedback(
        &mut self,
        title: TitleRef,
        favorite: Option<bool>,
        done: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self
            .store
            .run(move |r| r.set_feedback(profile, &title, favorite, None));
        self.notice = done.into();
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match saved {
                Ok(()) => {
                    shell.sync_command(crate::sync::Command::Nudge);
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
        self.feedback(title, Some(on), done, window, cx);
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
                    Ok(()) => {
                        shell.sync_command(crate::sync::Command::Nudge);
                        shell.refresh(None, window, cx);
                    }
                    Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
                }
                shell.load_marks(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// X on Home: ask why the selected suggestion is turned down.
    pub(crate) fn dismiss_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((open, true)) = self.selected_open() else {
            self.notice = "Only suggestions can be turned down".into();
            cx.notify();
            return;
        };
        let card = self.selected_work().map(|w| w.id);
        let bounds = card.and_then(|id| self.card_bounds.borrow().get(&id).copied());
        let at = bounds.map_or(gpui::point(gpui::px(200.), gpui::px(200.)), |b| {
            gpui::point(b.left() + gpui::px(24.), b.top() + gpui::px(24.))
        });
        self.turning_down = Some(open.title);
        self.open_menu(at, TurnDown::items(), window, cx);
    }

    /// U on Home: take the last such answer back.
    pub(crate) fn undo_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((title, why)) = self.turned_down.pop() else {
            self.notice = "Nothing to bring back".into();
            cx.notify();
            return;
        };
        self.notice = format!("Brought back “{}”", title.name).into();
        self.say(title, why, false, window, cx);
    }

    /// Read what the active profile says of titles: which it likes, keeps
    /// for later, rated, saw elsewhere and stopped.
    pub(crate) fn load_marks(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self.store.run(move |r| {
            let history = r.history(profile, torflix_store::now_ms())?;
            let stopped = history.iter().filter(|t| t.stopped).map(|t| t.key);
            let marks = crate::ui::taste::Marks::of(r.marks(profile)?, stopped.collect());
            Ok((r.feedback(profile)?, marks))
        });
        cx.spawn(async move |this, cx| {
            let Ok((feedback, marks)) = reply.await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                if shell.profile.as_ref().map(|p| p.id) != Some(profile) {
                    return;
                }
                shell.marks = marks;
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
