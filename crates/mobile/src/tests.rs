use std::path::Path;
use std::time::{Duration, Instant};

use torflix_app::Config;
use torflix_app::background::Live;
use torflix_app::phones;
use torflix_app::platform::credentials::Credentials;
use torflix_companion::{Reach, new_key};
use torflix_core::DeviceSettings;
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, ExternalId, TitleKind, ids};
use torflix_core::settings::Phones;
use torflix_providers::Http;
use torflix_store::{Db, Store, TitleRef};
use torflix_torrent::Engine;

use super::*;
use crate::cards::Target;
use crate::downloads::DownloadState;
use crate::library::Opening;
use crate::playback::{Playback, SubtitleFile, SubtitleListener, Track};
use crate::title::PageListener;

struct Quiet;

impl Watcher for Quiet {
    fn changed(&self, _: Change) {}
    fn notify(&self, _: String, _: String) {}
}

impl PageListener for Quiet {
    fn changed(&self) {}
}

#[derive(Default)]
struct Subtitles(Mutex<Vec<SubtitleFile>>);

impl SubtitleListener for Subtitles {
    fn found(&self, file: SubtitleFile) {
        self.0.lock().unwrap().push(file);
    }
}

/// A phone's app in a folder of its own, with somebody watching.
fn phone(folder: &Path, peers: Vec<String>) -> Torflix {
    let place = |name: &str| folder.join(name).to_str().unwrap().to_owned();
    let start = Start {
        data: place("data"),
        cache: place("cache"),
        downloads: place("downloads"),
        documents: place("Documents"),
        phone_name: "My phone".into(),
        screen_height: Some(1179),
        peers,
        keychain: false,
    };
    let app = Torflix::new(start, Arc::new(Quiet)).unwrap();
    app.create_profile("Ada".into()).unwrap();
    let calm = r#"{"free_space_floor_mib": 0, "archive_search": false, "peertube_hosts": []}"#;
    app.change_device_settings(calm.into()).unwrap();
    app
}

/// Somebody who shares a small film with English subtitles.
struct Sharing {
    _data: tempfile::TempDir,
    _seeder: Engine,
    peer: String,
    magnet: String,
    video: Vec<u8>,
}

fn sharing() -> Sharing {
    let data = tempfile::tempdir().unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../player/tests/fixtures/pattern-a.mkv");
    let video = std::fs::read(fixture).unwrap();
    let folder = data.path().join("Film.2020.720p.WEB");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("Film.2020.720p.WEB.mkv"), &video).unwrap();
    let subtitle = b"1\n00:00:00,000 --> 00:00:01,000\nHello\n";
    std::fs::write(folder.join("Film.2020.720p.WEB.en.srt"), subtitle).unwrap();
    let listen = "127.0.0.1:0".parse().unwrap();
    let seeder = Engine::new(data.path(), Some(listen), None).unwrap();
    let torrent = torflix_torrent::saved(&seeder.seed(&folder).unwrap()).unwrap();
    let peer = seeder.listen_addr().unwrap().to_string();
    Sharing {
        magnet: format!("magnet:?xt=urn:btih:{}&x.pe={peer}", torrent.info_hash),
        _data: data,
        _seeder: seeder,
        peer,
        video,
    }
}

fn film() -> CatalogTitle {
    CatalogTitle {
        kind: TitleKind::Movie,
        name: "Film".into(),
        original_name: None,
        year: Some(2020),
        original_language: None,
        overview: "A pattern moves.".into(),
        runtime: Some(1),
        status: String::new(),
        genres: vec!["Drama".into()],
        poster: None,
        ids: vec![ExternalId::new(ids::TMDB_MOVIE, "7")],
        releases: Vec::new(),
        credits: Vec::new(),
        seasons: Vec::new(),
        network: None,
        timezone: None,
        videos: None,
    }
}

/// The film's page, with the shared torrent among its sources.
fn page(app: &Torflix, sharing: &Sharing) -> Arc<title::TitlePage> {
    let title = film();
    let target = Target::of(&torflix_app::home::Open {
        title: TitleRef::of_catalog(&title).unwrap(),
        catalog: Some(app.0.read(move |r| r.save_catalog(&title, &[])).unwrap()),
        episode: None,
    });
    let page = app.open_title(target, Arc::new(Quiet)).unwrap();
    page.add_link(sharing.magnet.clone()).unwrap();
    page
}

fn bytes(playback: &Playback) -> Vec<u8> {
    let reader = playback.film().unwrap().reader(true).unwrap();
    let mut all = Vec::new();
    loop {
        let read = reader.read(1 << 20).unwrap();
        if read.is_empty() {
            return all;
        }
        all.extend(read);
    }
}

fn downloaded(app: &Torflix) {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let row = app.downloads().unwrap().rows.pop().unwrap();
        assert_ne!(row.state, DownloadState::Failed, "{}", row.status);
        if row.state == DownloadState::Complete {
            return;
        }
        assert!(Instant::now() < until, "{}", row.status);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_player_reads_and_seeks_as_ffmpeg_asks() {
    let folder = tempfile::tempdir().unwrap();
    let app = phone(folder.path(), Vec::new());
    let video: Vec<u8> = (0..300_000u32).flat_map(u32::to_le_bytes).collect();
    let path = folder.path().join("film.mkv");
    std::fs::write(&path, &video).unwrap();
    let work = app.add_file(path.to_str().unwrap().into()).unwrap();
    let playback = app.play_work(work, false, &Opening::new()).unwrap();
    let film = playback.film().unwrap();
    assert_eq!((film.name(), film.size()), ("film.mkv".into(), 1_200_000));
    let reader = film.reader(true).unwrap();
    assert_eq!(reader.seek(0, SIZE).unwrap(), 1_200_000);
    assert_eq!(reader.seek(-8, END | FORCE).unwrap(), 1_199_992);
    assert_eq!(reader.read(100).unwrap(), video[video.len() - 8..]);
    assert!(reader.read(100).unwrap().is_empty());
    assert_eq!(reader.seek(16, SET).unwrap(), 16);
    assert_eq!(reader.seek(4, CUR).unwrap(), 20);
    assert_eq!(reader.read(4).unwrap(), video[20..24]);
    assert!(reader.seek(-1, SET).is_err());
    reader.nudge();
    assert_eq!(reader.read(4).unwrap(), video[24..28]);
    reader.close();
    assert!(matches!(reader.read(4), Err(PhoneError::Cancelled)));
    assert!(app.guess(work).is_ok());
}

/// A film from its page to the end, with no computer: found, played in
/// part, resumed, downloaded and played without anybody.
#[test]
fn a_phone_by_itself() {
    let folder = tempfile::tempdir().unwrap();
    let sharing = sharing();
    let app = phone(folder.path(), vec![sharing.peer.clone()]);
    let page = page(&app, &sharing);
    let view = page.view().unwrap();
    assert_eq!((view.play.as_str(), view.resumes), ("Play", false));
    assert_eq!(view.facts, "Movie · 1 min · Drama");
    let sources = view.sources.unwrap();
    assert_eq!(sources.rows.len(), 1);

    let key = sources.rows[0].key.clone();
    let playback = page.clone().play_source(key).unwrap();
    let info = playback.info();
    assert!(!info.from_computer && !info.offline);
    assert_eq!((info.title.as_str(), info.start), ("Film", 0.));
    assert!(bytes(&playback) == sharing.video);
    let subtitles = Arc::new(Subtitles::default());
    playback.wait_for_subtitles(subtitles.clone());
    let subtitles = subtitles.0.lock().unwrap();
    assert_eq!(subtitles.len(), 1);
    assert_eq!(subtitles[0].language.as_deref(), Some("en"));
    assert!(Path::new(&subtitles[0].path).is_file());

    let track = |id, audio, language: &str| Track {
        id,
        audio,
        language: Some(language.into()),
        title: None,
        forced: false,
        default: false,
        selected: false,
        hearing_impaired: false,
        visual_impaired: false,
        external: false,
    };
    app.change_profile_settings(r#"{"audio_languages": ["fr"]}"#.into())
        .unwrap();
    let again = page.clone().play(false).unwrap();
    let choice = again.choose_tracks(vec![
        track(1, true, "en"),
        track(2, true, "fr"),
        track(3, false, "en"),
    ]);
    // French is not understood, so English subtitles go with it.
    assert_eq!((choice.audio, choice.subtitle), (Some(2), Some(3)));
    again.close();

    playback.observe(0., Some(100.), false);
    playback.observe(1.2, Some(100.), false);
    playback.observe(1.2, Some(100.), true);
    playback.finish(false);
    let home = app.home().unwrap();
    assert_eq!(home.shelves[0].title, "Continue Watching");
    let card = &home.shelves[0].cards[0];
    assert_eq!((card.title.as_str(), card.watched), ("Film (2020)", false));
    assert!(card.progress.unwrap() > 0.);
    let view = page.view().unwrap();
    assert_eq!((view.play.as_str(), view.resumes), ("Resume", true));

    page.download().unwrap();
    downloaded(&app);
    drop(sharing._seeder);
    let playback = page.clone().play(false).unwrap();
    assert!(playback.info().offline);
    assert_eq!(playback.info().start, 1.2);
    assert!(bytes(&playback) == sharing.video);
    playback.close();
    let id = app.downloads().unwrap().rows[0].id;
    app.remove_download(id).unwrap();
    assert!(app.downloads().unwrap().rows.is_empty());
}

/// What the viewer says of a title shows on its page and on Home.
#[test]
fn opinions_are_kept() {
    let folder = tempfile::tempdir().unwrap();
    let sharing = sharing();
    let app = phone(folder.path(), vec![sharing.peer.clone()]);
    let page = page(&app, &sharing);
    let target = page.view().unwrap().target;
    app.rate(target.clone(), 9).unwrap();
    app.set_favorite(target.clone(), true).unwrap();
    app.set_watchlist(target.clone(), true).unwrap();
    page.mark_film(true).unwrap();
    // Which ends nothing that goes on for the app.
    std::thread::sleep(Duration::from_millis(300));
    assert!(!app.0.syncer.events().is_closed());
    let view = page.view().unwrap();
    assert_eq!((view.rating, view.favorite), (Some(9), true));
    assert!(view.watchlist && view.seen);
    let shelves = app.home().unwrap().shelves;
    let names: Vec<_> = shelves.iter().map(|s| s.title.as_str()).collect();
    assert!(names.contains(&"Favorites"), "{names:?}");
    app.rate(target, 0).unwrap();
    assert_eq!(page.view().unwrap().rating, None);
}

/// An episode leads to the one after it, and marks and follows show on the
/// series' page.
#[test]
fn a_series_goes_on() {
    let folder = tempfile::tempdir().unwrap();
    let sharing = sharing();
    let app = phone(folder.path(), vec![sharing.peer.clone()]);
    let show = CatalogTitle {
        kind: TitleKind::Series,
        name: "Show".into(),
        ids: vec![ExternalId::new(ids::TMDB_TV, "8")],
        seasons: vec![1],
        ..film()
    };
    let episode = |number, name: &str, date: &str| CatalogEpisode {
        season: 1,
        number: Some(number),
        name: name.into(),
        date: Some(date.into()),
        stamp_ms: None,
        special: false,
        providers: Vec::new(),
        conflict: None,
        released: None,
    };
    let episodes = vec![
        episode(1, "The Pier", "2020-01-01"),
        episode(2, "The Storm", "2020-01-08"),
        episode(3, "The Calm", "2999-01-01"),
    ];
    let title = TitleRef::of_catalog(&show).unwrap();
    let saved = app.0.read(move |r| r.save_catalog(&show, &episodes));
    let target = Target::of(&torflix_app::home::Open {
        title,
        catalog: Some(saved.unwrap()),
        episode: None,
    });
    let page = app.open_title(target, Arc::new(Quiet)).unwrap();
    assert_eq!(page.view().unwrap().play, "Play S1 E1");
    page.follow(true).unwrap();
    assert!(page.view().unwrap().followed);

    let key = page.add_link(sharing.magnet.clone()).unwrap();
    // Its file is not named like an episode: the viewer says which it is.
    let unclear = page.clone().play_source(key);
    assert!(matches!(unclear, Err(PhoneError::ChooseFile)));
    let files = page.view().unwrap().files;
    assert_eq!(files.len(), 1);
    let playback = page.clone().play_file(files[0].file).unwrap();
    let info = playback.info();
    assert_eq!(info.detail, "S1 E1 · The Pier");
    assert!(playback.is_series() && !playback.has_rule());
    playback.keep_subtitles(None).unwrap();
    assert!(playback.has_rule());
    let next = playback.next().unwrap().unwrap();
    assert_eq!(next.line, "Show · S1 E2 · The Storm");
    assert_eq!(next.card.target.unwrap().episode, Some(2));
    playback.observe(0., Some(20.), false);
    playback.finish(true);
    let view = page.view().unwrap();
    assert!(view.seasons[0].episodes[0].watched);
    page.mark_up_to(1, 2).unwrap();
    // The third has not aired.
    let watched = page.view().unwrap().seasons[0].episodes.clone();
    let watched: Vec<_> = watched.iter().map(|e| e.watched).collect();
    assert_eq!(watched, [true, true, false]);
}

/// A site that lists nothing but the shared film.
fn site(magnet: &str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/feed", listener.local_addr().unwrap());
    let link = magnet.replace('&', "&amp;");
    let body = format!(
        "<rss version=\"2.0\"><channel><title>Site</title><item>\
         <title>Film 2020 720p WEB</title><link>{link}</link></item></channel></rss>"
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// Torflix on a computer, whose owner has the film as a file and knows the
/// site that lists it.
fn computer(
    folder: &Path,
    sharing: &Sharing,
) -> (
    torflix_companion::Server,
    async_channel::Receiver<phones::News>,
) {
    let store = Store::spawn(Db::open_in_memory().unwrap());
    let own = folder.join("holiday.mkv");
    std::fs::write(&own, &sharing.video).unwrap();
    let size = sharing.video.len() as u64;
    let made = store.run_blocking(move |r| {
        let used = r.create_profile("Grace")?;
        r.use_profile(used.id)?;
        r.add_local_file(&own, size)
    });
    made.unwrap();
    let device = DeviceSettings {
        free_space_floor_mib: 0,
        archive_search: false,
        peertube_hosts: Vec::new(),
        ..Default::default()
    };
    let mut credentials = Credentials::session_only("a test".into());
    let saved = torflix_app::sources::Saved {
        feeds: vec![torflix_app::sources::SavedFeed {
            label: "Site".into(),
            url: site(&sharing.magnet),
        }],
        ..Default::default()
    };
    saved.save(&mut credentials);
    let http = Arc::new(Http::new(None).unwrap());
    phones::start(phones::Start {
        key: new_key(),
        reach: Reach::Nearby,
        phones: Phones::default(),
        store,
        live: Arc::new(Live::new(http, &credentials, &device)),
        config: Config {
            peers: vec![sharing.peer.parse().unwrap()],
            cache: Some(folder.join("media")),
            limit: None,
        },
        background: None,
    })
    .unwrap()
}

/// The same film through a computer the phone is paired with, which has
/// the only connection to whoever shares it.
#[test]
fn a_phone_with_a_computer() {
    let folder = tempfile::tempdir().unwrap();
    let sharing = sharing();
    let (server, news) = computer(folder.path(), &sharing);
    let app = phone(folder.path(), Vec::new());
    // Made before it was paired, by somebody who does not care for capitals.
    app.create_profile("grace".into()).unwrap();
    let page = page(&app, &sharing);
    let key = page.view().unwrap().sources.unwrap().rows[0].key.clone();
    // Alone it may not torrent before it is allowed to.
    let refused = page.clone().play_source(key.clone());
    assert!(matches!(refused, Err(PhoneError::TransfersOff(_))));

    let code = server.invite().to_string();
    assert!(app.is_invitation(code.clone()));
    let profiles = app.pair(code).unwrap();
    assert_eq!(profiles[0].name, "Grace");
    assert!(app.computer().unwrap().answers);
    // Nobody at the computer answers for its sync: the phone goes on.
    let watching = std::thread::spawn(move || {
        while let Ok(news) = news.recv_blocking() {
            if let phones::News::Join { answer, .. } = news {
                let _ = answer.send(Err("Not today".into()));
            }
        }
    });
    let trouble = app.watch_as(profiles[0].clone()).unwrap();
    assert!(trouble.unwrap().ends_with("Not today"));
    let current = app.profiles().unwrap().into_iter().find(|p| p.current);
    assert_eq!(current.unwrap().name, "grace");
    assert_eq!(app.profiles().unwrap().len(), 2);

    let playback = page.clone().play_source(key).unwrap();
    assert!(playback.info().from_computer);
    assert!(bytes(&playback) == sharing.video);
    playback.close();
    page.download().unwrap();
    downloaded(&app);
    let playback = page.clone().play(false).unwrap();
    assert!(playback.info().offline);
    assert!(bytes(&playback) == sharing.video);
    playback.close();

    // The computer's own file, which the phone then knows by its name.
    let films = app.computer_films().unwrap();
    assert_eq!(films.len(), 1);
    let opening = Opening::new();
    let playback = app.play_kept(films[0].clone(), &opening).unwrap();
    assert_eq!(playback.info().title, "holiday");
    assert!(bytes(&playback) == sharing.video);
    playback.close();
    let library = app.library().unwrap();
    let saved = library.iter().find(|card| card.title == "holiday").unwrap();
    let playback = app.play_work(saved.work.unwrap(), false, &opening).unwrap();
    assert!(playback.info().from_computer);
    playback.close();

    drop(server);
    watching.join().unwrap();
    app.woke();
    let gone = app.play_work(saved.work.unwrap(), false, &opening);
    assert!(matches!(gone, Err(PhoneError::Failed(_))));
    // A download waits for it, and does not fail.
    let id = app.downloads().unwrap().rows[0].id;
    app.remove_download(id).unwrap();
    page.download().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let row = app.downloads().unwrap().rows.pop().unwrap();
    assert_eq!(row.state, DownloadState::Queued, "{}", row.status);
    assert!(row.status.starts_with("Waits for "), "{}", row.status);

    // Another computer has another file under the same number.
    let other = tempfile::tempdir().unwrap();
    let (server, _news) = computer(other.path(), &sharing);
    app.set_alone(true).unwrap();
    app.pair(server.invite().to_string()).unwrap();
    // The download goes on once the phone may use this one.
    std::thread::sleep(Duration::from_millis(500));
    let row = app.downloads().unwrap().rows.pop().unwrap();
    assert_eq!(row.state, DownloadState::Queued, "{}", row.status);
    assert!(row.status.contains("uses a computer"), "{}", row.status);
    app.set_alone(false).unwrap();
    downloaded(&app);
    let error = app.play_work(saved.work.unwrap(), false, &opening);
    let error = error.err().unwrap().to_string();
    assert!(error.contains("another computer"), "{error}");
    app.unpair().unwrap();
    assert!(app.computer().is_none());
}

/// A film nobody played yet: the computer finds it, and the phone, which
/// may not torrent, downloads it from there.
#[test]
fn a_computer_finds_what_is_to_be_downloaded() {
    let folder = tempfile::tempdir().unwrap();
    let sharing = sharing();
    let (server, _news) = computer(folder.path(), &sharing);
    let app = phone(folder.path(), Vec::new());
    app.pair(server.invite().to_string()).unwrap();
    let title = CatalogTitle {
        status: "Released".into(),
        ..film()
    };
    let target = Target::of(&torflix_app::home::Open {
        title: TitleRef::of_catalog(&title).unwrap(),
        catalog: Some(app.0.read(move |r| r.save_catalog(&title, &[])).unwrap()),
        episode: None,
    });
    let page = app.open_title(target, Arc::new(Quiet)).unwrap();
    let said = page.download().unwrap();
    assert!(said.starts_with("Looking for a source"), "{said}");
    let until = Instant::now() + Duration::from_secs(30);
    while app.downloads().unwrap().rows.is_empty() {
        assert!(Instant::now() < until, "nothing was found");
        std::thread::sleep(Duration::from_millis(50));
    }
    downloaded(&app);
    assert!(app.downloads().unwrap().waiting.is_empty());
}

/// Two histories become one as the viewer says, and what a profile synced
/// with is kept until it has another.
#[test]
fn a_history_is_joined_as_its_viewer_says() {
    use torflix_core::policy::watch::{Checkpoint, Reason};
    use torflix_store::CatalogLink;
    use torflix_sync_client::{Client, sync_once};
    use torflix_sync_server::{Limits, Running};

    let at = |minute: u64| Checkpoint {
        position_ms: minute * 60_000,
        duration_ms: Some(7_200_000),
        completed: false,
        reason: Reason::Pause,
    };
    let watched = move |r: &torflix_store::Repo, profile, minute| {
        let id = r.save_catalog(&film(), &[])?;
        let work = r.add_local_file(Path::new("/films/Film.mkv"), 10)?;
        r.link_work(work.id, &CatalogLink { id, episode: None }, "Film")?;
        r.checkpoint(profile, work.id, 0, &at(minute)).map(drop)
    };
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("sync.db");
    let server =
        Running::start(torflix_sync_server::open(&path).unwrap(), Limits::default()).unwrap();
    let url = server.url();

    // Another device has the film at 40 minutes.
    let store = Store::spawn(Db::open_in_memory().unwrap());
    let paired = Client::new(&url, None)
        .unwrap()
        .new_space("Desktop")
        .unwrap();
    let (at_url, space, device) = (url.clone(), paired.space.clone(), paired.device);
    let theirs = store.run_blocking(move |r| {
        let profile = r.create_profile("Ada")?.id;
        watched(r, profile, 40)?;
        r.link_sync(profile, &at_url, &space, device)?;
        r.finish_review(profile, &Default::default())?;
        Ok(profile)
    });
    let theirs = theirs.unwrap();
    let client = Client::new(&url, Some(paired.credential)).unwrap();
    sync_once(&store, theirs, &client).unwrap();

    let app = phone(folder.path(), Vec::new());
    let mine = app.0.someone().unwrap();
    app.0
        .write(move |r, profile| watched(r, profile, 5))
        .unwrap();
    let code = client.invite().unwrap().code;
    app.enter_sync_code(code, Some(url.clone())).unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    let review = loop {
        if let Some(review) = app.sync_state().unwrap().reviewing {
            break review;
        }
        assert!(Instant::now() < until, "nothing to go over");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(review.differ.len(), 1);
    let film = &review.differ[0];
    assert_eq!(film.title, "Film");
    assert_ne!(film.here, film.there);
    app.finish_sync_review(vec![film.key.clone()]).unwrap();
    let position = |app: &Torflix| {
        let work = app.0.read(|r| Ok(r.works()?[0].id)).unwrap();
        app.0
            .read(move |r| r.progress(mine, work))
            .unwrap()
            .position_ms
    };
    assert_eq!(position(&app), 300_000);

    let link = || app.0.read(move |r| r.sync_link(mine)).unwrap().unwrap();
    let before = link();
    // A code nobody gave out changes nothing,
    assert!(
        app.enter_sync_code("nonsense".into(), Some(url.clone()))
            .is_err()
    );
    assert_eq!(link().device, before.device);
    // nor does joining what it is in already.
    let code = client.invite().unwrap().code;
    app.enter_sync_code(code, Some(url)).unwrap();
    assert_eq!((link().device, link().reviewing), (before.device, false));
    assert_eq!(client.devices().unwrap().len(), 2);
    assert_eq!(position(&app), 300_000);
}

/// A deleted profile takes what is its own along, and its name is free.
#[test]
fn a_profile_is_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let sharing = sharing();
    let app = phone(folder.path(), vec![sharing.peer.clone()]);
    let ada = app.0.someone().unwrap();
    let page = page(&app, &sharing);
    let key = page.view().unwrap().sources.unwrap().rows[0].key.clone();
    page.clone().play_source(key).unwrap().close();
    page.download().unwrap();
    downloaded(&app);
    let video = app.0.read(|r| Ok(r.downloads()?[0].video())).unwrap();
    assert!(video.is_file());

    // Another profile keeps the same download.
    app.create_profile("Grace".into()).unwrap();
    let grace = app.0.someone().unwrap();
    let work = app.0.read(|r| Ok(r.works()?[0].id)).unwrap();
    app.download_work(work.0).unwrap();
    app.delete_profile(ada.0).unwrap();
    assert_eq!(app.0.profile(), Some(grace));
    assert_eq!(app.downloads().unwrap().rows.len(), 1);
    assert!(video.is_file());

    app.delete_profile(grace.0).unwrap();
    assert!(app.profiles().unwrap().is_empty());
    assert!(app.0.profile().is_none() && !video.exists());
    app.create_profile("ada".into()).unwrap();
    assert!(app.downloads().unwrap().rows.is_empty());
    // What comes late for one that is gone finds nobody.
    let new = app.0.someone().unwrap();
    assert!(new != ada && new != grace);
}
