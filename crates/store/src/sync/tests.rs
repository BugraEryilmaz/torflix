use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId, TitleKind, ids};
use torflix_core::policy::watch::{Checkpoint, Reason};
use torflix_sync_protocol::apply;

use super::*;
use crate::Db;
use crate::catalog::CatalogId;
use crate::repo::Applied;

/// A space in memory, with the server's rules.
#[derive(Default)]
struct Space {
    revision: u64,
    records: BTreeMap<String, Record>,
}

impl Space {
    fn send(&mut self, changes: Vec<Change>) -> Vec<(Change, Outcome)> {
        changes
            .into_iter()
            .map(|change| {
                let current = self.records.get(&change.key);
                let outcome = match apply(current, &change, self.revision + 1) {
                    Some(record) => {
                        self.revision += 1;
                        self.records.insert(record.key.clone(), record.clone());
                        Outcome::Applied { record }
                    }
                    None => Outcome::Stale {
                        record: current.cloned().expect("only a known record is stale"),
                    },
                };
                (change, outcome)
            })
            .collect()
    }

    fn state(&self) -> State {
        State {
            revision: self.revision,
            records: self.records.values().cloned().collect(),
        }
    }
}

const MOVIE: &str = "tmdb:movie:11";
const SERIES: u64 = 70523;

/// One device: a profile with a matched movie and series episodes.
struct Device {
    db: Db,
    profile: ProfileId,
    movie: WorkId,
    series: CatalogId,
}

fn title(kind: TitleKind, name: &str, provider: &str, id: &str) -> CatalogTitle {
    CatalogTitle {
        kind,
        name: name.into(),
        original_name: None,
        year: Some(1977),
        original_language: Some("en".into()),
        overview: String::new(),
        runtime: Some(120),
        status: "Released".into(),
        genres: Vec::new(),
        poster: None,
        ids: vec![ExternalId::new(provider, id)],
        releases: Vec::new(),
        credits: Vec::new(),
        seasons: vec![1],
        network: None,
        timezone: None,
        videos: None,
    }
}

fn episode(number: u32) -> CatalogEpisode {
    CatalogEpisode {
        season: 1,
        number: Some(number),
        name: format!("Episode {number}"),
        date: Some("2017-12-01".into()),
        stamp_ms: None,
        special: false,
        providers: vec!["tmdb".into()],
        conflict: None,
        released: None,
    }
}

impl Device {
    fn new(linked: bool) -> Device {
        let mut db = Db::open_in_memory().unwrap();
        let (profile, movie, series) = db
            .transaction(|r| {
                let profile = r.create_profile("Ada")?.id;
                let film =
                    r.save_catalog(&title(TitleKind::Movie, "Film", ids::TMDB_MOVIE, "11"), &[])?;
                let series = r.save_catalog(
                    &title(TitleKind::Series, "Dark", ids::TMDB_TV, &SERIES.to_string()),
                    &[episode(1), episode(2), episode(3)],
                )?;
                let work = r.add_local_file(Path::new("/films/Film.mkv"), 10)?;
                let link = CatalogLink {
                    id: film,
                    episode: None,
                };
                r.link_work(work.id, &link, "Film")?;
                if linked {
                    r.link_sync(profile, "https://sync.example", "Home", 1)?;
                    r.finish_review(profile, &HashSet::new())?;
                }
                Ok((profile, work.id, series))
            })
            .unwrap();
        Device {
            db,
            profile,
            movie,
            series,
        }
    }

    /// Add episode `number` of the series to the library.
    fn episode(&mut self, number: u32) -> WorkId {
        let series = self.series;
        self.db
            .transaction(|r| {
                let work = r.add_local_file(Path::new(&format!("/tv/Dark.E{number}.mkv")), 10)?;
                let link = CatalogLink {
                    id: series,
                    episode: Some((1, number)),
                };
                Ok(r.link_work(work.id, &link, &format!("Dark S1 E{number}"))?
                    .id)
            })
            .unwrap()
    }

    fn play(&mut self, work: WorkId, position_ms: u64, completed: bool) -> Applied {
        let profile = self.profile;
        self.db
            .transaction(|r| {
                let revision = r.progress(profile, work)?.revision;
                r.checkpoint(
                    profile,
                    work,
                    revision,
                    &Checkpoint {
                        position_ms,
                        duration_ms: Some(7_200_000),
                        completed,
                        reason: Reason::Pause,
                    },
                )
            })
            .unwrap()
    }

    fn mark(&mut self, work: WorkId, watched: bool) {
        let profile = self.profile;
        self.db
            .transaction(|r| r.mark(profile, work, watched))
            .unwrap();
    }

    fn progress(&mut self, work: WorkId) -> (u64, bool) {
        let profile = self.profile;
        let p = self.db.transaction(|r| r.progress(profile, work)).unwrap();
        (p.position_ms, p.watched)
    }

    fn outbox(&mut self) -> Vec<Change> {
        let profile = self.profile;
        self.db.transaction(|r| r.outbox(profile, 200)).unwrap()
    }

    /// Send, then merge. Returns whether local progress changed.
    fn sync(&mut self, space: &mut Space) -> bool {
        let profile = self.profile;
        let answers = space.send(self.outbox());
        let state = space.state();
        self.db
            .transaction(|r| {
                let answered = r.sync_answered(profile, &answers)?;
                Ok(answered | r.sync_merge(profile, &state, Some("\"1\""))?)
            })
            .unwrap()
    }

    fn conflicts(&mut self) -> Vec<Conflict> {
        let profile = self.profile;
        self.db.transaction(|r| r.sync_conflicts(profile)).unwrap()
    }
}

#[test]
fn checkpoints_collapse_until_sent_and_only_linked_matched_works_queue() {
    let mut unlinked = Device::new(false);
    unlinked.play(unlinked.movie, 10_000, false);
    assert!(unlinked.outbox().is_empty());

    let mut device = Device::new(true);
    let loose = device
        .db
        .transaction(|r| r.add_local_file(Path::new("/films/Home.mkv"), 10))
        .unwrap();
    device.play(loose.id, 10_000, false);
    assert!(
        device.outbox().is_empty(),
        "an unmatched work is not shared"
    );

    device.play(device.movie, 10_000, false);
    device.play(device.movie, 20_000, false);
    let sent = device.outbox();
    assert_eq!(sent.len(), 1, "unsent checkpoints collapse");
    assert_eq!(sent[0].key, MOVIE);
    assert_eq!(sent[0].base, 0);
    assert!(matches!(
        sent[0].action,
        Action::Progress {
            position_ms: 20_000,
            ..
        }
    ));
    // A sent change is resent unchanged until answered; later ones wait.
    device.play(device.movie, 30_000, false);
    device.mark(device.movie, true);
    assert_eq!(device.outbox(), sent);

    let mut space = Space::default();
    device.sync(&mut space);
    device.sync(&mut space);
    device.sync(&mut space);
    assert!(device.outbox().is_empty());
    let record = &space.records[MOVIE];
    assert_eq!(
        (record.generation, record.position_ms, record.watched),
        (1, 0, true)
    );
}

#[test]
fn progress_moves_between_devices_and_a_reset_beats_older_playback() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    a.play(a.movie, 2_400_000, false);
    a.sync(&mut space);
    assert!(b.sync(&mut space));
    assert_eq!(b.progress(b.movie), (2_400_000, false));
    // Merging the same state again changes nothing.
    assert!(!b.sync(&mut space));

    // B marks it watched while A, offline, plays on from where it was.
    b.mark(b.movie, true);
    b.sync(&mut space);
    a.play(a.movie, 3_000_000, false);
    assert!(a.sync(&mut space));
    assert_eq!(a.progress(a.movie), (0, true));
    assert!(a.outbox().is_empty() && a.conflicts().is_empty());
    assert_eq!(space.records[MOVIE].position_ms, 0, "the reset stands");
    // A player still open on A from before can no longer save.
    let profile = a.profile;
    let movie = a.movie;
    let stale =
        a.db.transaction(|r| {
            r.checkpoint(
                profile,
                movie,
                0,
                &Checkpoint {
                    position_ms: 3_100_000,
                    duration_ms: None,
                    completed: false,
                    reason: Reason::Interval,
                },
            )
        })
        .unwrap();
    assert_eq!(stale, Applied::Stale);
}

#[test]
fn diverging_progress_waits_for_the_viewer() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    a.play(a.movie, 600_000, false);
    a.sync(&mut space);
    b.sync(&mut space);
    a.play(a.movie, 900_000, false);
    b.play(b.movie, 4_800_000, false);
    a.sync(&mut space);
    assert!(!b.sync(&mut space));
    assert_eq!(b.progress(b.movie), (4_800_000, false), "nothing is lost");
    let conflicts = b.conflicts();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].title.as_deref(), Some("Film"));
    assert_eq!(conflicts[0].local, (4_800_000, false));
    assert_eq!(conflicts[0].remote.position_ms, 900_000);

    // A newer record does not override the work while it is in conflict.
    a.play(a.movie, 1_000_000, false);
    a.sync(&mut space);
    b.sync(&mut space);
    assert_eq!(b.progress(b.movie), (4_800_000, false));

    let profile = b.profile;
    b.db.transaction(|r| r.resolve_conflict(profile, MOVIE, true))
        .unwrap();
    assert!(b.conflicts().is_empty());
    b.sync(&mut space);
    assert!(a.sync(&mut space));
    assert_eq!(a.progress(a.movie), (4_800_000, false));

    // Close positions in the same viewing simply adopt the space's.
    a.play(a.movie, 4_810_000, false);
    b.play(b.movie, 4_820_000, false);
    a.sync(&mut space);
    assert!(b.sync(&mut space));
    assert_eq!(b.progress(b.movie), (4_810_000, false));
    assert!(b.conflicts().is_empty());
}

#[test]
fn the_first_merge_is_reviewed_before_anything_moves() {
    let mut space = Space::default();
    let mut a = Device::new(true);
    let a1 = a.episode(1);
    a.play(a.movie, 2_400_000, false);
    a.play(a1, 3_000_000, true);
    a.sync(&mut space);

    // B has history of its own, then links.
    let mut b = Device::new(false);
    let b2 = b.episode(2);
    b.play(b.movie, 300_000, false);
    b.play(b2, 3_000_000, true);
    let profile = b.profile;
    b.db.transaction(|r| r.link_sync(profile, "https://sync.example", "Home", 2))
        .unwrap();
    assert!(!b.sync(&mut space), "nothing applies during the review");
    assert_eq!(b.progress(b.movie), (300_000, false));
    assert_eq!(space.records.len(), 2, "nothing is uploaded");
    let preview = b.db.transaction(|r| r.sync_preview(profile)).unwrap();
    assert_eq!((preview.upload, preview.download), (1, 1));
    assert_eq!(preview.conflicts.len(), 1);
    assert_eq!(preview.conflicts[0].key, MOVIE);

    // What B played long ago is shared as old as it is.
    b.db.transaction(|r| {
        r.tx.execute(
            "UPDATE progress SET watched_ms = 5000, last_played_ms = 5000 WHERE work_id = ?1",
            [b2.0],
        )?;
        Ok(())
    })
    .unwrap();

    // Played during the review, then the space's side is chosen.
    b.play(b.movie, 320_000, false);
    b.db.transaction(|r| r.finish_review(profile, &HashSet::new()))
        .unwrap();
    assert_eq!(b.progress(b.movie), (2_400_000, false));
    let marked: bool =
        b.db.transaction(|r| {
            Ok(r.tx.query_row(
                "SELECT watched FROM episode_marks WHERE profile_id = ?1 AND number = 1",
                [profile.0],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert!(marked, "an episode not in B's library keeps its mark");
    b.sync(&mut space);
    assert_eq!(space.records.len(), 3, "B's own episode is uploaded");
    assert_eq!(space.records[MOVIE].position_ms, 2_400_000);
    let shared = &space.records[&protocol::episode_key(SERIES, 1, 2)];
    assert_eq!((shared.watched, shared.activity_ms), (true, 5_000));
}

#[test]
fn series_page_marks_share_episodes_outside_the_library() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    let (profile, series) = (a.profile, a.series);
    a.db.transaction(|r| r.mark_episodes(profile, series, &[(1, 3)], true))
        .unwrap();
    a.sync(&mut space);
    assert!(space.records[&protocol::episode_key(SERIES, 1, 3)].watched);
    // B gets the mark; the episode added later arrives watched.
    assert!(b.sync(&mut space));
    let b3 = b.episode(3);
    b.sync(&mut space);
    assert_eq!(b.progress(b3), (0, true));
    let profile = b.profile;
    let marked: bool =
        b.db.transaction(|r| {
            Ok(r.tx.query_row(
                "SELECT watched FROM episode_marks WHERE profile_id = ?1 AND number = 3",
                [profile.0],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert!(marked);
}

#[test]
fn unlinking_drops_the_queue_and_keeps_history() {
    let mut device = Device::new(true);
    device.play(device.movie, 10_000, false);
    let profile = device.profile;
    let link = device
        .db
        .transaction(|r| r.sync_link(profile))
        .unwrap()
        .unwrap();
    assert_eq!(link.pending, 1);
    device.db.transaction(|r| r.unlink_sync(profile)).unwrap();
    assert!(
        device
            .db
            .transaction(|r| r.sync_link(profile))
            .unwrap()
            .is_none()
    );
    assert!(device.outbox().is_empty());
    assert_eq!(device.progress(device.movie), (10_000, false));
}

#[test]
fn a_work_in_conflict_sends_nothing_and_a_later_reset_still_wins() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    a.play(a.movie, 600_000, false);
    a.sync(&mut space);
    b.sync(&mut space);
    a.play(a.movie, 900_000, false);
    b.play(b.movie, 3_600_000, false);
    a.sync(&mut space);
    b.sync(&mut space);
    assert_eq!(b.conflicts().len(), 1);
    // A marks it watched while B's player keeps saving.
    a.mark(a.movie, true);
    a.sync(&mut space);
    b.sync(&mut space);
    b.play(b.movie, 3_660_000, false);
    b.sync(&mut space);
    let record = &space.records[MOVIE];
    assert_eq!(
        (record.generation, record.watched),
        (1, true),
        "B sent nothing"
    );
    // The conflict shows, and resolves to, the space's latest record.
    assert!(b.conflicts()[0].remote.watched);
    let profile = b.profile;
    b.db.transaction(|r| r.resolve_conflict(profile, MOVIE, false))
        .unwrap();
    assert_eq!(b.progress(b.movie), (0, true));
    assert!(b.outbox().is_empty());
    b.sync(&mut space);
    assert!(space.records[MOVIE].watched);
}

#[test]
fn a_mark_made_while_a_checkpoint_is_answered_stale_is_kept() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    a.play(a.movie, 600_000, false);
    let sent = a.outbox();
    b.play(b.movie, 4_000_000, false);
    b.sync(&mut space);
    a.mark(a.movie, true);
    // The checkpoint's answer arrives after the mark: stale.
    let answers = space.send(sent);
    assert!(matches!(answers[0].1, Outcome::Stale { .. }));
    let profile = a.profile;
    a.db.transaction(|r| r.sync_answered(profile, &answers))
        .unwrap();
    a.sync(&mut space);
    assert_eq!(a.progress(a.movie), (0, true));
    let record = &space.records[MOVIE];
    assert_eq!((record.position_ms, record.watched), (0, true));
    assert!(a.conflicts().is_empty());
}

#[test]
fn an_episode_received_before_its_title_resumes_once_added() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    let a1 = a.episode(1);
    a.play(a1, 1_200_000, false);
    a.sync(&mut space);
    b.sync(&mut space);
    let b1 = b.episode(1);
    assert_eq!(b.progress(b1), (1_200_000, false));
}

#[test]
fn keeping_this_device_over_a_watched_record_clears_it() {
    let mut space = Space::default();
    let mut a = Device::new(true);
    a.play(a.movie, 7_000_000, true);
    a.sync(&mut space);
    assert!(space.records[MOVIE].watched);
    let mut b = Device::new(false);
    b.play(b.movie, 1_800_000, false);
    let profile = b.profile;
    b.db.transaction(|r| r.link_sync(profile, "https://sync.example", "Home", 2))
        .unwrap();
    b.sync(&mut space);
    let keep: HashSet<String> = [MOVIE.to_string()].into();
    b.db.transaction(|r| r.finish_review(profile, &keep))
        .unwrap();
    b.sync(&mut space);
    b.sync(&mut space);
    let record = &space.records[MOVIE];
    assert_eq!((record.position_ms, record.watched), (1_800_000, false));
    assert_eq!(b.progress(b.movie), (1_800_000, false));
    assert!(a.sync(&mut space));
    assert_eq!(a.progress(a.movie), (1_800_000, false));
}

#[test]
fn the_first_merge_includes_series_page_marks() {
    let mut space = Space::default();
    let mut a = Device::new(true);
    let a2 = a.episode(2);
    a.play(a2, 300_000, false);
    a.sync(&mut space);
    // B marked episodes 2 and 3 watched from the series page, with no
    // library titles, before linking.
    let mut b = Device::new(false);
    let (profile, series) = (b.profile, b.series);
    b.db.transaction(|r| {
        r.mark_episodes(profile, series, &[(1, 2), (1, 3)], true)?;
        r.link_sync(profile, "https://sync.example", "Home", 2)
    })
    .unwrap();
    b.sync(&mut space);
    let preview = b.db.transaction(|r| r.sync_preview(profile)).unwrap();
    assert_eq!(preview.upload, 1, "episode 3");
    assert_eq!(preview.conflicts.len(), 1);
    assert_eq!(preview.conflicts[0].local, (0, true));
    let keep: HashSet<String> = [protocol::episode_key(SERIES, 1, 2)].into();
    b.db.transaction(|r| r.finish_review(profile, &keep))
        .unwrap();
    b.sync(&mut space);
    b.sync(&mut space);
    assert!(space.records[&protocol::episode_key(SERIES, 1, 2)].watched);
    assert!(space.records[&protocol::episode_key(SERIES, 1, 3)].watched);
}

#[test]
fn keeping_this_device_outlasts_checkpoints_held_in_the_conflict() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    a.play(a.movie, 600_000, false);
    a.sync(&mut space);
    b.sync(&mut space);
    a.play(a.movie, 900_000, false);
    b.play(b.movie, 4_800_000, false);
    a.sync(&mut space);
    b.sync(&mut space);
    assert_eq!(b.conflicts().len(), 1);
    // B keeps playing while A marks it unwatched.
    b.play(b.movie, 5_000_000, false);
    a.mark(a.movie, false);
    a.sync(&mut space);
    b.sync(&mut space);
    let profile = b.profile;
    b.db.transaction(|r| r.resolve_conflict(profile, MOVIE, true))
        .unwrap();
    b.sync(&mut space);
    b.sync(&mut space);
    assert_eq!(b.progress(b.movie), (5_000_000, false));
    assert_eq!(space.records[MOVIE].position_ms, 5_000_000);
}

#[test]
fn a_series_page_mark_counts_once_the_episode_is_in_the_library() {
    let mut space = Space::default();
    let mut b = Device::new(false);
    let (profile, series) = (b.profile, b.series);
    b.db.transaction(|r| r.mark_episodes(profile, series, &[(1, 2)], true))
        .unwrap();
    b.episode(2);
    b.db.transaction(|r| r.link_sync(profile, "https://sync.example", "Home", 2))
        .unwrap();
    b.sync(&mut space);
    let preview = b.db.transaction(|r| r.sync_preview(profile)).unwrap();
    assert_eq!(preview.upload, 1);
    b.db.transaction(|r| r.finish_review(profile, &HashSet::new()))
        .unwrap();
    b.sync(&mut space);
    assert!(space.records[&protocol::episode_key(SERIES, 1, 2)].watched);
}

#[test]
fn matching_a_played_file_keeps_its_history_for_the_viewer() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    let a1 = a.episode(1);
    a.play(a1, 1_200_000, false);
    a.sync(&mut space);
    b.sync(&mut space);
    let loose =
        b.db.transaction(|r| r.add_local_file(Path::new("/tv/unknown.mkv"), 10))
            .unwrap()
            .id;
    b.play(loose, 3_000_000, false);
    let series = b.series;
    b.db.transaction(|r| {
        let link = CatalogLink {
            id: series,
            episode: Some((1, 1)),
        };
        r.link_work(loose, &link, "Dark S1 E1")
    })
    .unwrap();
    assert_eq!(b.progress(loose), (3_000_000, false));
    let conflicts = b.conflicts();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].local, (3_000_000, false));
    assert_eq!(conflicts[0].remote.position_ms, 1_200_000);
}

#[test]
fn an_unplayed_file_for_a_synced_episode_takes_the_space_state() {
    let mut space = Space::default();
    let (mut a, mut b) = (Device::new(true), Device::new(true));
    let a1 = a.episode(1);
    a.play(a1, 3_000_000, true);
    a.play(a1, 1_200_000, false);
    a.sync(&mut space);
    a.sync(&mut space);
    assert!(b.sync(&mut space), "B marks the episode it does not have");
    let b1 = b.episode(1);
    assert!(b.conflicts().is_empty());
    assert_eq!(b.progress(b1), (1_200_000, true));
}

#[test]
fn unmarking_a_series_page_mark_on_a_library_episode_is_shared() {
    let mut space = Space::default();
    let mut b = Device::new(false);
    let (profile, series) = (b.profile, b.series);
    b.db.transaction(|r| r.mark_episodes(profile, series, &[(1, 2)], true))
        .unwrap();
    b.episode(2);
    b.db.transaction(|r| {
        r.link_sync(profile, "https://sync.example", "Home", 2)?;
        r.finish_review(profile, &HashSet::new())
    })
    .unwrap();
    b.sync(&mut space);
    let key = protocol::episode_key(SERIES, 1, 2);
    assert!(space.records[&key].watched);
    b.db.transaction(|r| r.mark_episodes(profile, series, &[(1, 2)], false))
        .unwrap();
    b.sync(&mut space);
    assert!(!space.records[&key].watched);
}
