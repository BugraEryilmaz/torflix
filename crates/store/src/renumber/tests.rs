use std::collections::HashSet;
use std::path::Path;

use torflix_core::catalog::{
    CatalogTitle, ExternalId, ProviderEpisode, TitleKind, merge_episodes, merge_schedule,
};
use torflix_core::policy::follow::{find, left, next_episode, ready_key, release_key};
use torflix_core::policy::jobs::Job;
use torflix_core::policy::watch::{Checkpoint, Reason};
use torflix_sync_protocol::{Action, Outcome, apply};

use super::*;
use crate::catalog::CatalogLink;
use crate::{Db, Find, Mark, What};

/// The dates two real series had in both listings on 2026-12-24.
const LISTINGS: &str = include_str!("../../tests/fixtures/split-seasons.txt");
const TMDB: u64 = 86725;

fn listing(show: &str, provider: &str) -> Vec<ProviderEpisode> {
    let mut episodes = Vec::new();
    for line in LISTINGS.lines() {
        let mut words = line.split(' ');
        if words.next() != Some(show) || words.next() != Some(provider) {
            continue;
        }
        let season = words.next().unwrap().parse().unwrap();
        for (number, date) in (1..).zip(words) {
            episodes.push(ProviderEpisode {
                provider: provider.into(),
                season,
                number: Some(number),
                name: format!("{provider} {season}x{number}"),
                date: (date != "-").then(|| date.to_owned()),
                stamp_ms: (provider == ids::TVMAZE).then_some(1),
                special: false,
            });
        }
    }
    assert!(!episodes.is_empty());
    episodes
}

fn both(show: &str) -> (Vec<ProviderEpisode>, Vec<ProviderEpisode>) {
    (listing(show, ids::TVMAZE), listing(show, "tmdb"))
}

/// As the list was put together before the two were matched by date.
fn by_number(show: &str) -> Vec<CatalogEpisode> {
    let (scheduled, listed) = both(show);
    merge_episodes(&[scheduled, listed])
}

fn by_date(show: &str) -> Vec<CatalogEpisode> {
    let (scheduled, listed) = both(show);
    merge_schedule(scheduled, listed)
}

fn series() -> CatalogTitle {
    CatalogTitle {
        kind: TitleKind::Series,
        name: "Show".into(),
        original_name: None,
        year: Some(2019),
        original_language: None,
        overview: String::new(),
        runtime: None,
        status: String::new(),
        genres: Vec::new(),
        poster: None,
        ids: vec![ExternalId::new(ids::TMDB_TV, TMDB.to_string())],
        releases: Vec::new(),
        credits: Vec::new(),
        seasons: Vec::new(),
        network: None,
        timezone: None,
        videos: None,
    }
}

fn numbers(episodes: &[CatalogEpisode]) -> Vec<Number> {
    episodes
        .iter()
        .filter_map(|e| Some((e.season, e.number?)))
        .collect()
}

fn link(id: CatalogId, episode: Number) -> CatalogLink {
    CatalogLink {
        id,
        episode: Some(episode),
    }
}

#[test]
fn watched_seasons_stay_watched_and_the_new_one_is_new() {
    let (scheduled, listed) = both("hareketler");
    let lists = [
        merge_schedule(scheduled, listed.clone()),
        // The schedule did not answer.
        merge_schedule(Vec::new(), listed.clone()),
    ];
    for new in lists {
        assert_eq!(
            numbers(&new),
            numbers(&merge_episodes(std::slice::from_ref(&listed)))
        );
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let old = by_number("hareketler");
            let id = r.save_catalog(&series(), &old)?;
            r.mark_episodes(ada, id, &numbers(&old), true)?;
            assert_eq!(next_episode(&old, &r.watched_episodes(ada, id)?), None);

            // A later refresh, whatever it finds, moves nothing again.
            for again in [&new, &new, &by_date("hareketler")] {
                assert_eq!(r.save_catalog(&series(), again)?, id);
                let watched = r.watched_episodes(ada, id)?;
                let seasons: HashSet<Number> =
                    numbers(again).into_iter().filter(|n| n.0 < 9).collect();
                assert_eq!(watched, seasons);
                // TMDB has no date for that one: it aired by the next.
                let saved = r.catalog(id)?.unwrap().episodes.clone();
                assert_eq!(next_episode(&saved, &watched), Some((9, 1)));
                // What is left is the new season as well, and not the old.
                let left = left(&saved, &watched, i64::MAX).unwrap();
                assert_eq!(left.season, Some(9));
                assert!(r.revisions(id)?.is_empty());
            }
            Ok(())
        })
        .unwrap();
    }
}

#[test]
fn the_newest_season_has_its_own_dates() {
    let episodes = by_date("hareketler");
    let newest = find(&episodes, (9, 10)).unwrap();
    assert_eq!(newest.date.as_deref(), Some("2026-12-24"));
    assert_eq!((newest.conflict.as_ref(), newest.stamp_ms), (None, None));
    // S09E10 is last season's release: this one is the season after.
    assert_eq!(newest.release_number(), Some((10, 10)));
    let (new, old): (Vec<_>, Vec<_>) = episodes.iter().partition(|e| e.season == 9);
    let taken: HashSet<_> = old.iter().filter_map(|e| e.release_number()).collect();
    assert!(
        new.iter()
            .filter_map(|e| e.release_number())
            .all(|n| !taken.contains(&n))
    );
    // A guessed number is never one the schedule has for another episode.
    let (known, guessed): (Vec<_>, Vec<_>) = episodes
        .iter()
        .partition(|e| e.providers.iter().any(|p| p == ids::TVMAZE));
    let known: HashSet<_> = known.iter().filter_map(|e| e.release_number()).collect();
    assert!(
        guessed
            .iter()
            .filter_map(|e| e.release_number())
            .all(|n| !known.contains(&n))
    );
    // Last season has the schedule's instants, and its releases' number.
    let last = find(&episodes, (8, 2)).unwrap();
    assert_eq!(last.date.as_deref(), Some("2025-11-06"));
    assert_eq!((last.stamp_ms, last.released), (Some(1), Some((9, 2))));
    assert_eq!(last.providers, ["tmdb", "tvmaze"]);
    assert_eq!(last.name, "tmdb 8x2");
    // Another day's instant is not taken.
    let first = find(&episodes, (8, 1)).unwrap();
    assert_eq!((first.stamp_ms, first.released), (None, Some((9, 1))));
    assert!(first.conflict.is_some());
    // Where the numbers agree there is nothing to keep.
    assert_eq!(find(&episodes, (4, 1)).unwrap().released, None);
}

/// The schedule not answering leaves the numbers releases carry as they were,
/// also when that is the refresh that numbers the series otherwise.
#[test]
fn release_numbers_outlast_a_schedule_that_does_not_answer() {
    let without = merge_schedule(Vec::new(), listing("hareketler", "tmdb"));
    for lists in [
        vec![by_date("hareketler"), without.clone()],
        vec![by_number("hareketler"), without.clone(), without],
    ] {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let mut id = 0;
            for list in &lists {
                id = r.save_catalog(&series(), list)?;
            }
            let saved = r.catalog(id)?.unwrap().episodes.clone();
            for (own, released) in [((8, 2), (9, 2)), ((9, 10), (10, 10)), ((4, 1), (4, 1))] {
                assert_eq!(find(&saved, own).unwrap().release_number(), Some(released));
            }
            Ok(())
        })
        .unwrap();
    }
}

/// The date an episode is given for want of its own matches nothing: the old
/// first episode would be lost, and the second be taken for it.
#[test]
fn a_date_taken_from_the_next_episode_matches_nothing() {
    let list = |provider: &str, season, dates: [Option<&str>; 3]| -> Vec<ProviderEpisode> {
        (1..)
            .zip(dates)
            .map(|(number, date)| ProviderEpisode {
                provider: provider.into(),
                season,
                number: Some(number),
                name: String::new(),
                date: date.map(str::to_owned),
                stamp_ms: None,
                special: false,
            })
            .collect()
    };
    let (second, third) = (Some("2025-10-08"), Some("2025-10-15"));
    let old = merge_schedule(
        list(ids::TVMAZE, 2, [Some("2025-10-01"), second, third]),
        Vec::new(),
    );
    let new = merge_schedule(Vec::new(), list("tmdb", 1, [None, second, third]));
    let mut db = Db::open_in_memory().unwrap();
    db.transaction(|r| {
        let ada = r.create_profile("Ada")?.id;
        let id = r.save_catalog(&series(), &old)?;
        r.mark_episodes(ada, id, &[(2, 2)], true)?;
        r.save_catalog(&series(), &new)?;
        assert_eq!(r.watched_episodes(ada, id)?, HashSet::from([(1, 2)]));
        Ok(())
    })
    .unwrap();
}

#[test]
fn part_of_a_series_watched_moves_with_it() {
    let mut db = Db::open_in_memory().unwrap();
    db.transaction(|r| {
        let ada = r.create_profile("Ada")?.id;
        let grace = r.create_profile("Grace")?.id;
        let id = r.save_catalog(&series(), &by_number("heist"))?;
        r.mark_episodes(ada, id, &[(3, 1), (3, 2), (4, 1), (5, 6)], true)?;
        r.mark_episodes(ada, id, &[(3, 2)], false)?;
        // The same episode, under both of its numbers.
        r.mark_episodes(grace, id, &[(4, 8)], false)?;
        r.mark_episodes(grace, id, &[(2, 16)], true)?;
        r.save_catalog(&series(), &by_date("heist"))?;
        assert_eq!(
            r.watched_episodes(ada, id)?,
            HashSet::from([(2, 1), (2, 9), (3, 6)])
        );
        assert_eq!(r.watched_episodes(grace, id)?, HashSet::from([(2, 16)]));
        Ok(())
    })
    .unwrap();
}

#[test]
fn everything_kept_by_number_moves() {
    let mut db = Db::open_in_memory().unwrap();
    db.transaction(|r| {
        let ada = r.create_profile("Ada")?.id;
        let id = r.save_catalog(&series(), &by_number("hareketler"))?;
        let file = |name: &str, episode: Number, title: &str| {
            let work = r.add_local_file(Path::new(&format!("/tv/{name}.mkv")), 10)?;
            r.link_work(work.id, &link(id, episode), title)
                .map(|w| w.id)
        };
        // Two that trade places in a chain, one that is no longer listed,
        // and one episode twice.
        let nine = file("a", (9, 2), "Show S09E02 · S09E02 again")?;
        let eight = file("b", (8, 2), "Show S08E02")?;
        let gone = file("c", (9, 16), "Show S09E16")?;
        let spring = file("d", (5, 1), "Show S05E01")?;
        let twice = file("e", (4, 21), "Show S04E21")?;
        r.checkpoint(
            ada,
            nine,
            0,
            &Checkpoint {
                position_ms: 60_000,
                duration_ms: Some(100_000),
                completed: false,
                reason: Reason::Pause,
            },
        )?;
        let rate = |episode, value| Mark {
            key: (TitleKind::Series, TMDB),
            episode,
            what: What::Rating,
            value,
            at_ms: 5,
            name: None,
            year: None,
        };
        for mark in [
            rate(None, 7),
            rate(Some((9, 2)), 9),
            rate(Some((8, 2)), 8),
            rate(Some((4, 1)), 4),
        ] {
            r.set_mark(ada, &mark)?;
        }
        let found = |release: &str| Find {
            release: release.into(),
            quality: String::new(),
            providers: Vec::new(),
            info_hash: None,
            found_ms: 1,
        };
        r.save_find(id, (9, 3), &found("nine"))?;
        r.save_find(id, (9, 16), &found("gone"))?;
        r.want_download(ada, id, (9, 4))?;
        for key in [
            release_key(id, (9, 2)),
            release_key(id, (8, 2)),
            ready_key(id, (9, 2)),
            release_key(id, (9, 16)),
            release_key(id + 1, (9, 2)),
        ] {
            r.notify(ada, &key, "release", "Out", "")?;
        }
        r.enqueue(
            &Job::Lookup {
                catalog: id,
                season: 9,
                number: 4,
            },
            0,
            0,
        )?;
        r.enqueue(&Job::Schedule(id), 0, 0)?;

        r.save_catalog(&series(), &by_date("hareketler"))?;

        let at = |work| r.work_link(work).map(|l| l.and_then(|l| l.episode));
        assert_eq!(at(nine)?, Some((8, 2)));
        assert_eq!(at(eight)?, Some((7, 2)));
        assert_eq!(at(gone)?, None);
        // One of the two is that episode, and the other stays in the library.
        assert_eq!((at(twice)?, at(spring)?), (Some((4, 21)), None));
        let title = |work| r.work(work).map(|w| w.unwrap().title);
        assert_eq!(title(nine)?, "Show S08E02 · S09E02 again");
        assert_eq!(title(eight)?, "Show S07E02");
        assert_eq!(title(gone)?, "Show S09E16");
        assert_eq!(r.progress(ada, nine)?.position_ms, 60_000);
        // Other services know it by the number it had.
        let context = r.work_context(nine)?;
        assert_eq!(context.episode, Some((8, 2)));
        assert_eq!(context.released, Some((9, 2)));

        let mut rated: Vec<_> = r
            .marks(ada)?
            .into_iter()
            .map(|m| (m.episode, m.value, m.at_ms))
            .collect();
        rated.sort_unstable();
        assert_eq!(
            rated,
            [
                (None, 7, 5),
                (Some((4, 1)), 4, 5),
                (Some((7, 2)), 8, 5),
                (Some((8, 2)), 9, 5),
            ]
        );
        let finds = r.finds(id)?;
        assert_eq!(finds.len(), 1);
        assert_eq!(finds[&(8, 3)].release, "nine");
        let wanted: Vec<_> = r.wanted_downloads()?.iter().map(|w| w.episode).collect();
        assert_eq!(wanted, [(8, 4)]);
        let told: HashSet<String> = r
            .notifications(ada, 20)?
            .into_iter()
            .map(|n| n.key)
            .collect();
        assert_eq!(
            told,
            HashSet::from([
                release_key(id, (8, 2)),
                release_key(id, (7, 2)),
                ready_key(id, (8, 2)),
                release_key(id + 1, (9, 2)),
            ])
        );
        let jobs: Vec<_> = r.jobs()?.into_iter().map(|j| j.job).collect();
        assert_eq!(jobs, [Job::Schedule(id)]);
        Ok(())
    })
    .unwrap();
}

#[test]
fn the_space_hears_of_what_moved() {
    let mut db = Db::open_in_memory().unwrap();
    db.transaction(|r| {
        let ada = r.create_profile("Ada")?.id;
        let id = r.save_catalog(&series(), &by_number("heist"))?;
        r.link_sync(ada, "https://sync.example", "Home", 1)?;
        r.finish_review(ada, &HashSet::new())?;
        r.mark_episodes(ada, id, &[(1, 1), (4, 1)], true)?;
        // Sent and answered before the series is numbered otherwise.
        let mut space = std::collections::HashMap::new();
        let mut sent = |r: &Repo| -> Result<()> {
            loop {
                let changes = r.outbox(ada, 10)?;
                if changes.is_empty() {
                    return Ok(());
                }
                let mut answers = Vec::new();
                for change in changes {
                    let revision = space.len() as u64 + change.base + 1;
                    let record = apply(space.get(&change.key), &change, revision)
                        .expect("it is new to the space");
                    assert!(matches!(change.action, Action::Reset { .. }));
                    space.insert(change.key.clone(), record.clone());
                    answers.push((change, Outcome::Applied { record }));
                }
                r.sync_answered(ada, &answers)?;
            }
        };
        sent(r)?;
        r.save_catalog(&series(), &by_date("heist"))?;
        assert_eq!(r.outbox(ada, 10)?.len(), 2, "only what changed");
        sent(r)?;
        let mut watched: Vec<_> = space
            .values()
            .filter(|record| record.watched)
            .map(|record| record.key.clone())
            .collect();
        watched.sort();
        let key = |season, number| torflix_sync_protocol::episode_key(TMDB, season, number);
        assert_eq!(watched, [key(1, 1), key(2, 9)]);
        // Saving it again says nothing.
        r.save_catalog(&series(), &by_date("heist"))?;
        assert!(r.outbox(ada, 10)?.is_empty());
        Ok(())
    })
    .unwrap();
}

/// A mark the space took without its answer arriving is still replaced.
#[test]
fn a_move_wins_over_what_was_sent_and_not_answered() {
    let mut db = Db::open_in_memory().unwrap();
    db.transaction(|r| {
        let ada = r.create_profile("Ada")?.id;
        let id = r.save_catalog(&series(), &by_number("heist"))?;
        r.link_sync(ada, "https://sync.example", "Home", 1)?;
        r.finish_review(ada, &HashSet::new())?;
        r.mark_episodes(ada, id, &[(4, 1)], true)?;
        let sent = r.outbox(ada, 10)?;
        let taken = apply(None, &sent[0], 1).unwrap();
        assert!(taken.watched);
        r.save_catalog(&series(), &by_date("heist"))?;
        let next = r.outbox(ada, 10)?;
        let next = next.iter().find(|c| c.key == taken.key).unwrap();
        assert!(!apply(Some(&taken), next, 2).unwrap().watched);
        Ok(())
    })
    .unwrap();
}

/// What was marked while the first merge waits for the viewer is shared by
/// its new number alone.
#[test]
fn a_move_during_the_first_review_shares_only_what_is_left() {
    let mut db = Db::open_in_memory().unwrap();
    db.transaction(|r| {
        let ada = r.create_profile("Ada")?.id;
        let id = r.save_catalog(&series(), &by_number("heist"))?;
        r.link_sync(ada, "https://sync.example", "Home", 1)?;
        r.mark_episodes(ada, id, &[(4, 1)], true)?;
        r.save_catalog(&series(), &by_date("heist"))?;
        r.finish_review(ada, &HashSet::new())?;
        let keys: HashSet<String> = r.outbox(ada, 10)?.into_iter().map(|c| c.key).collect();
        let key = torflix_sync_protocol::episode_key(TMDB, 2, 9);
        assert_eq!(keys, HashSet::from([key]));
        Ok(())
    })
    .unwrap();
}
