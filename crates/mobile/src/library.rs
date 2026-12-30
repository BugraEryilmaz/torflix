//! Home, the search and the profiles.

use std::path::PathBuf;

use torflix_app::background::Command;
use torflix_app::home::{self, Source};
use torflix_app::{downloads, matching, torrents};
use torflix_core::policy::torrent::videos;
use torflix_core::settings::GENRES;
use torflix_core::{ProfileId, model};
use torflix_providers::meta;
use torflix_providers::search::manual;
use torflix_torrent::Cancel;

use crate::cards::{Card, Target};
use crate::core::{Change, Inner, Torflix, lock};
use crate::{PhoneError, Result, failed, said};

#[derive(Clone, Debug, uniffi::Record)]
pub struct Shelf {
    pub title: String,
    pub cards: Vec<Card>,
}

/// A question Home asks of its own accord.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Question {
    pub ask: String,
    /// The title to rate, or the series to follow.
    pub target: Target,
    pub rate: bool,
    pub season: Option<u32>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Home {
    pub shelves: Vec<Shelf>,
    pub question: Option<Question>,
    /// Notifications that were not read yet.
    pub unread: u32,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Someone {
    pub id: i64,
    pub name: String,
    pub current: bool,
    /// It shares its history through watch sync.
    pub synced: bool,
}

/// A page of a search.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Found {
    pub cards: Vec<Card>,
    /// There may be another page.
    pub more: bool,
}

/// What a link or a `.torrent` file holds, to add it to the library.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Torrent {
    pub name: String,
    pub videos: Vec<Video>,
    pub(crate) metainfo: Vec<u8>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Video {
    /// Its place in the torrent.
    pub file: u32,
    pub name: String,
    pub size: String,
    /// The name it would have in the library.
    pub title: String,
}

/// What a file's name says it is.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Guess {
    pub name: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// Files of the same show that would be matched with it.
    pub others: u32,
}

fn kind(series: Option<bool>) -> Option<torflix_providers::Kind> {
    series.map(|series| match series {
        true => torflix_providers::Kind::Series,
        false => torflix_providers::Kind::Movie,
    })
}

fn listed(found: meta::Found) -> Found {
    Found {
        more: !found.hits.is_empty(),
        cards: found.hits.iter().map(Card::hit).collect(),
    }
}

#[uniffi::export]
impl Torflix {
    pub fn profiles(&self) -> Result<Vec<Someone>> {
        let current = self.0.profile();
        let (profiles, links) = self.0.read(|r| Ok((r.profiles()?, r.sync_links()?)))?;
        Ok(profiles
            .into_iter()
            .map(|p| Someone {
                id: p.id.0,
                current: Some(p.id) == current,
                synced: links.iter().any(|link| link.profile == p.id),
                name: p.name,
            })
            .collect())
    }

    /// Make a profile and use it.
    pub fn create_profile(&self, name: String) -> Result<()> {
        let name = model::profile_name(&name).map_err(said)?;
        let made = self.0.read(move |r| r.create_profile(&name))?;
        self.0.use_profile(made.id)
    }

    pub fn use_profile(&self, id: i64) -> Result<()> {
        self.0.use_profile(ProfileId(id))
    }

    /// Delete a profile with its history, lists and downloads on this phone.
    /// Other devices keep what they share with it. When it was the one in
    /// use, nobody is watching until another is chosen.
    pub fn delete_profile(&self, id: i64) -> Result<()> {
        let (inner, id) = (&self.0, ProfileId(id));
        inner.leave_sync(id)?;
        // One that another profile keeps as well goes on.
        let own = inner.read(|r| r.downloads())?.into_iter();
        let mut own = own.filter(|d| d.owners == [id]);
        let stopping = own.find(|d| inner.stop_job(d.id, Some(id))).map(|d| d.id);
        for gone in inner.read(move |r| downloads::delete_profile(r, id, stopping))? {
            if let Err(e) = downloads::delete_files(&gone) {
                log::warn!("Files of a deleted profile stay: {e}");
            }
        }
        if inner.profile() == Some(id) {
            let mut state = lock(&inner.state);
            (state.profile, state.settings) = Default::default();
            drop(state);
            inner.background.set_profile(None);
        }
        inner.background.send(Command::Reconcile);
        inner.changed(Change::Downloads);
        inner.changed(Change::Library);
        inner.changed(Change::Settings);
        Ok(())
    }

    /// Home's shelves, as they are saved.
    pub fn home(&self) -> Result<Home> {
        let profile = self.0.someone()?;
        let (saved, unread) = self.0.read(move |r| {
            let saved = home::load_saved(r, profile, false)?;
            Ok((saved, r.unread_notifications(profile)?))
        })?;
        let rate = saved.unrated.as_ref().map(|of| Question {
            ask: match of.season {
                Some(season) => format!("How is “{}” after season {season}?", of.title.name),
                None => format!("How was “{}”?", of.title.name),
            },
            target: Target::of(&home::Open {
                title: of.title.clone(),
                catalog: Some(of.catalog),
                episode: None,
            }),
            rate: true,
            season: of.season,
        });
        let follow = || {
            let (catalog, name) = saved.follow_offers.first()?.clone();
            let id = catalog;
            let title = self.0.read(move |r| r.catalog(id)).ok()??;
            Some(Question {
                ask: format!("Follow “{name}” and hear of its new episodes?"),
                target: Target::of(&home::Open {
                    title: torflix_store::TitleRef::of_catalog(&title.title)?,
                    catalog: Some(catalog),
                    episode: None,
                }),
                rate: false,
                season: None,
            })
        };
        let question = rate.or_else(follow);
        let shelves = home::shelves(&saved, 0).into_iter();
        Ok(Home {
            shelves: shelves
                .map(|shelf| Shelf {
                    title: shelf
                        .called
                        .map_or_else(|| shelf.title.to_owned(), |called| called.to_string()),
                    cards: shelf.works.iter().map(Card::of).collect(),
                })
                .filter(|shelf| !shelf.cards.is_empty())
                .collect(),
            question,
            unread: unread as u32,
        })
    }

    /// Everything saved, the way Home's Library shelf has it but with every
    /// episode.
    pub fn library(&self) -> Result<Vec<Card>> {
        let profile = self.0.someone()?;
        let saved = self.0.read(move |r| home::load_saved(r, profile, false))?;
        let shelves = home::shelves(&saved, 0);
        let library = shelves.iter().filter(|shelf| shelf.title == "Library");
        let works = library.flat_map(|shelf| shelf.works.iter().chain(&shelf.folded));
        Ok(works.map(Card::of).collect())
    }

    /// Do not ask Home's question again.
    pub fn decline(&self, question: Question) -> Result<()> {
        let title = question.target;
        let Some(catalog) = title.catalog else {
            return Ok(());
        };
        self.0.write(move |r, profile| match question.rate {
            true => r.decline_rating(profile, catalog, question.season),
            false => r.decline_follow(profile, catalog),
        })
    }

    /// Search TMDB for movies and series. `series` asks for one of them
    /// only, and pages count from 1.
    pub fn search(&self, text: String, series: Option<bool>, page: u32) -> Result<Found> {
        let key = self.0.tmdb()?;
        meta::search(&self.0.http, &key, text.trim(), kind(series), page)
            .map(listed)
            .map_err(failed)
    }

    /// The genres the catalog can be browsed by. Does not block.
    pub fn genres(&self) -> Vec<String> {
        GENRES.iter().map(|genre| genre.to_string()).collect()
    }

    pub fn browse(&self, genre: String, series: Option<bool>, page: u32) -> Result<Found> {
        let key = self.0.tmdb()?;
        meta::browse_genre(&self.0.http, &key, &genre, kind(series), page)
            .map(listed)
            .map_err(failed)
    }

    /// The file of a poster, fetched the first time.
    pub fn poster(&self, path: String) -> Option<String> {
        let folder = self.0.paths.cache.join("artwork");
        let file = home::poster(&self.0.http, &folder, &path)?;
        Some(file.to_str()?.to_owned())
    }

    /// Read what a magnet link or a `.torrent` address holds.
    pub fn read_link(&self, link: String, opening: &Opening) -> Result<Torrent> {
        let candidate = manual(link.trim());
        let candidate = candidate
            .ok_or_else(|| said("That is neither a magnet link nor a .torrent address"))?;
        let (finder, _) = self.0.finder(&opening.cancel)?;
        let metainfo = finder.resolve(&candidate, &opening.cancel);
        opening.ended()?;
        described(&metainfo.map_err(said)?)
    }

    /// Read a `.torrent` file.
    pub fn read_torrent(&self, bytes: Vec<u8>) -> Result<Torrent> {
        described(&torflix_torrent::saved(&bytes).map_err(failed)?)
    }

    /// Save one video of a torrent in the library, under the title its name
    /// tells. Answers with its number there.
    pub fn add_torrent(&self, torrent: Torrent, file: u32) -> Result<i64> {
        let metainfo = torflix_torrent::saved(&torrent.metainfo).map_err(failed)?;
        let file = file as usize;
        let new = torrents::chosen(&metainfo, file).ok_or_else(|| said("It has no such file"))?;
        let title = torrents::suggested_title(&metainfo, file);
        let work = self
            .0
            .read(move |r| Ok(r.add_torrent(&new, &title, true)?.work().id))?;
        self.0.changed(Change::Library);
        Ok(work.0)
    }

    /// Add a video of the app's folder in Files to the library.
    pub fn add_file(&self, path: String) -> Result<i64> {
        let path = PathBuf::from(path);
        let size = std::fs::metadata(&path).map_err(failed)?.len();
        let work = self
            .0
            .read(move |r| Ok(r.add_local_file(&path, size)?.id))?;
        self.0.changed(Change::Library);
        Ok(work.0)
    }

    /// What the name of a library title's file says it is.
    pub fn guess(&self, work: i64) -> Result<Guess> {
        let profile = self.0.someone()?;
        let work = torflix_core::WorkId(work);
        let guess = self.0.read(move |r| matching::guess(r, profile, work))?;
        Ok(Guess {
            name: guess.named.title,
            season: guess.named.episode.map(|e| e.0),
            episode: guess.named.episode.map(|e| e.1),
            others: guess.others as u32,
        })
    }

    /// Say which movie or episode a library title is. The other files of the
    /// same show are matched with it. Answers with what was done.
    pub fn match_work(&self, work: i64, target: Target) -> Result<String> {
        let (saved, _) = self.0.saved_title(&target)?;
        let work = torflix_core::WorkId(work);
        let number = target.number();
        let matched = self
            .0
            .write(move |r, profile| matching::apply(r, profile, work, &saved, number))?;
        Ok(match matched.others {
            0 => format!("Matched with “{}”", matched.work.title),
            1 => format!("Matched with “{}”, and 1 more file", matched.work.title),
            n => format!("Matched with “{}”, and {n} more files", matched.work.title),
        })
    }

    /// Mark a title of the library watched, or not.
    pub fn mark_work(&self, work: i64, watched: bool) -> Result<()> {
        let work = torflix_core::WorkId(work);
        self.0
            .write(move |r, profile| r.mark(profile, work, watched).map(drop))
    }

    /// Forget how far a title was watched.
    pub fn clear_position(&self, work: i64) -> Result<()> {
        let work = torflix_core::WorkId(work);
        self.0
            .write(move |r, profile| r.clear_position(profile, work).map(drop))
    }
}

/// What reads or opens something, for as long as it may be given up.
#[derive(Default, uniffi::Object)]
pub struct Opening {
    pub(crate) cancel: Cancel,
}

#[uniffi::export]
impl Opening {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self::default()
    }

    /// May be called from any thread, and does not block.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

impl Opening {
    pub(crate) fn ended(&self) -> Result<()> {
        match self.cancel.is_cancelled() {
            true => Err(PhoneError::Cancelled),
            false => Ok(()),
        }
    }
}

fn described(metainfo: &torflix_torrent::Metainfo) -> Result<Torrent> {
    let videos = videos(&metainfo.files).into_iter();
    let videos: Vec<Video> = videos
        .filter_map(|at| {
            let file = metainfo.files.get(at)?;
            Some(Video {
                file: at as u32,
                name: file.path.rsplit('/').next().unwrap_or(&file.path).into(),
                size: torflix_app::words::size(file.size),
                title: torrents::suggested_title(metainfo, at),
            })
        })
        .collect();
    if videos.is_empty() {
        return Err(said("That torrent has no .mkv or .mp4 file"));
    }
    Ok(Torrent {
        name: metainfo.name.clone(),
        videos,
        metainfo: metainfo.bytes.clone(),
    })
}

impl Inner {
    pub fn use_profile(&self, id: ProfileId) -> Result<()> {
        let (profile, settings) = self.read(move |r| {
            r.use_profile(id)?;
            let profile = r.profiles()?.into_iter().find(|p| p.id == id);
            Ok((profile, r.profile_settings(id)?))
        })?;
        {
            let mut state = lock(&self.state);
            (state.profile, state.settings) = (profile, settings);
        }
        self.background.set_profile(Some(id));
        self.background
            .send(torflix_app::background::Command::Reconcile);
        self.changed(Change::Library);
        self.changed(Change::Settings);
        Ok(())
    }
}

/// What a library title plays from.
pub(crate) fn source_of(work: &torflix_core::Work) -> Source {
    match &work.kind {
        torflix_core::WorkKind::LocalFile { path, .. } => Source::File(path.clone()),
        torflix_core::WorkKind::Torrent {
            info_hash, file, ..
        } => Source::Torrent {
            info_hash: info_hash.clone(),
            file: *file,
        },
    }
}
