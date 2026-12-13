//! Stage 1 acceptance, without a player: two profiles play the same file,
//! the app restarts, each resumes within one checkpoint interval and keeps
//! its own settings. A seek to the credits alone never completes the title.

use std::future::IntoFuture;
use std::path::Path;

use torflix_core::policy::watch::{CHECKPOINT_INTERVAL, Checkpoint, End, Sample, Watch};
use torflix_core::{Framing, ProfileId, ProfileSettings, SubtitleMode, WorkId};
use torflix_store::{Applied, Db, Store};

const DURATION: f64 = 600.;

/// One profile's playback of one work.
struct Viewing<'a> {
    store: &'a Store,
    profile: ProfileId,
    work: WorkId,
    revision: i64,
    watch: Watch,
}

impl<'a> Viewing<'a> {
    fn start(store: &'a Store, profile: ProfileId, work: WorkId) -> (Self, f64) {
        let start = store
            .run_blocking(move |r| r.start_playback(profile, work))
            .unwrap();
        let viewing = Self {
            store,
            profile,
            work,
            revision: start.revision,
            watch: Watch::new(),
        };
        (viewing, start.resume_at())
    }

    /// Feeds half-second samples from `from` to `to` and saves each
    /// checkpoint the way the desktop does. Returns the last position the
    /// player confirmed.
    fn play(&mut self, clock: &mut f64, from: f64, to: f64) -> f64 {
        let mut time = from;
        while time <= to {
            let sample = Sample {
                clock: *clock,
                time,
                duration: Some(DURATION),
                paused: false,
            };
            if let Some(checkpoint) = self.watch.observe(sample) {
                self.save(checkpoint);
            }
            time += 0.5;
            *clock += 0.5;
        }
        time - 0.5
    }

    fn save(&self, checkpoint: Checkpoint) {
        let (profile, work, revision) = (self.profile, self.work, self.revision);
        let applied = self
            .store
            .run_blocking(move |r| r.checkpoint(profile, work, revision, &checkpoint))
            .unwrap();
        assert_eq!(applied, Applied::Saved);
    }
}

#[test]
fn two_profiles_resume_independently_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("torflix.db");
    let file = Path::new("/media/Night_Train.mkv");

    let store = Store::spawn(Db::open(&path).unwrap());
    let (ada, grace, work) = store
        .run_blocking(move |r| {
            let ada = r.create_profile("Ada")?.id;
            let grace = r.create_profile("Grace")?.id;
            r.save_profile_settings(
                ada,
                &ProfileSettings {
                    volume: 40,
                    framing: Framing::Fill,
                    subtitles: SubtitleMode::Always,
                    ..Default::default()
                },
            )?;
            r.save_profile_settings(
                grace,
                &ProfileSettings {
                    volume: 90,
                    audio_language: Some("fr".into()),
                    subtitle_lift: 15,
                    ..Default::default()
                },
            )?;
            let work = r.add_local_file(file, 1 << 30)?.id;
            Ok((ada, grace, work))
        })
        .unwrap();

    // Ada watches to 4:07 and the app is killed without a final checkpoint.
    let mut clock = 0.;
    let (mut viewing, _) = Viewing::start(&store, ada, work);
    let ada_last = viewing.play(&mut clock, 0., 247.);

    // Grace watches the same file to 1:33, seeks into the credits and stops.
    let (mut viewing, _) = Viewing::start(&store, grace, work);
    viewing.play(&mut clock, 0., 93.);
    let grace_last = viewing.play(&mut clock, 580., 584.);
    let end = viewing.watch.finish(End::Stopped).unwrap();
    assert!(
        !end.completed,
        "a seek to the credits alone never completes"
    );
    viewing.save(end);
    store.close_blocking();
    drop(store);

    // Restart.
    let store = Store::spawn(Db::open(&path).unwrap());
    let (a, g, a_settings, g_settings) = store
        .run_blocking(move |r| {
            Ok((
                r.progress(ada, work)?,
                r.progress(grace, work)?,
                r.profile_settings(ada)?,
                r.profile_settings(grace)?,
            ))
        })
        .unwrap();
    let behind = ada_last - a.resume_at();
    assert!(
        (0. ..=CHECKPOINT_INTERVAL).contains(&behind),
        "Ada resumes {behind} s behind"
    );
    assert_eq!(g.resume_at(), grace_last, "a stop saves the exact position");
    assert!(!a.watched && !g.watched);
    assert_eq!(a.duration_ms, Some(600_000));
    assert_eq!((a_settings.volume, a_settings.framing), (40, Framing::Fill));
    assert_eq!(a_settings.subtitles, SubtitleMode::Always);
    assert_eq!(g_settings.volume, 90);
    assert_eq!(g_settings.audio_language.as_deref(), Some("fr"));
    assert_eq!(g_settings.subtitle_lift, 15);

    // Both appear in their own Continue Watching, most recent first.
    let shelves = store
        .run_blocking(move |r| {
            Ok((
                r.continue_watching(ada, 20)?,
                r.continue_watching(grace, 20)?,
            ))
        })
        .unwrap();
    assert_eq!(shelves.0.len(), 1);
    assert_eq!(shelves.1.len(), 1);
    assert_ne!(shelves.0[0].1.position_ms, shelves.1[0].1.position_ms);

    // Ada finishes by playing through the final 5% after resuming.
    let (mut viewing, resume) = Viewing::start(&store, ada, work);
    let mut clock = 0.;
    viewing.play(&mut clock, resume, 575.);
    assert!(viewing.watch.completed());
    let progress = store.run_blocking(move |r| r.progress(ada, work)).unwrap();
    assert!(progress.watched);
    assert_eq!(progress.position_ms, 0);
    let grace_progress = store
        .run_blocking(move |r| r.progress(grace, work))
        .unwrap();
    assert!(!grace_progress.watched, "completion belongs to one profile");
    store.close_blocking();
}

#[test]
fn closing_finishes_queued_work_and_refuses_more() {
    let store = Store::spawn(Db::open_in_memory().unwrap());
    let pending = store.run(|r| r.create_profile("Ada"));
    store.close_blocking();
    assert!(futures_lite::future::block_on(pending.into_future()).is_ok());
    assert!(store.run_blocking(|r| r.profiles()).is_err());
}
