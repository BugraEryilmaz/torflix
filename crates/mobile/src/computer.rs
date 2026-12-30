//! The computer this phone is paired with: pairing, whether it answers, and
//! the films it has.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use torflix_app::films::{Setup, There, What};
use torflix_app::home::{Open, card_id};
use torflix_app::platform::credentials::Credentials;
use torflix_app::{TMDB, phones, sources, subtitles};
use torflix_companion::{Computer, Invite, Key, Link};
use torflix_store::TitleRef;
use torflix_torrent::Cancel;

use crate::cards::Card;
use crate::core::{Change, Inner, Torflix, lock};
use crate::sync::JoinWith;
use crate::{PhoneError, Result, failed, said};

/// The credential name of the paired computer: its address may hold the
/// password of its relay.
const COMPUTER: &str = "computer";
/// One that answered this lately is not asked again whether it does.
const FRESH: Duration = Duration::from_secs(30);
/// One that did not is not waited for again for this long.
const GONE: Duration = Duration::from_secs(8);
/// How long it may take to answer: over a relay the first word takes a few
/// seconds.
const PATIENCE: Duration = Duration::from_secs(9);

/// The way to the computer.
pub(crate) struct Way {
    key: Key,
    state: Mutex<State>,
}

struct State {
    computer: Option<Computer>,
    /// Made when it is first needed: it opens a socket.
    link: Option<Link>,
    answered: Option<Instant>,
    silent: Option<(Instant, String)>,
}

impl Way {
    pub fn new(credentials: &mut Credentials) -> Self {
        let computer = credentials.get(COMPUTER);
        Self {
            key: phones::key(credentials),
            state: Mutex::new(State {
                computer: computer.and_then(|text| serde_json::from_str(&text).ok()),
                link: None,
                answered: None,
                silent: None,
            }),
        }
    }

    pub fn is_paired(&self) -> bool {
        lock(&self.state).computer.is_some()
    }

    fn link(&self) -> Result<Link> {
        let mut state = lock(&self.state);
        if let Some(link) = &state.link {
            return Ok(link.clone());
        }
        let computer = state.computer.clone();
        let computer = computer.ok_or_else(|| said("This phone is not paired with a computer"))?;
        let link = Link::new(computer, &self.key).map_err(failed)?;
        state.link = Some(link.clone());
        Ok(link)
    }

    /// The computer, if it answers. Blocks for a few seconds at most.
    pub fn reach(&self, cancel: &Cancel) -> Result<There> {
        let link = self.link()?;
        {
            let state = lock(&self.state);
            if state.answered.is_some_and(|at| at.elapsed() < FRESH) {
                return Ok(There(link));
            }
            if let Some((_, why)) = state.silent.as_ref().filter(|s| s.0.elapsed() < GONE) {
                return Err(said(why.clone()));
            }
        }
        let (enough, over) = (Cancel::new(), std::sync::mpsc::channel::<()>());
        let (stop, given_up) = (enough.clone(), cancel.clone());
        let (done, ended) = over;
        let watch = std::thread::spawn(move || {
            let until = Instant::now() + PATIENCE;
            while ended.recv_timeout(Duration::from_millis(100)).is_err() {
                if given_up.is_cancelled() || Instant::now() >= until {
                    stop.cancel();
                    break;
                }
            }
        });
        let hello = link.hello(&enough);
        let _ = done.send(());
        let _ = watch.join();
        if cancel.is_cancelled() {
            return Err(PhoneError::Cancelled);
        }
        let mut state = lock(&self.state);
        match hello {
            Ok(computer) => {
                (state.answered, state.silent) = (Some(Instant::now()), None);
                state.computer = Some(computer);
                Ok(There(link))
            }
            Err(e) => {
                let why = match enough.is_cancelled() {
                    true => "it may be asleep, or Torflix is not open there".to_owned(),
                    false => format!("{e:#}"),
                };
                (state.answered, state.silent) = (None, Some((Instant::now(), why.clone())));
                Err(said(why))
            }
        }
    }

    /// What was known of whether it answers is of the past.
    pub fn forget_state(&self) {
        let mut state = lock(&self.state);
        (state.answered, state.silent) = (None, None);
    }

    pub fn network_changed(&self) {
        self.forget_state();
        if let Some(link) = &lock(&self.state).link {
            link.network_changed();
        }
    }
}

/// How the paired computer is.
#[derive(Clone, Debug, uniffi::Record)]
pub struct ComputerState {
    pub name: String,
    pub answers: bool,
    /// How the phone reaches it, or why it does not.
    pub detail: String,
}

/// A profile of the computer, to watch as on the phone.
#[derive(Clone, Debug, uniffi::Record)]
pub struct ComputerProfile {
    pub id: i64,
    pub name: String,
    pub synced: bool,
}

#[uniffi::export]
impl Torflix {
    /// Whether text is a code a computer shows. Does not block.
    pub fn is_invitation(&self, text: String) -> bool {
        Invite::is_one(&text)
    }

    /// Pair with the computer whose code this is, and take over what it is
    /// set up with. Answers with its profiles, the one in use first.
    pub fn pair(&self, code: String) -> Result<Vec<ComputerProfile>> {
        let inner = &self.0;
        let invite: Invite = code.trim().parse().map_err(failed)?;
        let cancel = Cancel::new();
        let link =
            Link::pair(&invite, &inner.way.key, &inner.phone_name, &cancel).map_err(failed)?;
        let computer = link.computer();
        let text = serde_json::to_string(&computer).map_err(failed)?;
        lock(&inner.credentials).set(COMPUTER, &text);
        *lock(&inner.way.state) = State {
            computer: Some(computer),
            link: Some(link.clone()),
            answered: Some(Instant::now()),
            silent: None,
        };
        inner.changed(Change::Computer);
        let setup = There(link).setup(&cancel).map_err(said)?;
        inner.take_setup(&setup)?;
        inner.pump();
        inner.seek_wanted();
        Ok(profiles(setup))
    }

    /// The profiles of the paired computer. Changes nothing here.
    pub fn computer_profiles(&self) -> Result<Vec<ComputerProfile>> {
        let cancel = Cancel::new();
        let setup = self.0.way.reach(&cancel)?.setup(&cancel).map_err(said)?;
        Ok(profiles(setup))
    }

    /// Take over what the paired computer is set up with by now, as pairing
    /// did. Answers with its profiles.
    pub fn take_over(&self) -> Result<Vec<ComputerProfile>> {
        let cancel = Cancel::new();
        let setup = self.0.way.reach(&cancel)?.setup(&cancel).map_err(said)?;
        self.0.take_setup(&setup)?;
        Ok(profiles(setup))
    }

    /// Watch as this profile of the computer: the phone gets a profile of
    /// that name, whose history both share from now on. Answers with why
    /// they do not share it, if so: the phone watches as it all the same.
    pub fn watch_as(&self, profile: ComputerProfile) -> Result<Option<String>> {
        let inner = &self.0;
        let cancel = Cancel::new();
        let there = inner.way.reach(&cancel)?;
        let name = profile.name.clone();
        let mine = inner.read(move |r| {
            // As the library tells names apart: Ada is ada.
            let mut all = r.profiles()?.into_iter();
            let same = all.find(|p| p.name.eq_ignore_ascii_case(&name));
            same.map_or_else(|| r.create_profile(&name), Ok)
        })?;
        inner.use_profile(mine.id)?;
        let joined = there
            .join(profile.id, &cancel)
            .map_err(said)
            .and_then(|join| {
                let code = JoinWith::Code(join.code);
                inner.join_sync(mine.id, &join.server, code, Some(&inner.phone_name))
            });
        Ok(joined.err().map(|why| {
            format!(
                "Watching as {}, but its history is not shared: {why}",
                profile.name
            )
        }))
    }

    /// The paired computer as it was last known. Does not block.
    pub fn computer(&self) -> Option<ComputerState> {
        let state = lock(&self.0.way.state);
        let computer = state.computer.as_ref()?;
        let link = state.link.as_ref().and_then(Link::describe);
        let answers = state.answered.is_some() && link.is_some();
        let silent = state.silent.as_ref().map(|s| s.1.clone());
        Some(ComputerState {
            name: computer.name.clone(),
            answers,
            detail: link.or(silent).unwrap_or_default(),
        })
    }

    /// Ask the paired computer whether it answers.
    pub fn look_for_computer(&self) -> Option<ComputerState> {
        if !self.0.way.is_paired() {
            return None;
        }
        self.0.way.forget_state();
        if self.0.way.reach(&Cancel::new()).is_ok() {
            self.0.pump();
            self.0.seek_wanted();
        }
        self.0.changed(Change::Computer);
        self.computer()
    }

    /// Forget the paired computer. The computer still lists the phone until
    /// it is removed there.
    pub fn unpair(&self) -> Result<()> {
        lock(&self.0.credentials).delete(COMPUTER).map_err(said)?;
        let link = {
            let mut state = lock(&self.0.way.state);
            state.computer = None;
            (state.answered, state.silent) = (None, None);
            state.link.take()
        };
        // Stops its connection, which is not for the main thread.
        drop(link);
        self.0.changed(Change::Computer);
        Ok(())
    }

    /// What the computer has all of. Empty without one that answers.
    pub fn computer_films(&self) -> Result<Vec<Card>> {
        let inner = &self.0;
        if !inner.way.is_paired() {
            return Ok(Vec::new());
        }
        let cancel = Cancel::new();
        let kept = inner.way.reach(&cancel)?.kept(&cancel).map_err(said)?;
        let mut cards = Vec::new();
        for (at, film) in kept.into_iter().enumerate() {
            let what = match (film.what, film.source) {
                // By its torrent, so that the phone can keep it as the
                // title's source.
                (What::Download(_), Some((info_hash, file))) => Copy::Torrent { info_hash, file },
                (What::File(id), _) => Copy::File {
                    id,
                    size: film.size,
                },
                _ => continue,
            };
            let episode = film.episode.map(|(s, e)| format!("S{s} E{e}"));
            let title = film.kind.zip(film.tmdb_id).map(|(kind, tmdb_id)| TitleRef {
                kind,
                tmdb_id,
                name: film.title.clone(),
                year: film.year,
                overview: String::new(),
                poster: film.poster.clone(),
                genres: Vec::new(),
            });
            let year = film.year.map(|y| y.to_string());
            let detail = episode.or(year).unwrap_or_default();
            let size = torflix_app::words::size(film.size);
            let open = title.map(|title| Open {
                title,
                catalog: None,
                episode: film.episode,
            });
            let id = match &open {
                Some(open) => card_id(15, open.title.key(), film.episode),
                None => card_id(
                    16,
                    (torflix_core::catalog::TitleKind::Movie, at as u64),
                    None,
                ),
            };
            let mut card = Card::of(&torflix_app::home::Work {
                id,
                work: None,
                title: film.title.clone().into(),
                detail: match detail.is_empty() {
                    true => size.into(),
                    false => format!("{detail} · {size}").into(),
                },
                caption: None,
                source: None,
                provisional: false,
                played: 0.,
                duration: None,
                watched: false,
                open,
                artwork: film.poster,
                suggestion: false,
                badge: None,
                copy: None,
                left_of_series: None,
            });
            card.kept = Some(postcard::to_stdvec(&(what, film.title)).map_err(failed)?);
            cards.push(card);
        }
        Ok(cards)
    }
}

/// How a film the computer has is opened, and saved here.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Copy {
    Torrent { info_hash: String, file: usize },
    File { id: i64, size: u64 },
}

fn profiles(setup: Setup) -> Vec<ComputerProfile> {
    let profiles = setup.profiles.into_iter();
    profiles
        .map(|p| ComputerProfile {
            id: p.id,
            name: p.name,
            synced: p.synced,
        })
        .collect()
}

impl Inner {
    /// Set the phone up as the computer is. What the phone has and the
    /// computer lacks stays.
    fn take_setup(&self, setup: &Setup) -> Result<()> {
        {
            let mut credentials = lock(&self.credentials);
            let mut keep = |name: &str, value: &Option<String>| {
                if let Some(value) = value.as_ref().filter(|v| !v.trim().is_empty()) {
                    credentials.set(name, value);
                }
            };
            keep(TMDB, &setup.tmdb);
            keep(subtitles::SUBDL, &setup.subdl);
            keep(subtitles::OPENSUBTITLES_LOGIN, &setup.opensubtitles_login);
            let theirs = serde_json::from_str::<sources::Saved>(&setup.sources);
            if let Ok(saved) = theirs
                && saved != sources::Saved::default()
            {
                saved.save(&mut credentials);
            }
        }
        let (archive, hosts) = (setup.archive_search, setup.peertube_hosts.clone());
        self.change_device(move |device| {
            device.archive_search = archive;
            device.peertube_hosts = hosts;
        })
    }
}
