//! Reading Home from the database: what was begun, what comes next in each
//! series, what was found lately, what is coming, what is suggested and what
//! the viewer marked. It needs no network.

use std::collections::{HashMap, HashSet};

use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::follow::{
    RECENT_MS, Readiness, available_from, find, left, next_airing, next_episode,
};
use torflix_core::policy::suggest::Key;
use torflix_core::{Profile, ProfileId, ProfileSettings};
use torflix_store::{CatalogLink, Repo, TitleRef};

use super::{Badge, Open, Saved, SharedString, TRANSIENT, Work};
use crate::background::readiness::shows;
use crate::recommend;
use crate::status::{Tone, air_day, capital, day, of};

/// Continue Watching holds at most this many cards.
pub const CONTINUING: usize = 40;

/// The active profile and what Home shows for it.
pub struct Active {
    pub profile: Profile,
    pub settings: ProfileSettings,
    pub saved: Saved,
    /// What `saved` shows, to tell the next reading from it.
    pub digest: u64,
}

/// With whether a `fullscreen` app holds background transfers now.
pub fn load_active(r: &Repo, profile: Profile, fullscreen: bool) -> anyhow::Result<Active> {
    r.use_profile(profile.id)?;
    let saved = load_saved(r, profile.id, fullscreen)?;
    Ok(Active {
        settings: r.profile_settings(profile.id)?,
        digest: saved.digest(),
        saved,
        profile,
    })
}

pub fn load_saved(r: &Repo, profile: ProfileId, fullscreen: bool) -> anyhow::Result<Saved> {
    let mut saved = Saved {
        continuing: r.continue_watching(profile, CONTINUING)?,
        library: r.library(profile)?,
        titles: r.work_titles()?,
        ..Default::default()
    };
    let settings = r.profile_settings(profile)?;
    load(
        r,
        profile,
        &settings,
        &mut saved,
        fullscreen,
        crate::status::now_ms(),
    )?;
    Ok(saved)
}

/// A stable card ID for a title on one shelf.
pub fn card_id(shelf: u64, key: Key, episode: Option<(u32, u32)>) -> u64 {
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

pub fn kind_name(kind: TitleKind) -> &'static str {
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
pub fn load(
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
        _ if crate::status::replacing(readiness) => 3,
        _ => 1,
    }
}

/// The place in Up Next of a next episode whose series is not followed:
/// see [`order`].
const UNFOLLOWED: u8 = 2;

/// A TMDB image path as a safe file name, if it has one.
pub fn artwork_name(path: &str) -> Option<String> {
    let name: String = path
        .trim_start_matches('/')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    (!name.is_empty() && !name.starts_with('.')).then_some(name)
}

/// The cached copy of a TMDB poster, without fetching it.
pub fn cached_artwork(folder: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    let file = folder.join(format!("w342-{}", artwork_name(path)?));
    file.is_file().then_some(file)
}

/// Artwork larger than this is not cached.
const ARTWORK_MAX: usize = 5 << 20;

/// The cached copy of a TMDB poster, fetched if missing.
pub fn poster(
    http: &torflix_providers::Http,
    folder: &std::path::Path,
    path: &str,
) -> Option<std::path::PathBuf> {
    let name = artwork_name(path)?;
    let file = folder.join(format!("w342-{name}"));
    if file.is_file() {
        return Some(file);
    }
    let url = format!("https://image.tmdb.org/t/p/w342/{name}");
    let bytes = http
        .send("tmdb-image", http.client().get(url))
        .inspect_err(|e| log::warn!("Cannot fetch artwork: {e}"))
        .ok()?;
    if bytes.len() > ARTWORK_MAX {
        return None;
    }
    std::fs::create_dir_all(folder).ok()?;
    let partial = folder.join(format!(".{name}.partial"));
    std::fs::write(&partial, &bytes).ok()?;
    std::fs::rename(&partial, &file).ok()?;
    Some(file)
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
