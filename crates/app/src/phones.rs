//! This computer as a server for the phones paired with it: it finds,
//! torrents and sends films for them while Torflix runs, window or not.
//!
//! What they open is torrented into a cache folder of their own, so that a
//! film the viewer has open on the computer is never filled by two engines
//! at once.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use torflix_companion::{Film, Host, Key, Options, Phone, Reach, Reply, Server, new_key};
use torflix_core::settings::{PhoneReach, Phones};
use torflix_store::Store;
use torflix_torrent::Cancel;

use crate::Config;
use crate::background::{Background, Live};
use crate::films::{self, Here, Hold, Household, Join, Profile, Setup};
use crate::platform::credentials::Credentials;
use crate::platform::power::Awake;

/// The credential names of this computer's key and of its relay's token.
pub const KEY: &str = "phones-key";
pub const RELAY: &str = "phones-relay";

/// The app may ask the viewer's sync service before it answers.
const JOIN_WAIT: Duration = Duration::from_secs(40);

/// What the window has to see to.
pub enum News {
    /// A phone paired: keep it in the settings.
    Paired(Phone),
    /// A phone wants to watch as this profile.
    Join {
        profile: i64,
        answer: mpsc::Sender<Result<Join, String>>,
    },
}

/// A device's own key, from its credential store, made the first time.
pub fn key(credentials: &mut Credentials) -> Key {
    let kept = credentials.get(KEY).and_then(|text| {
        let bytes = (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        Key::try_from(bytes).ok()
    });
    kept.unwrap_or_else(|| {
        let key = new_key();
        let text: String = key.iter().map(|b| format!("{b:02x}")).collect();
        credentials.set(KEY, &text);
        key
    })
}

/// The token of this relay. It is kept with the relay's address, so that no
/// other one is ever sent it.
pub fn relay_token(relay: &str, credentials: &Credentials) -> Option<String> {
    let saved = credentials.get(RELAY)?;
    let (of, token) = saved.split_once('\n')?;
    (of == relay && !token.is_empty()).then(|| token.to_owned())
}

pub fn save_relay_token(relay: &str, token: &str, credentials: &mut Credentials) {
    credentials.set(RELAY, &format!("{relay}\n{token}"));
}

/// How far phones look for this computer, or why that cannot be.
pub fn reach(phones: &Phones, credentials: &Credentials) -> Result<Reach, String> {
    match phones.reach {
        PhoneReach::Nearby => Ok(Reach::Nearby),
        PhoneReach::Anywhere => Ok(Reach::PublicRelays),
        PhoneReach::OwnRelay => {
            Reach::relay(&phones.relay, relay_token(&phones.relay, credentials))
        }
    }
}

/// What a phone sees this computer as.
pub fn computer_name() -> String {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(target_os = "macos")]
    let name = mac_name();
    #[cfg(not(any(windows, target_os = "macos")))]
    let name: Option<String> = None;
    let fallback = if cfg!(windows) { "Windows PC" } else { "Mac" };
    name.map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| fallback.into())
}

/// The name in System Settings. Asked of the system itself: a program that
/// is started for it would hold the app's own lock for a moment.
#[cfg(target_os = "macos")]
fn mac_name() -> Option<String> {
    use std::ffi::{CStr, c_char, c_void};
    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        fn SCDynamicStoreCopyComputerName(
            store: *const c_void,
            encoding: *mut u32,
        ) -> *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringGetCString(
            text: *const c_void,
            buffer: *mut c_char,
            size: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(object: *const c_void);
    }
    const UTF8: u32 = 0x0800_0100;
    let mut buffer = [0 as c_char; 512];
    // SAFETY: Null asks for a store of its own and for no encoding. The name
    // is ours to release, and is copied with an end into the buffer.
    unsafe {
        let name = SCDynamicStoreCopyComputerName(std::ptr::null(), std::ptr::null_mut());
        if name.is_null() {
            return None;
        }
        let copied = CFStringGetCString(name, buffer.as_mut_ptr(), buffer.len() as isize, UTF8);
        CFRelease(name);
        (copied != 0).then(|| {
            CStr::from_ptr(buffer.as_ptr())
                .to_string_lossy()
                .into_owned()
        })
    }
}

/// Everything the server works with.
pub struct Start {
    pub key: Key,
    pub reach: Reach,
    pub phones: Phones,
    pub store: Store,
    pub live: Arc<Live>,
    pub config: Config,
    pub background: Option<Background>,
}

/// Start answering the paired phones. Blocks for a moment.
pub fn start(start: Start) -> Result<(Server, async_channel::Receiver<News>), String> {
    let Start {
        key,
        reach,
        phones,
        store,
        live,
        mut config,
        background,
    } = start;
    config.cache = Some(config.folder().join("phones"));
    let hold = move || {
        let foreground = background.as_ref().map(Background::hold);
        foreground.map(|foreground| Box::new(foreground) as Hold)
    };
    let (news, receive) = async_channel::unbounded();
    let desk = Desk {
        here: Here::new(live.clone(), store.clone(), config, hold),
        live,
        store,
        news,
    };
    let options = Options {
        key,
        name: computer_name(),
        reach,
        port: phones.port,
        phones: phones.paired.into_iter().map(|phone| phone.id).collect(),
    };
    let server = Server::start(options, Arc::new(desk)).map_err(|e| format!("{e:#}"))?;
    Ok((server, receive))
}

struct Desk {
    here: Here,
    live: Arc<Live>,
    store: Store,
    news: async_channel::Sender<News>,
}

impl Host for Desk {
    fn paired(&self, phone: Phone) {
        let _ = self.news.send_blocking(News::Paired(phone));
    }

    fn talk(&self, question: Vec<u8>, reply: Reply, cancel: &Cancel) -> Result<(), String> {
        films::answer(&self.here, self, &question, reply, cancel)
    }

    fn open(&self, what: Vec<u8>, cancel: &Cancel) -> Result<Arc<dyn Film>, String> {
        let film = films::open(&self.here, &what, cancel)?;
        log::info!("A phone opened a film");
        Ok(films::holding(film, Box::new(Awake::new())))
    }
}

impl Household for Desk {
    fn setup(&self) -> Result<Setup, String> {
        let (mut profiles, last, links) = self
            .store
            .run_blocking(|r| Ok((r.profiles()?, r.last_used_profile()?, r.sync_links()?)))
            .map_err(|e| format!("{e:#}"))?;
        profiles.sort_by_key(|profile| Some(profile.id) != last);
        let device = self.live.device();
        let subtitles = self.live.subtitles();
        let sources = serde_json::to_string(&self.live.saved()).map_err(|e| e.to_string())?;
        Ok(Setup {
            tmdb: self.live.tmdb(),
            sources,
            subdl: subtitles.subdl,
            opensubtitles_login: subtitles
                .opensubtitles_login
                .map(|(user, password)| format!("{user}\n{password}")),
            archive_search: device.archive_search,
            peertube_hosts: device.peertube_hosts,
            profiles: profiles
                .into_iter()
                .map(|profile| Profile {
                    id: profile.id.0,
                    synced: links.iter().any(|link| link.profile == profile.id),
                    name: profile.name,
                })
                .collect(),
        })
    }

    fn join(&self, profile: i64) -> Result<Join, String> {
        let (answer, answered) = mpsc::channel();
        let _ = self.news.send_blocking(News::Join { profile, answer });
        answered
            .recv_timeout(JOIN_WAIT)
            .unwrap_or_else(|_| Err("Torflix on the computer did not answer".into()))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom};

    use torflix_companion::Link;
    use torflix_core::DeviceSettings;
    use torflix_core::catalog::{CatalogTitle, TitleKind};
    use torflix_core::policy::release::{Candidate, Locator, Provenance, Ranked, Tier, Verified};
    use torflix_core::policy::torrent::default_video;
    use torflix_providers::Http;
    use torflix_providers::search::{Event, Request};
    use torflix_store::Db;
    use torflix_torrent::Engine;

    use super::*;
    use crate::TMDB;
    use crate::films::{Among, Finder, There, What};
    use crate::sources::Chosen;

    fn read(film: &dyn Film, at: u64, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        let mut cursor = film.open(true).unwrap();
        cursor.seek(SeekFrom::Start(at)).unwrap();
        cursor.read_exact(&mut bytes).unwrap();
        bytes
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_mac_tells_its_name() {
        let told = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
            .unwrap();
        // A Mac may have none.
        if told.status.success() {
            let told = String::from_utf8(told.stdout).unwrap();
            assert_eq!(computer_name(), told.trim());
        }
    }

    /// A phone's evening: it pairs, is set up from the computer, has the
    /// computer choose among releases and plays the one it chose, then a
    /// file the computer's owner has.
    #[test]
    fn a_phone_plays_through_the_computer() {
        let data = tempfile::tempdir().unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../player/tests/fixtures/pattern-a.mkv");
        let video = std::fs::read(&fixture).unwrap();
        let folder = data.path().join("Film.2020.720p.WEB");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("Film.2020.720p.WEB.mkv"), &video).unwrap();
        let subtitle = b"1\n00:00:00,000 --> 00:00:01,000\nHello\n";
        std::fs::write(folder.join("Film.2020.720p.WEB.en.srt"), subtitle).unwrap();
        let listen = "127.0.0.1:0".parse().unwrap();
        let seeder = Engine::new(data.path(), Some(listen), None).unwrap();
        let torrent = data.path().join("film.torrent");
        let metainfo = seeder.seed(&folder).unwrap();
        std::fs::write(&torrent, &metainfo).unwrap();
        let hash = torflix_torrent::saved(&metainfo).unwrap().info_hash;
        let peer = seeder.listen_addr().unwrap();
        let magnet = format!("magnet:?xt=urn:btih:{hash}&x.pe={peer}");

        let store = Store::spawn(Db::open_in_memory().unwrap());
        let own = data.path().join("holiday.mkv");
        std::fs::write(&own, b"not much of a film").unwrap();
        let path = own.clone();
        let profile = store
            .run_blocking(move |r| {
                r.create_profile("Ada")?;
                let used = r.create_profile("Grace")?;
                r.use_profile(used.id)?;
                r.add_local_file(&path, 18)?;
                Ok(used.id.0)
            })
            .unwrap();
        let device = DeviceSettings {
            free_space_floor_mib: 0,
            archive_search: false,
            peertube_hosts: Vec::new(),
            ..Default::default()
        };
        let mut credentials = Credentials::session_only("a test".into());
        credentials.set(TMDB, "a token");
        credentials.set(crate::subtitles::OPENSUBTITLES_LOGIN, "ada\nsecret");
        let http = Arc::new(Http::new(None).unwrap());
        let key = key(&mut credentials);
        assert_eq!(super::key(&mut credentials), key);
        let (server, news) = start(Start {
            key,
            reach: Reach::Nearby,
            phones: Phones::default(),
            store,
            live: Arc::new(Live::new(http, &credentials, &device)),
            config: Config {
                peers: vec![seeder.listen_addr().unwrap()],
                cache: Some(data.path().join("media")),
                limit: None,
            },
            background: None,
        })
        .unwrap();

        let cancel = Cancel::new();
        let link = Link::pair(&server.invite(), &new_key(), "My phone", &cancel).unwrap();
        let News::Paired(phone) = news.recv_blocking().unwrap() else {
            panic!("it did not say that a phone paired");
        };
        assert_eq!(phone.name, "My phone");
        let there = There(link);

        let setup = there.setup(&cancel).unwrap();
        assert_eq!(setup.tmdb.as_deref(), Some("a token"));
        assert_eq!(setup.opensubtitles_login.as_deref(), Some("ada\nsecret"));
        assert!(!setup.archive_search);
        let names: Vec<_> = setup.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Grace", "Ada"]);
        let asking = there.clone();
        let join = std::thread::spawn(move || asking.join(profile, &Cancel::new()));
        let News::Join {
            profile: of,
            answer,
        } = news.recv_blocking().unwrap()
        else {
            panic!("it did not ask for the profile");
        };
        assert_eq!(of, profile);
        answer.send(Err("Not today".into())).unwrap();
        assert_eq!(join.join().unwrap(), Err("Not today".into()));

        let mut events = 0;
        there
            .search(Request::default(), Vec::new(), &cancel, &mut |event| {
                assert!(matches!(event, Event::Done));
                events += 1;
            })
            .unwrap();
        assert_eq!(events, 1);

        let listed = |locator| Candidate::new("Film 2020 720p WEB", locator, Provenance::default());
        // A phone names no files of the computer, whatever it calls them.
        let path = torrent.to_str().unwrap().to_owned();
        for locator in [Locator::File(path.clone()), Locator::Magnet(path)] {
            let error = there.resolve(&listed(locator), &cancel).unwrap_err();
            assert!(error.contains("only links"), "{error}");
        }
        let candidate = listed(Locator::Magnet(magnet));
        let resolved = there.resolve(&candidate, &cancel).unwrap();
        let file = default_video(&resolved.files).unwrap();
        let among = Among {
            candidates: vec![candidate],
            ranked: vec![Ranked {
                index: 0,
                score: 500,
                tier: Tier::Recommended,
                reasons: Vec::new(),
                notes: Vec::new(),
            }],
            title: CatalogTitle {
                kind: TitleKind::Movie,
                name: "Film".into(),
                original_name: None,
                year: Some(2020),
                original_language: None,
                overview: String::new(),
                runtime: Some(1),
                status: String::new(),
                genres: Vec::new(),
                poster: None,
                ids: Vec::new(),
                releases: Vec::new(),
                credits: Vec::new(),
                seasons: Vec::new(),
                network: None,
                timezone: None,
                videos: None,
            },
            episode: None,
        };
        let mut steps = 0;
        let Chosen::Play(picked) = there.choose(among, &cancel, &mut |_| steps += 1) else {
            panic!("nothing was chosen");
        };
        assert!(steps > 0);
        assert_eq!(picked.metainfo.info_hash, resolved.info_hash);
        assert!(matches!(picked.verified, Verified::Readable { .. }));
        let what = What::Torrent {
            metainfo: picked.metainfo.bytes,
            file,
        };
        let film = there.open(what, &cancel).unwrap();
        assert_eq!(film.size(), video.len() as u64);
        assert!(read(&*film, 0, video.len()) == video);
        let mut subtitles = Vec::new();
        film.subtitles(&cancel, &mut |subtitle| subtitles.push(subtitle));
        assert_eq!(subtitles.len(), 1);
        assert_eq!(subtitles[0].language.as_deref(), Some("en"));
        assert_eq!(subtitles[0].body, subtitle);

        let kept = there.kept(&cancel).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].size, kept[0].tmdb_id), (18, None));
        let film = there.open(kept[0].what.clone(), &cancel).unwrap();
        assert_eq!(read(&*film, 4, 4), b"much");
        drop(film);
        std::fs::remove_file(own).unwrap();
        // The computer still had it open; what it opens anew is gone.
        let error = there.open(What::File(99), &cancel).err().unwrap();
        assert!(error.contains("does not have this film"), "{error}");
    }
}
