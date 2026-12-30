use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId};
use torflix_core::settings::SubtitleMode;

use super::*;
use crate::Db;

const DARK: Key = (TitleKind::Series, 70523);
const FILM: Key = (TitleKind::Movie, 603);

fn title(key: Key, name: &str) -> CatalogTitle {
    CatalogTitle {
        kind: key.0,
        name: name.into(),
        original_name: None,
        year: Some(2017),
        original_language: None,
        overview: String::new(),
        runtime: None,
        status: String::new(),
        genres: Vec::new(),
        poster: Some("/p.jpg".into()),
        ids: vec![ExternalId::new(ids::tmdb(key.0), key.1.to_string())],
        releases: Vec::new(),
        credits: Vec::new(),
        seasons: vec![1],
        network: None,
        timezone: None,
        videos: None,
    }
}

fn save(r: &Repo, key: Key, name: &str) -> Result<CatalogId> {
    let episode = |number| CatalogEpisode {
        season: 1,
        number: Some(number),
        name: String::new(),
        date: Some("2017-12-01".into()),
        stamp_ms: None,
        special: false,
        providers: Vec::new(),
        conflict: None,
        released: None,
    };
    let episodes = match key.0 {
        TitleKind::Series => vec![episode(1), episode(2)],
        TitleKind::Movie => Vec::new(),
    };
    r.save_catalog(&title(key, name), &episodes)
}

/// A device in the space, past its first merge.
fn device() -> (Db, ProfileId) {
    let mut db = Db::open_in_memory().unwrap();
    let ada = db
        .transaction(|r| {
            let ada = {
                r.create_profile("Ada")?;
                // The same number on both devices, for the tests' ease.
                r.tx.execute("UPDATE profiles SET id = 1", [])?;
                ProfileId(1)
            };
            r.link_sync(ada, "https://sync.example", "Home", 1)?;
            r.finish_review(ada, &HashSet::new())?;
            Ok(ada)
        })
        .unwrap();
    (db, ada)
}

/// Bring one device's marks to the other, as the space would.
fn carry(from: &mut (Db, ProfileId), to: &mut (Db, ProfileId)) {
    let who = from.1;
    let marks = from
        .0
        .transaction(|r| {
            let marks = r.unsent_marks(who, 200)?;
            r.marks_sent(who, &marks)?;
            Ok(marks)
        })
        .unwrap();
    let marks = protocol::Marks {
        marks,
        revision: 1,
        full: false,
    };
    let who = to.1;
    to.0.transaction(|r| {
        r.receive_marks(who, &marks)?;
        r.sync_settle(who)
    })
    .unwrap();
}

#[test]
fn lists_wait_for_their_titles_and_then_follow_every_change() {
    let (mut pc, mut mac) = (device(), device());
    let ada = pc.1;
    let (show, film) =
        pc.0.transaction(|r| {
            let show = save(r, DARK, "Dark")?;
            let film = TitleRef::of_catalog(&title(FILM, "Film")).unwrap();
            r.follow(ada, show)?;
            r.set_follow(ada, show, Some(true), false)?;
            r.set_watchlist(ada, &film, true)?;
            r.set_feedback(ada, &film, Some(true), None)?;
            Ok((show, film))
        })
        .unwrap();
    let put = |db: &mut Db| {
        db.transaction(|r| {
            let of = r.feedback(ada)?;
            Ok(of.first().map(|f| (f.watchlist, f.favorite)))
        })
        .unwrap()
    };
    let there = put(&mut pc.0).unwrap();
    carry(&mut pc, &mut mac);
    mac.0
        .transaction(|r| {
            assert!(r.follows(ada)?.is_empty() && r.feedback(ada)?.is_empty());
            let wanted: HashSet<Key> = r.titles_wanted(ada)?.into_iter().collect();
            assert_eq!(wanted, HashSet::from([DARK, FILM]));
            assert!(r.marks(ada)?.is_empty(), "lists are not taste");
            save(r, DARK, "Dark")?;
            save(r, FILM, "Film")?;
            assert!(r.sync_settle(ada)?);
            assert!(!r.sync_settle(ada)?, "nothing is left to do");
            assert!(r.titles_wanted(ada)?.is_empty());
            let follow = &r.follows(ada)?[0];
            // What to prepare is each device's own.
            assert_eq!((follow.notify, follow.prepare), (false, None));
            assert_eq!(r.unsent_marks(ada, 9)?.len(), 0, "nothing goes back");
            Ok(())
        })
        .unwrap();
    assert_eq!(put(&mut mac.0), Some(there), "put there at the same time");

    // Taken back on the other device.
    mac.0
        .transaction(|r| {
            let id = r.follows(ada)?[0].catalog;
            r.unfollow(ada, id)?;
            r.set_watchlist(ada, &film, false)
        })
        .unwrap();
    carry(&mut mac, &mut pc);
    let left = put(&mut pc.0).unwrap();
    assert_eq!(left, (None, true), "still a favorite");
    pc.0.transaction(|r| {
        assert!(r.follow_of(ada, show)?.is_none());
        // Forgetting what was said takes favorites, not what is followed.
        r.follow(ada, show)?;
        r.forget_taste(ada)?;
        Ok(())
    })
    .unwrap();
    carry(&mut pc, &mut mac);
    assert_eq!(put(&mut mac.0), None);
    let follows = mac.0.transaction(|r| r.follows(ada)).unwrap();
    assert!(follows.len() == 1 && follows[0].notify);
}

/// Stopped, then followed again on one device: the other hears both at once.
#[test]
fn a_series_followed_again_after_it_was_stopped_stays_followed() {
    let (mut pc, mut mac) = (device(), device());
    let ada = pc.1;
    let stop = Mark {
        key: DARK,
        episode: None,
        what: What::Stopped,
        value: 1,
        at_ms: now_ms() + 1_000,
        name: None,
        year: None,
    };
    for device in [&mut pc, &mut mac] {
        let follow = |r: &Repo| {
            let id = save(r, DARK, "Dark")?;
            r.follow(ada, id)
        };
        device.0.transaction(follow).unwrap();
    }
    pc.0.transaction(|r| {
        let id = r.follows(ada)?[0].catalog;
        r.write_mark(ada, &stop, now_ms())?;
        r.unfollow(ada, id)?;
        std::thread::sleep(std::time::Duration::from_millis(5));
        r.follow(ada, id)
    })
    .unwrap();
    carry(&mut pc, &mut mac);
    let follows = mac.0.transaction(|r| r.follows(ada)).unwrap();
    assert_eq!(follows.len(), 1);
}

/// A device from before follows were shared says only that a series was
/// stopped. That holds for a follow whose title is still to be looked up.
#[test]
fn a_stop_reaches_a_follow_that_waits_for_its_title() {
    // Whichever of the two arrives first.
    for order in [[0, 1], [1, 0]] {
        stopped_after_followed(order);
    }
}

fn stopped_after_followed(order: [usize; 2]) {
    let (mut db, ada) = device();
    let mark = |what: &str, changed_ms| protocol::Mark {
        key: format!("tmdb:tv:{}", DARK.1),
        what: what.into(),
        value: 1,
        at_ms: changed_ms,
        changed_ms,
    };
    db.transaction(|r| {
        let sent = [mark(protocol::FOLLOW, 5), mark(protocol::STOPPED, 6)];
        for which in order {
            let marks = protocol::Marks {
                marks: vec![sent[which].clone()],
                revision: 1,
                full: false,
            };
            r.receive_marks(ada, &marks)?;
        }
        save(r, DARK, "Dark")?;
        r.sync_settle(ada)?;
        assert!(r.follows(ada)?.is_empty());
        Ok(())
    })
    .unwrap();
}

/// The window may not have heard yet what another device changed.
#[test]
fn a_changed_setting_leaves_the_others_as_they_came() {
    let (mut db, ada) = device();
    db.transaction(|r| {
        let before = r.profile_settings(ada)?;
        let arrived = protocol::Settings {
            settings: vec![protocol::Setting {
                name: "understood".into(),
                value: r#"["tr"]"#.into(),
                changed_ms: 5,
            }],
        };
        r.receive_settings(ada, &arrived)?;
        let after = ProfileSettings {
            volume: 40,
            ..before.clone()
        };
        r.change_profile_settings(ada, &before, &after)?;
        let saved = r.profile_settings(ada)?;
        assert_eq!((saved.understood[0].as_str(), saved.volume), ("tr", 40));
        assert!(r.unsent_settings(ada)?.is_empty());
        Ok(())
    })
    .unwrap();
}

#[test]
fn what_was_begun_elsewhere_is_known_once_its_title_is_saved() {
    let (mut db, ada) = device();
    let record = |key: String, position_ms, watched, activity_ms| protocol::Record {
        key,
        revision: 1,
        generation: 0,
        position_ms,
        duration_ms: Some(6_000_000),
        watched,
        activity_ms,
    };
    let state = protocol::State {
        revision: 1,
        records: vec![
            record(protocol::movie_key(FILM.1), 2_220_000, false, 5),
            record(protocol::movie_key(604), 0, true, 9),
            record(protocol::episode_key(DARK.1, 1, 1), 0, true, 6),
            record(protocol::episode_key(DARK.1, 1, 2), 60_000, false, 7),
        ],
    };
    db.transaction(|r| {
        // On the watchlist until it was finished on the other device.
        for (id, put) in [(604, 8), (605, 8)] {
            let kept = TitleRef::of_catalog(&title((TitleKind::Movie, id), "Kept")).unwrap();
            r.put_watchlist(ada, &kept, Some(put))?;
        }
        r.sync_merge(ada, &state, None)?;
        let kept = r
            .feedback(ada)?
            .into_iter()
            .filter(|f| f.watchlist.is_some());
        assert_eq!(kept.map(|f| f.title.tmdb_id).collect::<Vec<_>>(), [605]);
        // A finished film has no place on Home to fill.
        assert_eq!(r.titles_wanted(ada)?, [DARK, FILM]);
        assert!(r.begun_elsewhere(ada, 9)?.is_empty());
        let show = save(r, DARK, "Dark")?;
        save(r, FILM, "Film")?;
        r.sync_settle(ada)?;
        assert!(r.titles_wanted(ada)?.is_empty());
        assert!(r.watched_episodes(ada, show)?.contains(&(1, 1)));
        let begun = r.begun_elsewhere(ada, 9)?;
        let at: Vec<_> = begun
            .iter()
            .map(|(link, title, p)| (title.name.as_str(), link.episode, p.position_ms))
            .collect();
        assert_eq!(
            at,
            [("Dark", Some((1, 2)), 60_000), ("Film", None, 2_220_000)]
        );
        // With a source here it is among what is watched here.
        let work = r.add_local_file(std::path::Path::new("/Film.mkv"), 1)?;
        let film = &begun[1].0;
        r.link_work(work.id, film, "Film")?;
        assert_eq!(r.progress(ada, work.id)?.position_ms, 2_220_000);
        assert_eq!(r.begun_elsewhere(ada, 9)?.len(), 1);
        Ok(())
    })
    .unwrap();
}

#[test]
fn the_setting_changed_last_stands_and_the_devices_own_stay() {
    let (mut db, ada) = device();
    db.transaction(|r| {
        assert!(r.unsent_settings(ada)?.is_empty(), "nothing was chosen");
        // Chosen before changes were noted.
        let chosen = ProfileSettings {
            subtitles: SubtitleMode::Always,
            volume: 30,
            ..Default::default()
        };
        r.write_profile_settings(ada, &chosen)?;
        let unsent = r.unsent_settings(ada)?;
        assert_eq!(unsent.len(), 1, "{unsent:?}");
        assert_eq!(
            (unsent[0].name.as_str(), unsent[0].changed_ms),
            ("subtitles", 0)
        );

        let setting = |name: &str, value: &str, changed_ms| protocol::Setting {
            name: name.into(),
            value: value.into(),
            changed_ms,
        };
        let space = |settings| protocol::Settings { settings };
        let later = now_ms() + 60_000;
        assert!(r.receive_settings(
            ada,
            &space(vec![
                setting("understood", r#"["en","tr"]"#, 5),
                setting("subtitles", "\"off\"", 0),
                // Not shared, not known, not sound.
                setting("volume", "80", later),
                setting("mood", "1", later),
                setting("explore", "\"by_moonlight\"", later),
                setting("region", "\"TR\"", later),
            ])
        )?);
        let now = r.profile_settings(ada)?;
        assert_eq!(now.understood, ["en", "tr"]);
        assert_eq!(now.subtitles, SubtitleMode::Off, "the space's of two alike");
        assert_eq!((now.volume, now.explore), (30, chosen.explore));
        assert!(r.unsent_settings(ada)?.is_empty());

        // Changed here after a clock that runs ahead: it still counts.
        let mine = ProfileSettings {
            region: Some("DE".into()),
            ..now
        };
        r.save_profile_settings(ada, &mine)?;
        let unsent = r.unsent_settings(ada)?;
        assert_eq!((unsent.len(), unsent[0].changed_ms), (1, later + 1));
        assert_eq!(r.sync_link(ada)?.unwrap().settings, 1);
        assert!(!r.receive_settings(ada, &space(vec![setting("region", "\"TR\"", later)]))?);
        assert_eq!(r.profile_settings(ada)?, mine);
        assert!(!r.receive_settings(ada, &space(unsent))?);
        assert!(r.unsent_settings(ada)?.is_empty());
        // Another space has none of them.
        r.unlink_sync(ada)?;
        r.link_sync(ada, "https://sync.example", "New", 1)?;
        r.finish_review(ada, &HashSet::new())?;
        assert_eq!(r.unsent_settings(ada)?.len(), 3);
        Ok(())
    })
    .unwrap();
}
