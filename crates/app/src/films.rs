//! Finding a film and opening it for a player that takes its bytes: by this
//! device itself ([`Here`]), or by Torflix on a computer this phone is
//! paired with ([`There`]). Both are a [`Finder`], and whoever uses one need
//! not care which it is.
//!
//! The computer answers a phone with its own [`Here`], through [`answer`]:
//! its indexers, its connection and its finished downloads, and none of the
//! phone's battery.

use std::any::Any;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use torflix_companion::{
    Cursor, Figures, FileFilm, Film, Halt, Link, Reply, Subtitle, TorrentFilm,
};
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind};
use torflix_core::policy::download::State;
use torflix_core::policy::release::{Candidate, Locator, Ranked, Verified};
use torflix_core::{WorkId, WorkKind};
use torflix_providers::search::{Event as Found, Request};
use torflix_store::Store;
use torflix_torrent::{Cache, Cancel, Engine, Metainfo};

use crate::background::Live;
use crate::sources::{self, Chosen, Fetch, Step};
use crate::{Config, torrents};

/// What a film is opened from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum What {
    /// One file of a torrent, by the torrent's metadata.
    Torrent { metainfo: Vec<u8>, file: usize },
    /// A finished download in the library of whoever opens it.
    Download(i64),
    /// A file of its owner's in that library.
    File(i64),
}

/// Releases to choose the one to play from.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Among {
    pub candidates: Vec<Candidate>,
    pub ranked: Vec<Ranked>,
    pub title: CatalogTitle,
    pub episode: Option<CatalogEpisode>,
}

/// A film a computer has all of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub what: What,
    /// The film's or the show's title, or what its owner calls it.
    pub title: String,
    pub kind: Option<TitleKind>,
    pub tmdb_id: Option<u64>,
    pub year: Option<i32>,
    pub poster: Option<String>,
    pub episode: Option<(u32, u32)>,
    pub size: u64,
    /// The torrent and file it was downloaded from.
    pub source: Option<(String, usize)>,
}

/// Everything here blocks.
pub trait Finder: Send + Sync {
    /// Search the enabled providers but those named in `skip`, and tell
    /// `heard` what each found as it answers.
    fn search(
        &self,
        request: Request,
        skip: Vec<String>,
        cancel: &Cancel,
        heard: &mut dyn FnMut(Found),
    ) -> Result<(), String>;

    /// See [`sources::choose_to_play`].
    fn choose(&self, among: Among, cancel: &Cancel, step: &mut dyn FnMut(Step)) -> Chosen;

    /// See [`sources::resolve`].
    fn resolve(&self, candidate: &Candidate, cancel: &Cancel) -> Result<Metainfo, String>;

    /// See [`sources::verify_to_play`].
    fn verify(
        &self,
        metainfo: &Metainfo,
        file: usize,
        needed_bps: Option<u64>,
        cancel: &Cancel,
    ) -> Verified;

    fn open(&self, what: What, cancel: &Cancel) -> Result<Arc<dyn Film>, String>;
}

/// Whatever holds other transfers back for as long as it is kept.
pub type Hold = Box<dyn Any + Send + Sync>;

/// This device finds and opens films by itself.
pub struct Here {
    live: Arc<Live>,
    store: Store,
    config: Config,
    /// Makes the preparations give way.
    hold: Box<dyn Fn() -> Option<Hold> + Send + Sync>,
    /// The engines of the films that are open, by their torrents. Two
    /// episodes of one season pack are two films of one engine: two engines
    /// never fill the same place in the cache.
    engines: Mutex<Vec<(String, Weak<Engine>, Cache)>>,
}

impl Here {
    pub fn new(
        live: Arc<Live>,
        store: Store,
        config: Config,
        hold: impl Fn() -> Option<Hold> + Send + Sync + 'static,
    ) -> Self {
        Self {
            live,
            store,
            config,
            hold: Box::new(hold),
            engines: Mutex::default(),
        }
    }

    fn limit(&self) -> u64 {
        let device = self.live.device();
        self.config.limit.unwrap_or(device.cache_limit_mib)
    }

    /// The films it has all of: finished downloads and its owner's files.
    pub fn kept(&self) -> Result<Vec<Kept>, String> {
        let kept = self.store.run_blocking(|r| {
            let titles = r.work_titles()?;
            let mut kept = Vec::new();
            let mut add = |work: Option<WorkId>, name: &str, what, size, source| {
                let known = work.and_then(|work| titles.get(&work));
                let title = known.map(|(_, title)| title);
                kept.push(Kept {
                    what,
                    title: title.map_or(name, |t| &t.name).to_owned(),
                    kind: title.map(|t| t.kind),
                    tmdb_id: title.map(|t| t.tmdb_id).filter(|id| *id != 0),
                    year: title.and_then(|t| t.year),
                    poster: title.and_then(|t| t.poster.clone()),
                    episode: known.and_then(|(link, _)| link.episode),
                    size,
                    source,
                });
            };
            for download in r.downloads()? {
                if download.state == State::Complete {
                    let what = What::Download(download.id);
                    let source = Some((download.info_hash.clone(), download.file));
                    add(download.work, &download.title, what, download.size, source);
                }
            }
            for work in r.works()? {
                if let WorkKind::LocalFile { size, .. } = &work.kind {
                    let what = What::File(work.id.0);
                    add(Some(work.id), &work.title, what, *size, None);
                }
            }
            Ok(kept)
        });
        kept.map_err(|e| format!("{e:#}"))
    }

    /// A torrent of the library, by its hash.
    pub fn saved(&self, info_hash: String) -> Result<Metainfo, String> {
        let bytes = self.store.run_blocking(move |r| r.metainfo(&info_hash));
        let bytes = bytes.map_err(|e| format!("{e:#}"))?;
        torflix_torrent::saved(&bytes).map_err(torrents::describe)
    }

    /// The finished download of file `file` of a torrent, or the one with
    /// this number.
    fn download(&self, which: Result<i64, (String, usize)>) -> Result<Option<FileFilm>, String> {
        let download = self
            .store
            .run_blocking(move |r| match which {
                Ok(id) => r.download(id),
                Err((hash, file)) => r.download_of(&hash, file),
            })
            .map_err(|e| format!("{e:#}"))?;
        let Some(download) = download.filter(|d| d.state == State::Complete && d.present()) else {
            return Ok(None);
        };
        let subtitles = download.files.iter().filter(|f| f.kind == "subtitle");
        let subtitles = subtitles
            .map(|f| (download.dir().join(&f.name), f.language.clone()))
            .collect();
        FileFilm::open(&download.video(), subtitles)
            .map(Some)
            .map_err(|e| format!("{e:#}"))
    }

    fn file(&self, work: i64) -> Result<FileFilm, String> {
        let work = self
            .store
            .run_blocking(move |r| r.work(WorkId(work)))
            .map_err(|e| format!("{e:#}"))?;
        let path: PathBuf = match work.map(|w| w.kind) {
            Some(WorkKind::LocalFile { path, .. }) => path,
            _ => return Err(GONE.into()),
        };
        FileFilm::open(&path, Vec::new()).map_err(|_| GONE.into())
    }

    /// The engine that has this torrent, or a new one.
    fn engine(&self, info_hash: &str) -> Result<(Arc<Engine>, Cache, Option<Hold>), String> {
        let device = self.live.device();
        // An engine that runs may be from before they were turned off.
        if !device.torrents_allowed && self.config.peers.is_empty() {
            return Err(torrents::NOT_ALLOWED.into());
        }
        let mut engines = self.engines.lock().unwrap();
        engines.retain(|(_, engine, _)| engine.strong_count() > 0);
        let open = engines.iter().find_map(|(hash, engine, cache)| {
            (hash == info_hash).then(|| Some((engine.upgrade()?, cache.clone())))?
        });
        if let Some((engine, cache)) = open {
            return Ok((engine, cache, None));
        }
        // The one that chose it a moment ago goes on with it: it has the
        // peers, and the start of the film.
        let running = sources::take_over(&self.config.folder(), info_hash);
        let (engine, cache, keep) = match running {
            Some(running) => (running.engine, running.cache, running.keep),
            None => {
                let (engine, cache) = torrents::session(&self.config, &device, self.limit())?;
                (engine, cache, None)
            }
        };
        let engine = Arc::new(engine);
        engines.push((info_hash.into(), Arc::downgrade(&engine), cache.clone()));
        // It ends by itself once the film's own reader is there.
        let keep = keep.map(|keep| Box::new(Mutex::new(keep)) as Hold);
        Ok((engine, cache, keep))
    }
}

const GONE: &str = "The computer does not have this film any more";

impl Finder for Here {
    fn search(
        &self,
        request: Request,
        skip: Vec<String>,
        cancel: &Cancel,
        heard: &mut dyn FnMut(Found),
    ) -> Result<(), String> {
        for event in self.live.searching(request, skip) {
            if cancel.is_cancelled() {
                break;
            }
            let last = matches!(event, Found::Done);
            heard(event);
            if last {
                break;
            }
        }
        Ok(())
    }

    fn choose(&self, among: Among, cancel: &Cancel, step: &mut dyn FnMut(Step)) -> Chosen {
        let hold = (self.hold)().map(|hold| hold as Box<dyn Any + Send>);
        let device = self.live.device();
        let fetch = Fetch {
            http: self.live.http(),
            config: &self.config,
            device: &device,
            limit: self.limit(),
            patient: false,
        };
        sources::choose_to_play(
            &among.candidates,
            &among.ranked,
            &among.title,
            among.episode.as_ref(),
            &fetch,
            cancel,
            hold,
            step,
        )
    }

    fn resolve(&self, candidate: &Candidate, cancel: &Cancel) -> Result<Metainfo, String> {
        let http = self.live.http();
        sources::resolve(candidate, http, &self.config, &self.live.device(), cancel)
    }

    fn verify(
        &self,
        metainfo: &Metainfo,
        file: usize,
        needed_bps: Option<u64>,
        cancel: &Cancel,
    ) -> Verified {
        if metainfo.files.len() <= file {
            return Verified::Failed("It has no such file".into());
        }
        let hold = (self.hold)().map(|hold| hold as Box<dyn Any + Send>);
        sources::verify_to_play(
            metainfo,
            file,
            needed_bps,
            &self.config,
            &self.live.device(),
            self.limit(),
            cancel,
            hold,
        )
    }

    fn open(&self, what: What, cancel: &Cancel) -> Result<Arc<dyn Film>, String> {
        let (metainfo, file) = match what {
            What::Download(id) => {
                let film = self.download(Ok(id))?.ok_or(GONE)?;
                return Ok(Arc::new(film));
            }
            What::File(work) => return Ok(Arc::new(self.file(work)?)),
            What::Torrent { metainfo, file } => (metainfo, file),
        };
        let torrent = torflix_torrent::saved(&metainfo).map_err(torrents::describe)?;
        if let Some(film) = self.download(Err((torrent.info_hash.clone(), file)))? {
            return Ok(Arc::new(film));
        }
        let hold = (self.hold)();
        let (engine, cache, keep) = self.engine(&torrent.info_hash)?;
        let peers = self.config.peers.clone();
        let film = TorrentFilm::open(engine, cache, metainfo, file, peers, cancel)
            .map_err(torrents::describe)?;
        drop(keep);
        let floor = self.live.device().free_space_floor_mib;
        Ok(Arc::new(Holding {
            film: Arc::new(film),
            space: Some((self.config.folder(), floor.saturating_mul(1 << 20))),
            _hold: hold,
        }))
    }
}

/// `film`, which keeps `hold` for as long as it is open.
pub fn holding(film: Arc<dyn Film>, hold: Hold) -> Arc<dyn Film> {
    Arc::new(Holding {
        film,
        space: None,
        _hold: Some(hold),
    })
}

struct Holding {
    film: Arc<dyn Film>,
    /// Where it is torrented to, and how many bytes stay free there.
    space: Option<(PathBuf, u64)>,
    _hold: Option<Hold>,
}

/// Free space is looked at this often while a torrent is read.
const SPACE_CHECK: Duration = Duration::from_secs(5);

/// Stops reading, and with it the transfer, before the disk is full.
struct Sparing {
    cursor: Box<dyn Cursor>,
    space: (PathBuf, u64),
    checked: Instant,
}

impl Read for Sparing {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.checked.elapsed() >= SPACE_CHECK {
            torrents::check_space(&self.space.0, self.space.1).map_err(std::io::Error::other)?;
            self.checked = Instant::now();
        }
        self.cursor.read(buf)
    }
}

impl Seek for Sparing {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.cursor.seek(to)
    }
}

impl Cursor for Sparing {
    fn halt(&self) -> Halt {
        self.cursor.halt()
    }
}

impl Film for Holding {
    fn name(&self) -> &str {
        self.film.name()
    }

    fn size(&self) -> u64 {
        self.film.size()
    }

    fn open(&self, main: bool) -> anyhow::Result<Box<dyn Cursor>> {
        let cursor = self.film.open(main)?;
        Ok(match &self.space {
            Some(space) => Box::new(Sparing {
                cursor,
                space: space.clone(),
                checked: Instant::now(),
            }),
            None => cursor,
        })
    }

    fn figures(&self, starving: bool) -> Figures {
        self.film.figures(starving)
    }

    fn subtitles(&self, cancel: &Cancel, found: &mut dyn FnMut(Subtitle)) {
        self.film.subtitles(cancel, found);
    }
}

/// What a phone asks the computer beside films' bytes.
#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    /// Answered by [`Answer::Found`].
    Search { request: Request, skip: Vec<String> },
    /// Answered by [`Answer::Step`] and then [`Answer::Chosen`].
    Choose(Box<Among>),
    /// Answered by [`Answer::Torrent`].
    Resolve(Box<Candidate>),
    /// Answered by [`Answer::Verified`].
    Verify {
        metainfo: Metainfo,
        file: usize,
        needed_bps: Option<u64>,
    },
    /// Answered by [`Answer::Kept`].
    Kept,
    /// The torrent a finished download came from, for the phone to keep it
    /// as the title's source. Answered by [`Answer::Torrent`].
    Saved { info_hash: String },
    /// Answered by [`Answer::Setup`].
    Setup,
    /// Let the phone watch as this profile, by its number there. Answered
    /// by [`Answer::Join`].
    Join { profile: i64 },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    Found(Found),
    Step(Step),
    Chosen(Box<Chosen>),
    Torrent(Metainfo),
    Verified(Verified),
    Kept(Vec<Kept>),
    Setup(Box<Setup>),
    Join(Join),
}

/// What spares the viewer from setting the phone up by hand.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub tmdb: Option<String>,
    /// [`sources::Saved`] as it is kept.
    pub sources: String,
    pub subdl: Option<String>,
    pub opensubtitles_login: Option<String>,
    pub archive_search: bool,
    pub peertube_hosts: Vec<String>,
    /// The profiles of the computer, with the one in use first.
    pub profiles: Vec<Profile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: i64,
    pub name: String,
    /// Watch sync is on for it.
    pub synced: bool,
}

/// How a phone joins a profile's watch sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Join {
    pub server: String,
    /// The one-time code another device gives out.
    pub code: String,
    pub name: String,
}

/// What only the app around the [`Finder`] knows.
pub trait Household: Send + Sync {
    fn setup(&self) -> Result<Setup, String>;
    fn join(&self, profile: i64) -> Result<Join, String>;
}

/// A phone names a torrent by a link: anything else would be read as a file
/// of this computer.
fn by_link(candidate: &Candidate) -> Result<(), String> {
    let linked = candidate.locators.iter().all(|locator| match locator {
        Locator::Magnet(link) => link.starts_with("magnet:"),
        Locator::Torrent(_) => true,
        Locator::File(_) => false,
    });
    match linked {
        true => Ok(()),
        false => Err("The computer takes only links from a phone".into()),
    }
}

/// Answer a phone's question. See [`torflix_companion::Host::talk`].
pub fn answer(
    here: &Here,
    household: &dyn Household,
    question: &[u8],
    reply: Reply,
    cancel: &Cancel,
) -> Result<(), String> {
    let mut say = |answer: Answer| match postcard::to_stdvec(&answer) {
        Ok(bytes) => {
            if !reply(bytes) {
                cancel.cancel();
            }
        }
        Err(e) => log::error!("Cannot write an answer for the phone: {e}"),
    };
    let question = postcard::from_bytes(question)
        .map_err(|_| "Update Torflix on the computer and on the phone: they do not match")?;
    match question {
        Ask::Search { request, skip } => here.search(request, skip, cancel, &mut |found| {
            say(Answer::Found(found));
        })?,
        Ask::Choose(among) => {
            let ranked = among.ranked.iter();
            if ranked.max_by_key(|r| r.index).map_or(0, |r| r.index + 1) > among.candidates.len() {
                return Err("The question makes no sense".into());
            }
            among.candidates.iter().try_for_each(by_link)?;
            let chosen = here.choose(*among, cancel, &mut |step| say(Answer::Step(step)));
            say(Answer::Chosen(Box::new(chosen)));
        }
        Ask::Resolve(candidate) => {
            by_link(&candidate)?;
            say(Answer::Torrent(here.resolve(&candidate, cancel)?));
        }
        Ask::Verify {
            metainfo,
            file,
            needed_bps,
        } => say(Answer::Verified(
            here.verify(&metainfo, file, needed_bps, cancel),
        )),
        Ask::Kept => say(Answer::Kept(here.kept()?)),
        Ask::Saved { info_hash } => say(Answer::Torrent(here.saved(info_hash)?)),
        Ask::Setup => say(Answer::Setup(Box::new(household.setup()?))),
        Ask::Join { profile } => say(Answer::Join(household.join(profile)?)),
    }
    Ok(())
}

/// Open the film a phone asks for. See [`torflix_companion::Host::open`].
pub fn open(here: &Here, what: &[u8], cancel: &Cancel) -> Result<Arc<dyn Film>, String> {
    let what = postcard::from_bytes(what).map_err(|_| "The question makes no sense")?;
    here.open(what, cancel)
}

/// A computer finds and opens films for this phone.
#[derive(Clone)]
pub struct There(pub Link);

const ODD: &str = "The computer gave an answer that does not fit";

impl There {
    fn ask(&self, ask: &Ask, cancel: &Cancel, heard: &mut dyn FnMut(Answer)) -> Result<(), String> {
        let question = postcard::to_stdvec(ask).map_err(|e| e.to_string())?;
        let mut odd = false;
        self.0
            .talk(
                question,
                cancel,
                &mut |part| match postcard::from_bytes(&part) {
                    Ok(answer) => heard(answer),
                    Err(_) => odd = true,
                },
            )
            .map_err(torrents::describe)?;
        if odd { Err(ODD.into()) } else { Ok(()) }
    }

    /// The one answer to a question that has one.
    fn one<T>(
        &self,
        ask: &Ask,
        cancel: &Cancel,
        fits: impl Fn(Answer) -> Option<T>,
    ) -> Result<T, String> {
        let mut found = None;
        self.ask(ask, cancel, &mut |answer| found = fits(answer))?;
        found.ok_or_else(|| ODD.into())
    }

    /// The films the computer has all of.
    pub fn kept(&self, cancel: &Cancel) -> Result<Vec<Kept>, String> {
        self.one(&Ask::Kept, cancel, |answer| match answer {
            Answer::Kept(kept) => Some(kept),
            _ => None,
        })
    }

    /// The torrent a download of the computer came from.
    pub fn saved(&self, info_hash: String, cancel: &Cancel) -> Result<Metainfo, String> {
        self.one(&Ask::Saved { info_hash }, cancel, |answer| match answer {
            Answer::Torrent(metainfo) => Some(metainfo),
            _ => None,
        })
    }

    pub fn setup(&self, cancel: &Cancel) -> Result<Setup, String> {
        self.one(&Ask::Setup, cancel, |answer| match answer {
            Answer::Setup(setup) => Some(*setup),
            _ => None,
        })
    }

    pub fn join(&self, profile: i64, cancel: &Cancel) -> Result<Join, String> {
        self.one(&Ask::Join { profile }, cancel, |answer| match answer {
            Answer::Join(join) => Some(join),
            _ => None,
        })
    }
}

impl Finder for There {
    fn search(
        &self,
        request: Request,
        skip: Vec<String>,
        cancel: &Cancel,
        heard: &mut dyn FnMut(Found),
    ) -> Result<(), String> {
        self.ask(&Ask::Search { request, skip }, cancel, &mut |answer| {
            if let Answer::Found(found) = answer {
                heard(found);
            }
        })
    }

    fn choose(&self, among: Among, cancel: &Cancel, step: &mut dyn FnMut(Step)) -> Chosen {
        let mut chosen = None;
        let asked = self.ask(
            &Ask::Choose(Box::new(among)),
            cancel,
            &mut |answer| match answer {
                Answer::Step(next) => step(next),
                Answer::Chosen(it) => chosen = Some(*it),
                _ => {}
            },
        );
        match (asked, chosen) {
            _ if cancel.is_cancelled() => Chosen::Cancelled,
            (Ok(()), Some(chosen)) => chosen,
            (Err(why), _) => Chosen::Nothing(why),
            (Ok(()), None) => Chosen::Nothing(ODD.into()),
        }
    }

    fn resolve(&self, candidate: &Candidate, cancel: &Cancel) -> Result<Metainfo, String> {
        let ask = Ask::Resolve(Box::new(candidate.clone()));
        self.one(&ask, cancel, |answer| match answer {
            Answer::Torrent(metainfo) => Some(metainfo),
            _ => None,
        })
    }

    fn verify(
        &self,
        metainfo: &Metainfo,
        file: usize,
        needed_bps: Option<u64>,
        cancel: &Cancel,
    ) -> Verified {
        let ask = Ask::Verify {
            metainfo: metainfo.clone(),
            file,
            needed_bps,
        };
        self.one(&ask, cancel, |answer| match answer {
            Answer::Verified(verified) => Some(verified),
            _ => None,
        })
        .unwrap_or_else(Verified::Failed)
    }

    fn open(&self, what: What, cancel: &Cancel) -> Result<Arc<dyn Film>, String> {
        let what = postcard::to_stdvec(&what).map_err(|e| e.to_string())?;
        let film = self.0.open(what, cancel).map_err(torrents::describe)?;
        Ok(Arc::new(film))
    }
}
