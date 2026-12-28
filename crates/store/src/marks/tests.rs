use std::path::Path;

use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId, ids};
use torflix_core::policy::taste::Verdict;
use torflix_core::policy::watch::{Checkpoint, Reason};

use super::*;
use crate::{CatalogLink, Db, TitleRef};

const DAY_MS: i64 = 86_400_000;

fn catalog(kind: TitleKind, name: &str, tmdb: u64) -> CatalogTitle {
    CatalogTitle {
        kind,
        name: name.into(),
        original_name: None,
        year: Some(2020),
        original_language: None,
        overview: String::new(),
        runtime: None,
        status: String::new(),
        genres: Vec::new(),
        poster: None,
        ids: vec![ExternalId::new(ids::tmdb(kind), tmdb.to_string())],
        releases: Vec::new(),
        credits: Vec::new(),
        seasons: vec![1],
        network: None,
        timezone: None,
        videos: None,
    }
}

fn episodes(count: u32) -> Vec<CatalogEpisode> {
    (1..=count)
        .map(|number| CatalogEpisode {
            season: 1,
            number: Some(number),
            name: String::new(),
            date: Some("2020-01-01".into()),
            stamp_ms: None,
            special: false,
            providers: Vec::new(),
            conflict: None,
            released: None,
        })
        .collect()
}

fn rating(key: Key, episode: Option<Number>, value: u32, at_ms: i64) -> Mark {
    Mark {
        key,
        episode,
        what: What::Rating,
        value,
        at_ms,
        name: Some("Title".into()),
        year: Some(2020),
    }
}

fn seen(key: Key, value: u32, at_ms: i64) -> Mark {
    Mark {
        what: What::Seen,
        ..rating(key, None, value, at_ms)
    }
}

fn in_db<T>(f: impl FnOnce(&Repo) -> Result<T>) -> T {
    Db::open_in_memory().unwrap().transaction(f).unwrap()
}

fn of(history: &[Watched], key: Key) -> &Watched {
    history.iter().find(|t| t.key == key).expect("in history")
}

const DARK: Key = (TitleKind::Series, 70523);
const FILM: Key = (TitleKind::Movie, 603);

/// Everything counts, whatever it came from, and each title once.
#[test]
fn the_history_is_everything_watched_rated_liked_and_followed() {
    in_db(|r| {
        let ada = r.create_profile("Ada")?.id;
        let now = now_ms();
        // Twenty films finished elsewhere: none is left out.
        let elsewhere: Vec<Mark> = (1..=20)
            .map(|id| seen((TitleKind::Movie, id), 1, now - DAY_MS * id as i64))
            .collect();
        assert_eq!(r.import_marks(ada, &elsewhere)?, 20);
        // One film finished here, one left part way through.
        for (tmdb, position, completed) in [(603, 6_000_000, true), (604, 2_000_000, false)] {
            let id = r.save_catalog(&catalog(TitleKind::Movie, "Played", tmdb), &[])?;
            let work = r.add_local_file(Path::new(&format!("/c/{tmdb}.mkv")), 1)?;
            r.link_work(work.id, &CatalogLink { id, episode: None }, "Played")?;
            let revision = r.start_playback(ada, work.id)?.revision;
            let checkpoint = Checkpoint {
                position_ms: position,
                duration_ms: Some(6_000_000),
                completed,
                reason: Reason::Stopped,
            };
            r.checkpoint(ada, work.id, revision, &checkpoint)?;
        }
        // A series marked on its page and rated by its episodes.
        let dark = r.save_catalog(&catalog(TitleKind::Series, "Dark", DARK.1), &episodes(3))?;
        r.mark_episodes(ada, dark, &[(1, 1), (1, 2)], true)?;
        r.set_mark(ada, &rating(DARK, Some((1, 1)), 7, now))?;
        r.set_mark(ada, &rating(DARK, Some((1, 2)), 10, now))?;
        // One only followed, one liked and one turned down.
        let followed = r.save_catalog(&catalog(TitleKind::Series, "New", 9), &episodes(1))?;
        r.follow(ada, followed)?;
        let title = |id, name: &str| TitleRef::of_catalog(&catalog(TitleKind::Movie, name, id));
        r.set_feedback(ada, &title(30, "Liked").unwrap(), Some(true), None)?;
        r.set_feedback(ada, &title(31, "No").unwrap(), None, Some(true))?;

        let history = r.history(ada, now)?;
        assert_eq!(history.len(), 20 + 2 + 1 + 1 + 2);
        let verdict = |key| of(&history, key).verdict(now);
        assert_eq!(verdict(FILM), Some(Verdict::Watched(None)));
        assert_eq!(verdict((TitleKind::Movie, 604)), None, "still watching");
        let show = of(&history, DARK);
        assert_eq!((show.episodes, show.caught_up), (2, false));
        assert_eq!(show.rating, Some(8.5), "the mean of its episodes");
        assert_eq!(
            verdict((TitleKind::Series, 9)),
            Some(Verdict::Watched(None))
        );
        assert_eq!(
            verdict((TitleKind::Movie, 30)),
            Some(Verdict::Watched(Some(9.)))
        );
        assert_eq!(verdict((TitleKind::Movie, 31)), Some(Verdict::Against));

        // A rating of the series itself comes before its episodes'.
        r.set_mark(ada, &rating(DARK, None, 4, now))?;
        r.mark_episodes(ada, dark, &[(1, 3)], true)?;
        let history = r.history(ada, now)?;
        let show = of(&history, DARK);
        assert_eq!((show.rating, show.caught_up), (Some(4.), true));
        // Another profile has a history of its own.
        let bo = r.create_profile("Bo")?.id;
        assert!(r.history(bo, now)?.is_empty());
        Ok(())
    });
}

#[test]
fn stopping_a_series_stands_until_it_is_watched_again() {
    in_db(|r| {
        let ada = r.create_profile("Ada")?.id;
        let dark = r.save_catalog(&catalog(TitleKind::Series, "Dark", DARK.1), &episodes(9))?;
        r.mark_episodes(ada, dark, &[(1, 1), (1, 2), (1, 3), (1, 4)], true)?;
        let stopped = Mark {
            what: What::Stopped,
            ..rating(DARK, None, 1, now_ms() + 1_000)
        };
        r.set_mark(ada, &stopped)?;
        let abandoned = |now| -> Result<bool> { Ok(r.history(ada, now)?[0].abandoned(now)) };
        assert!(abandoned(now_ms())?);
        // Saying how it was is not watching it.
        r.set_mark(ada, &rating(DARK, None, 3, now_ms() + 1_500))?;
        assert!(abandoned(now_ms())?);
        r.mark_episodes(ada, dark, &[(1, 5)], true)?;
        r.tx.execute(
            "UPDATE episode_marks SET marked_ms = ?1 WHERE number = 5",
            [now_ms() + 2_000],
        )?;
        assert!(!abandoned(now_ms())?);
        Ok(())
    });
}

fn linked(r: &Repo) -> Result<ProfileId> {
    let ada = r.create_profile("Ada")?.id;
    r.link_sync(ada, "https://sync.example", "Home", 1)?;
    Ok(ada)
}

/// A new computer has the space's records, and not one title saved.
#[test]
fn what_was_watched_on_another_device_counts_before_its_title_is_saved() {
    in_db(|r| {
        let ada = linked(r)?;
        let record = |key: String, position_ms, watched| protocol::Record {
            key,
            revision: 1,
            generation: 0,
            position_ms,
            duration_ms: Some(1_000),
            watched,
            activity_ms: 5_000,
        };
        let state = protocol::State {
            revision: 1,
            records: vec![
                record(protocol::movie_key(603), 0, true),
                record(protocol::movie_key(604), 500, false),
                record(protocol::episode_key(DARK.1, 1, 1), 0, true),
                record(protocol::episode_key(DARK.1, 1, 2), 0, true),
                record(protocol::movie_key(605), 0, false),
            ],
        };
        r.sync_merge(ada, &state, None)?;
        assert!(r.history(ada, 6_000)?.is_empty(), "not agreed to yet");
        r.finish_review(ada, &HashSet::new())?;
        r.save_suggestions(
            "popular",
            &[TitleRef::of_catalog(&catalog(FILM.0, "Known", 603)).unwrap()],
        )?;
        let history = r.history(ada, 6_000)?;
        assert_eq!(history.len(), 3);
        let film = of(&history, FILM);
        assert!(film.finished);
        assert_eq!((film.name.as_str(), film.last_ms), ("Known", Some(5_000)));
        assert_eq!(of(&history, (TitleKind::Movie, 604)).part, 0.5);
        assert_eq!(of(&history, DARK).episodes, 2);

        // Once a title is saved, an episode only begun there still counts.
        let begun = (TitleKind::Series, 9);
        r.save_catalog(&catalog(begun.0, "Begun", begun.1), &episodes(3))?;
        let state = protocol::State {
            revision: 2,
            records: vec![record(protocol::episode_key(begun.1, 1, 1), 500, false)],
        };
        r.sync_merge(ada, &state, None)?;
        let history = r.history(ada, 6_000)?;
        let title = of(&history, begun);
        assert_eq!(
            (title.episodes, title.part, title.last_ms),
            (0, 1., Some(5_000))
        );
        Ok(())
    });
}

#[test]
fn a_series_stopped_elsewhere_is_no_longer_followed_unless_watched_since() {
    in_db(|r| {
        let ada = linked(r)?;
        r.finish_review(ada, &HashSet::new())?;
        let (now, other) = (now_ms(), (TitleKind::Series, 9));
        for key in [DARK, other] {
            let id = r.save_catalog(&catalog(key.0, "Series", key.1), &episodes(3))?;
            r.follow(ada, id)?;
            r.mark_episodes(ada, id, &[(1, 1)], true)?;
        }
        let stop = |key: Key, at_ms| protocol::Mark {
            key: format!("tmdb:tv:{}", key.1),
            what: protocol::STOPPED.into(),
            value: 1,
            at_ms,
            changed_ms: at_ms,
        };
        let marks = protocol::Marks {
            marks: vec![stop(DARK, now + 60_000), stop(other, now - 60_000)],
            revision: 2,
            full: false,
        };
        assert!(r.receive_marks(ada, &marks)?);
        let history = r.history(ada, now)?;
        let left = |key| (of(&history, key).stopped, of(&history, key).following);
        assert_eq!(left(DARK), (true, false));
        assert_eq!(left(other), (false, true));
        Ok(())
    });
}

/// One bad mark must not keep the others from arriving.
#[test]
fn an_unsound_mark_is_passed_over() {
    in_db(|r| {
        let ada = linked(r)?;
        let mark = |tmdb: u64, changed_ms| protocol::Mark {
            key: format!("tmdb:movie:{tmdb}"),
            what: protocol::RATING.into(),
            value: 8,
            at_ms: 1,
            changed_ms,
        };
        let marks = protocol::Marks {
            marks: vec![
                mark(0, 1),
                mark(u64::MAX, 1),
                mark(5, i64::MAX),
                mark(603, 1),
            ],
            revision: 4,
            full: false,
        };
        assert!(r.receive_marks(ada, &marks)?);
        assert_eq!(r.marks(ada)?.len(), 1);
        assert_eq!(r.marks_revision(ada)?, 4);
        Ok(())
    });
}

#[test]
fn an_import_adds_to_what_is_there_and_twice_is_once() {
    in_db(|r| {
        let ada = r.create_profile("Ada")?.id;
        r.set_mark(ada, &rating(FILM, None, 9, 5_000))?;
        r.set_mark(ada, &seen(DARK, 10, 5_000))?;
        let file = [
            // Rated there before it was rated here.
            rating(FILM, None, 3, 4_000),
            // Watched further here, and later there.
            seen(DARK, 4, 6_000),
            rating(DARK, None, 8, 1_000),
        ];
        assert_eq!(r.import_marks(ada, &file)?, 2);
        assert_eq!(r.import_marks(ada, &file)?, 0, "the same file again");
        let marks = r.marks(ada)?;
        let value = |key, what| {
            let found = marks.iter().find(|m| m.key == key && m.what == what);
            found.map(|m| (m.value, m.at_ms))
        };
        assert_eq!(value(FILM, What::Rating), Some((9, 5_000)));
        assert_eq!(value(DARK, What::Seen), Some((10, 6_000)));
        assert_eq!(value(DARK, What::Rating), Some((8, 1_000)));
        // Taking a rating back leaves none, and one from a file may return.
        r.set_mark(ada, &rating(FILM, None, 0, 7_000))?;
        assert!(r.marks(ada)?.iter().all(|m| m.key != FILM));
        Ok(())
    });
}

/// A word never overwrites a rating, and neither "not now" nor "hide" says
/// anything against a title.
#[test]
fn what_is_put_off_or_hidden_is_not_disliked() {
    in_db(|r| {
        let ada = r.create_profile("Ada")?.id;
        let now = now_ms();
        let say = |key: Key, what, value| Mark {
            what,
            ..rating(key, None, value, now)
        };
        let of_tv = |id| (TitleKind::Series, id);
        r.set_mark(ada, &rating(DARK, None, 7, now))?;
        r.set_mark(ada, &say(DARK, What::Opinion, Opinion::Loved.value()))?;
        r.set_mark(ada, &say(of_tv(1), What::Later, 30))?;
        r.set_mark(ada, &say(of_tv(2), What::Hidden, 1))?;
        r.set_mark(
            ada,
            &say(of_tv(3), What::Opinion, Opinion::Disliked.value()),
        )?;
        let history = r.history(ada, now)?;
        assert_eq!(of(&history, DARK).rating, Some(7.));
        assert_eq!(of(&history, of_tv(3)).opinion, Some(Opinion::Disliked));
        assert!(history.iter().all(|t| ![1, 2].contains(&t.key.1)));
        let away = |days: i64| r.suppressed(ada, now + days * DAY_MS);
        assert_eq!(away(29)?, HashSet::from([of_tv(1), of_tv(2)]));
        assert_eq!(away(31)?, HashSet::from([of_tv(2)]), "only for a while");
        r.set_mark(ada, &say(of_tv(2), What::Hidden, 0))?;
        assert!(away(31)?.is_empty(), "it can be brought back");
        Ok(())
    });
}

/// The newer kinds are shared as the others are, and what was forgotten here
/// is forgotten on the other device too. What stays on the device does.
#[test]
fn all_that_was_said_can_be_saved_shared_and_forgotten() {
    in_db(|r| {
        let ada = linked(r)?;
        r.finish_review(ada, &HashSet::new())?;
        let bo = r.create_profile("Bo")?.id;
        let now = now_ms();
        for (what, value) in [
            (What::Rating, 9),
            (What::Opinion, 4),
            (What::Hidden, 1),
            (What::Later, 30),
        ] {
            for profile in [ada, bo] {
                let mark = Mark {
                    what,
                    ..rating(DARK, None, value, now)
                };
                r.set_mark(profile, &mark)?;
            }
        }
        let sent = r.unsent_marks(ada, 100)?;
        assert_eq!(sent.len(), 4);
        r.marks_sent(ada, &sent)?;
        let side = |method: &str| crate::Side {
            method: method.into(),
            titles: Vec::new(),
        };
        r.save_comparison(
            ada,
            &crate::Comparison {
                at_ms: now,
                left: side("a"),
                right: side("b"),
                vote: crate::Vote::Both,
            },
        )?;
        r.expose(ada, &[FILM], now - DAY_MS)?;
        r.expose(ada, &[FILM], now)?;
        assert_eq!(r.exposures(ada, now)?, HashMap::from([(FILM, 1)]));

        let saved = r.export_taste(ada)?;
        assert_eq!(saved["said"].as_array().unwrap().len(), 4);
        assert_eq!(saved["comparisons"][0]["vote"], "both");
        assert_eq!(saved["shown_unopened"][0]["title"]["tmdb"], 603);

        r.forget_taste(ada)?;
        assert!(r.history(ada, now)?.is_empty());
        assert!(r.suppressed(ada, now)?.is_empty());
        assert!(r.comparisons(ada)?.is_empty() && r.exposures(ada, now)?.is_empty());
        let taken_back = r.unsent_marks(ada, 100)?;
        assert_eq!(taken_back.len(), 4);
        assert!(taken_back.iter().all(|m| m.value == 0));
        assert_eq!(r.marks(bo)?.len(), 4, "another profile keeps its own");
        // The other device, where they were still so.
        let marks = protocol::Marks {
            marks: taken_back,
            revision: 9,
            full: false,
        };
        r.receive_marks(bo, &marks)?;
        assert!(r.history(bo, now)?.is_empty());
        Ok(())
    });
}

/// What was played to its end here lately is asked about until it is rated:
/// a movie once, and a series at the end of a season.
#[test]
fn a_rating_is_asked_of_what_was_finished_here() {
    let mut db = Db::open_in_memory().unwrap();
    db.transaction(|r| {
        let (ada, bo) = (r.create_profile("Ada")?.id, r.create_profile("Bo")?.id);
        let film = r.save_catalog(&catalog(TitleKind::Movie, "Film", 603), &[])?;
        let mut listed = episodes(3);
        listed[2].season = 2;
        listed[2].number = Some(1);
        let show = r.save_catalog(&catalog(TitleKind::Series, "Dark", 70523), &listed)?;
        let work = |name: &str, id, episode| {
            let path = std::env::temp_dir().join(name);
            let work = r.add_local_file(&path, 1)?.id;
            r.link_work(work, &CatalogLink { id, episode }, name)?;
            anyhow::Ok(work)
        };
        let reel = work("Film", film, None)?;
        let parts = [
            work("Dark 1", show, Some((1, 1)))?,
            work("Dark 2", show, Some((1, 2)))?,
            work("Dark 3", show, Some((2, 1)))?,
        ];
        let unmatched = r.add_local_file(&std::env::temp_dir().join("Clip"), 1)?.id;
        let play = |who, work, completed| {
            let seen = Checkpoint {
                position_ms: 0,
                duration_ms: Some(1000),
                completed,
                reason: match completed {
                    true => Reason::Completed,
                    false => Reason::Stopped,
                },
            };
            r.checkpoint(who, work, r.progress(who, work)?.revision, &seen)
        };
        let now = now_ms();
        let asked = |who| -> Result<Vec<(CatalogId, Option<u32>)>> {
            let unrated = r.unrated(who, now)?;
            Ok(unrated.iter().map(|of| (of.catalog, of.season)).collect())
        };

        // Marks, a history brought in and a play that stopped early do not
        // count, nor does what is matched to nothing.
        r.mark(ada, reel, true)?;
        r.mark_episodes(ada, show, &[(1, 1), (1, 2), (2, 1)], true)?;
        r.import_marks(ada, &[seen(FILM, 1, now), seen(DARK, 3, now)])?;
        play(ada, reel, false)?;
        play(ada, unmatched, true)?;
        assert_eq!(asked(ada)?, []);

        play(ada, reel, true)?;
        assert_eq!(asked(ada)?, [(film, None)]);
        play(ada, parts[0], true)?;
        assert_eq!(asked(ada)?, [(film, None)], "the season goes on");
        play(ada, parts[1], true)?;
        assert_eq!(asked(ada)?, [(show, Some(1)), (film, None)], "last first");
        assert_eq!(asked(bo)?, [], "another profile");
        let later = |days: i64| Ok::<_, anyhow::Error>(r.unrated(ada, now + days * DAY_MS)?.len());
        assert_eq!((later(29)?, later(31)?), (2, 0), "not for ever");
        r.mark(ada, reel, false)?;
        assert_eq!(asked(ada)?, [(show, Some(1))], "not watched after all");
        r.mark(ada, reel, true)?;

        // A no is for good for the movie, and until a later season ends for
        // the series.
        let decline = |id, season| -> Result<()> {
            r.decline_rating(ada, id, season)?;
            // What is finished next is later by the clock too.
            std::thread::sleep(std::time::Duration::from_millis(5));
            Ok(())
        };
        decline(film, None)?;
        decline(show, Some(1))?;
        play(ada, reel, true)?;
        play(ada, parts[1], true)?;
        assert_eq!(asked(ada)?, [], "they were watched again");
        play(ada, parts[2], true)?;
        assert_eq!(asked(ada)?, [(show, Some(2))]);
        // Asked after the first season's end, watched again since, the no
        // is for the second's too: it was there to be answered.
        play(ada, parts[1], true)?;
        decline(show, Some(1))?;
        assert_eq!(asked(ada)?, []);

        // A rating answers, from wherever it came, and stays an answer once
        // it is taken back. An episode's is not the series'. A word said of
        // the title answers for as long as it stands.
        play(bo, reel, true)?;
        play(bo, parts[1], true)?;
        r.set_mark(bo, &rating(DARK, Some((1, 2)), 7, now))?;
        assert_eq!(asked(bo)?, [(show, Some(1)), (film, None)]);
        r.import_marks(bo, &[rating(DARK, None, 7, now)])?;
        assert_eq!(asked(bo)?, [(film, None)]);
        r.set_mark(bo, &rating(DARK, None, 0, now))?;
        assert_eq!(asked(bo)?, [(film, None)]);
        let word = |value| Mark {
            what: What::Opinion,
            ..rating(FILM, None, value, now)
        };
        r.set_mark(bo, &word(Opinion::Liked.value()))?;
        assert_eq!(asked(bo)?, []);
        r.set_mark(bo, &word(0))?;
        assert_eq!(asked(bo)?, [(film, None)]);
        Ok(())
    })
    .unwrap();
}

/// The history is kept between readings, and never when something in it
/// changed, was rolled back, or aired since.
#[test]
fn a_history_read_before_is_the_history_now() {
    const DAY: i64 = 86_400_000;
    let mut db = Db::open_in_memory().unwrap();
    let film = (TitleKind::Movie, 603);
    let (ada, grace, now) = db
        .transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let grace = r.create_profile("Grace")?.id;
            r.set_mark(ada, &rating(film, None, 7, 1_000))?;
            Ok((ada, grace, crate::now_ms()))
        })
        .unwrap();
    let given = |db: &mut Db, of, now| {
        let history = db.transaction(|r| r.history(of, now)).unwrap();
        history.first().and_then(|t| t.rating)
    };
    assert_eq!(given(&mut db, ada, now), Some(7.));
    assert_eq!(given(&mut db, ada, now), Some(7.));
    assert_eq!(given(&mut db, grace, now), None, "each has their own");
    assert_eq!(given(&mut db, ada, now), Some(7.));

    // Read where it is changed, and then rolled back.
    let undone = db.transaction(|r| {
        r.set_mark(ada, &rating(film, None, 2, 2_000))?;
        assert_eq!(r.history(ada, now)?[0].rating, Some(2.));
        assert_eq!(r.history(ada, now)?[0].rating, Some(2.));
        anyhow::bail!("not after all") as Result<()>
    });
    assert!(undone.is_err());
    assert_eq!(given(&mut db, ada, now), Some(7.));

    db.transaction(|r| r.set_mark(ada, &rating(film, None, 9, 3_000)))
        .unwrap();
    assert_eq!(given(&mut db, ada, now), Some(9.));

    // Nothing is saved, and an episode airs.
    let show = db
        .transaction(|r| {
            let id = r.save_catalog(&catalog(TitleKind::Series, "Coastline", 100), &episodes(2))?;
            r.follow(ada, id)?;
            r.mark_episodes(ada, id, &[(1, 1), (1, 2)], true)?;
            Ok(id)
        })
        .unwrap();
    let aired = |db: &mut Db, now| {
        let history = db.transaction(|r| r.history(ada, now)).unwrap();
        of(&history, (TitleKind::Series, 100)).aired
    };
    assert!(show > 0);
    let long_ago = -100_000 * DAY;
    assert_eq!(aired(&mut db, long_ago), None);
    assert_eq!(aired(&mut db, now), Some(2));
    assert_eq!(aired(&mut db, long_ago), None);
}
