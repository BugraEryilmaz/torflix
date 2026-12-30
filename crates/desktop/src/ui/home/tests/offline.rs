//! A download played as the player page starts it.
use std::path::Path;

use torflix_core::DeviceSettings;
use torflix_core::policy::download::State;
use torflix_store::{Store, SubtitleMatch};
use torflix_torrent::Cancel;

use crate::Config;

/// The stage's pass criterion: a title played once into the cache is
/// downloaded from those cached pieces with its saved captions, then,
/// after a cold restart with the cache deleted and no peers, plays from
/// disk with the captions the profile wants selected.
#[test]
fn a_download_plays_offline_with_its_captions_after_the_cache_is_cleared() {
    use std::io::Read;
    use std::net::Ipv4Addr;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use torflix_core::policy::tracks::{TrackKind, audio_tags, choose_audio, choose_subtitle};
    use torflix_core::{ProfileSettings, SubtitleMode};
    use torflix_player::{Action, Options, Request, Snapshot};
    use torflix_store::Db;
    use torflix_torrent::Engine;

    use crate::sources::{Keep, Origin, open_origin, release};
    use crate::ui::library::Source;
    use crate::ui::playback::prepare;

    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/languages.mkv");
    let seeds = tempfile::tempdir().unwrap();
    let seeded = seeds.path().join("Languages.2024.mkv");
    std::fs::copy(&fixture, &seeded).unwrap();
    let seeder = Engine::new(seeds.path(), Some((Ipv4Addr::LOCALHOST, 0).into()), None).unwrap();
    let metainfo = seeder.seed(&seeded).unwrap();
    let data = tempfile::tempdir().unwrap();
    let database = data.path().join("torflix.db");
    let cache = data.path().join("media");
    let subtitle_cache = data.path().join("cache").join("subtitles");
    let root = data.path().join("Downloads");
    let config = Config {
        peers: vec![seeder.listen_addr().unwrap()],
        cache: Some(cache.clone()),
        limit: None,
    };
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        ..Default::default()
    };
    let parsed = crate::torrents::read(&metainfo, &config, &device).unwrap();
    let settings = ProfileSettings {
        audio_languages: vec!["ja".into()],
        subtitles: SubtitleMode::Always,
        subtitle_languages: vec!["fr".into()],
        ..Default::default()
    };
    let caption = SubtitleMatch {
        provider: "local".into(),
        provider_id: "Languages.fr.srt".into(),
        language: "fr".into(),
        forced: false,
        hearing_impaired: false,
        release: String::new(),
        name: "Languages.fr.srt".into(),
        body: b"1\n00:00:00,500 --> 00:00:07,000\nBonjour\n".to_vec(),
    };
    let store = Store::spawn(Db::open(&database).unwrap());
    let (profile, work) = {
        let (settings, torrent) = (
            settings.clone(),
            crate::torrents::chosen(&parsed, 0).unwrap(),
        );
        store
            .run_blocking(move |r| {
                let profile = r.create_profile("Ada")?.id;
                r.save_profile_settings(profile, &settings)?;
                let work = r.add_torrent(&torrent, "Languages", false)?.work().id;
                r.save_subtitle_match(work, &caption)?;
                Ok((profile, work))
            })
            .unwrap()
    };

    // Played once: every piece lands in the media cache.
    let keep = Keep::default();
    let cancel = Cancel::new();
    let origin = Origin::Torrent {
        info_hash: parsed.info_hash.clone(),
        metainfo: std::sync::Arc::new(metainfo.clone()),
        file: 0,
    };
    let mut streamed = open_origin(&origin, &config, &device, 2048, &keep, &cancel).unwrap();
    let mut bytes = Vec::new();
    streamed.reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, std::fs::read(&fixture).unwrap());
    drop(streamed);
    release(&keep);

    // Downloaded with no peer left: only promotion can supply it.
    drop(seeder);
    let offline = Config {
        peers: vec![(Ipv4Addr::LOCALHOST, 9).into()],
        ..config.clone()
    };
    let (download, _) = store
        .run_blocking(move |r| r.start_download(profile, work, &root))
        .unwrap();
    let done = crate::downloads::run(&store, &offline, &device, &download, &Cancel::new(), |_| {})
        .unwrap();
    assert_eq!(done.state, State::Complete);
    assert_eq!(std::fs::read(done.video()).unwrap(), bytes);
    assert!(done.dir().join("Languages.fr.srt").is_file());
    assert!(done.dir().join(crate::downloads::DETAILS).is_file());
    assert!(!done.partial().exists());

    // Cold restart: the database reopens, the disposable cache is gone
    // and torrents are not allowed, with no peers.
    drop(store);
    std::fs::remove_dir_all(&cache).unwrap();
    let store = Store::spawn(Db::open(&database).unwrap());
    let device = DeviceSettings {
        torrents_allowed: false,
        ..device
    };
    let no_network = Config {
        peers: Vec::new(),
        ..config
    };
    let notice = |_: &str| {};
    let (prepared, source, files) = prepare(
        &store,
        Some((profile, work)),
        Source::Torrent {
            info_hash: parsed.info_hash.clone(),
            file: 0,
        },
        &subtitle_cache,
        &notice,
    );
    assert!(prepared.offline);
    assert_eq!(source, Source::File(done.video()));
    assert_eq!(files, [done.dir().join("Languages.fr.srt")]);
    let Source::File(video) = source else {
        unreachable!()
    };
    let player_source = open_origin(
        &Origin::File(video),
        &no_network,
        &device,
        2048,
        &Keep::default(),
        &Cancel::new(),
    )
    .unwrap();
    let options = Options {
        headless: true,
        audio_languages: audio_tags(&settings, None),
        subtitle_files: files,
        ..Default::default()
    };
    let (actions, receive_actions) = mpsc::channel();
    let (_requests, receive_requests) = mpsc::channel::<Request>();
    let (send, snapshots) = mpsc::channel::<Snapshot>();
    let player = std::thread::spawn(move || {
        // SAFETY: headless playback uses no host surface.
        unsafe {
            torflix_player::play(
                player_source,
                &options,
                0,
                receive_actions,
                receive_requests,
                |s| {
                    let _ = send.send(s);
                },
            )
        }
    });
    let until = Instant::now() + Duration::from_secs(30);
    let mut chosen = false;
    let mut last = Snapshot::default();
    let shown = loop {
        let wait = until.saturating_duration_since(Instant::now());
        let Ok(state) = snapshots.recv_timeout(wait) else {
            panic!(
                "no offline playback with captions: {} {:?}",
                last.notice, last.tracks
            );
        };
        let tracks = &state.tracks;
        if !chosen && tracks.iter().any(|t| t.external) {
            chosen = true;
            let audio = choose_audio(tracks, &settings, None).unwrap();
            actions.send(Action::Audio(audio as i32)).unwrap();
            let subtitle = choose_subtitle(tracks, Some(audio), &settings).unwrap();
            actions.send(Action::Subtitles(subtitle as i32)).unwrap();
        }
        let selected = |kind| {
            tracks
                .iter()
                .find(|t| t.kind == kind && t.selected)
                .cloned()
        };
        if let (Some(audio), Some(subtitle)) =
            (selected(TrackKind::Audio), selected(TrackKind::Subtitle))
            && state.time.is_some_and(|t| t > 0.5)
            && audio.spoken().as_deref() == Some("ja")
        {
            break subtitle;
        }
        last = state;
    };
    actions.send(Action::Quit).unwrap();
    player.join().unwrap().unwrap();
    assert!(shown.external, "{shown:?}");
    assert_eq!(shown.spoken().as_deref(), Some("fr"));
    assert!(!cache.exists(), "offline playback used no cache");
}
