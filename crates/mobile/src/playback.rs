//! One film on the player: where it goes on from, its tracks and subtitles,
//! its intro and credits, how far it was watched and what comes after it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use torflix_app::films::{Kept, There, What};
use torflix_app::home::Source;
use torflix_app::playing::{Prepared, prepare};
use torflix_app::series::{After, next_card};
use torflix_app::status::now_ms;
use torflix_app::subtitles::{self, Auto};
use torflix_app::{seasons, sources};
use torflix_companion::{FileFilm, Film};
use torflix_core::policy::marks;
use torflix_core::policy::tracks::{
    self, Need, SubtitleControl, TrackKind, choose_audio, choose_subtitle, follow_audio, missing,
};
use torflix_core::policy::watch::{End, Reason, Sample, Watch};
use torflix_core::settings::SubtitleMode;
use torflix_core::{ProfileId, ProfileSettings, TrackRule, WorkId};
use torflix_providers::introdb;
use torflix_providers::subtitles::{Candidate, display_name, fetch_first, search};
use torflix_store::{Applied, CatalogLink, NewSource, NewTorrent, SubtitleMatch};
use torflix_torrent::Cancel;

use crate::cards::{Card, Target};
use crate::computer::Copy;
use crate::core::{Change, Inner, Torflix, lock};
use crate::library::{Opening, source_of};
use crate::title::NOBODY_WAITS;
use crate::{PhoneFilm, Result, failed, said};

/// The folder that stands for the computer's own files in the library of
/// the phone, which has only their names.
const THERE: &str = "/torflix-computer";

/// What to play.
pub(crate) struct Playing {
    pub work: WorkId,
    pub from_start: bool,
    /// Something to say as it starts.
    pub notice: Option<String>,
    /// In place of the title's own source.
    pub source: Option<Source>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct PlaybackInfo {
    pub title: String,
    /// "S1 E3 · The Pier".
    pub detail: String,
    pub poster: Option<String>,
    /// Its page, when the catalog knows it.
    pub target: Option<Target>,
    /// Seconds to begin at.
    pub start: f64,
    /// The computer sends it.
    pub from_computer: bool,
    /// It plays without the network.
    pub offline: bool,
    pub notice: Option<String>,
    /// The next episode plays by itself when this one ended.
    pub autoplay: bool,
    /// Languages to begin the audio in, best first. The player lists its
    /// tracks only once it has begun.
    pub audio_languages: Vec<String>,
    /// How large the subtitles are, in percent.
    pub subtitle_size: u8,
    /// How far they are lifted, in percent of the picture.
    pub subtitle_lift: u8,
    pub fill: bool,
}

/// A track as the player lists it.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Track {
    pub id: i64,
    pub audio: bool,
    pub language: Option<String>,
    pub title: Option<String>,
    pub forced: bool,
    pub default: bool,
    pub selected: bool,
    pub hearing_impaired: bool,
    pub visual_impaired: bool,
    /// From a file beside the film.
    pub external: bool,
}

/// The tracks that suit the profile. None for a subtitle is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Choice {
    pub audio: Option<i64>,
    pub subtitle: Option<i64>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct SubtitleFile {
    pub path: String,
    pub name: String,
    pub language: Option<String>,
}

/// Takes the subtitle files that came with a film, as they arrive.
#[uniffi::export(with_foreign)]
pub trait SubtitleListener: Send + Sync {
    fn found(&self, file: SubtitleFile);
}

/// Subtitles found online.
#[derive(Clone, Debug, uniffi::Record)]
pub struct SubtitleRow {
    pub name: String,
    pub detail: String,
    /// Good enough to take without asking.
    pub strong: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Chapter {
    pub at: f64,
    pub title: String,
}

/// Where the intro and the end credits are, in seconds.
#[derive(Clone, Copy, Debug, uniffi::Record)]
pub struct Marks {
    pub intro_from: Option<f64>,
    pub intro_to: Option<f64>,
    pub credits: f64,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Next {
    /// "Coastline · S1 E3 · The Pier".
    pub line: String,
    pub card: Card,
}

/// What the viewer chose while it plays.
struct Prefs {
    rule: TrackRule,
    settings: ProfileSettings,
    control: SubtitleControl,
}

#[derive(uniffi::Object)]
pub struct Playback {
    core: Arc<Inner>,
    film: Mutex<Option<Arc<dyn Film>>>,
    info: PlaybackInfo,
    profile: ProfileId,
    work: WorkId,
    revision: i64,
    info_hash: Option<(String, usize)>,
    prepared: Prepared,
    files: Vec<PathBuf>,
    prefs: Mutex<Prefs>,
    watch: Mutex<Watch>,
    clock: Instant,
    measured: Mutex<bool>,
    online: Mutex<Vec<Candidate>>,
    cancel: Cancel,
}

impl From<&Track> for tracks::Track {
    fn from(t: &Track) -> Self {
        Self {
            id: t.id,
            kind: match t.audio {
                true => TrackKind::Audio,
                false => TrackKind::Subtitle,
            },
            language: t.language.clone(),
            title: t.title.clone(),
            forced: t.forced,
            default: t.default,
            selected: t.selected,
            hearing_impaired: t.hearing_impaired,
            visual_impaired: t.visual_impaired,
            external: t.external,
        }
    }
}

fn all(tracks: &[Track]) -> Vec<tracks::Track> {
    tracks.iter().map(Into::into).collect()
}

/// The language a subtitle file's name tells: "film.en.srt".
fn subtitle_file(path: &Path) -> Option<SubtitleFile> {
    let name = path.file_name()?.to_str()?.to_owned();
    let tag = Path::new(path.file_stem()?).extension()?.to_str();
    let tag = tag.filter(|tag| (2..=3).contains(&tag.len()));
    Some(SubtitleFile {
        path: path.to_str()?.to_owned(),
        language: tag.map(torflix_core::settings::normalize_language),
        name,
    })
}

#[uniffi::export]
impl Torflix {
    /// Play a title of the library that has no page.
    pub fn play_work(
        &self,
        work: i64,
        from_start: bool,
        opening: &Opening,
    ) -> Result<Arc<Playback>> {
        let playing = Playing {
            work: WorkId(work),
            from_start,
            notice: None,
            source: None,
        };
        self.0.play(playing, &opening.cancel)
    }

    /// Play a finished download from its own file.
    pub fn play_download(&self, id: i64, opening: &Opening) -> Result<Arc<Playback>> {
        let download = self.0.read(move |r| r.download(id))?;
        let download = download.ok_or_else(|| said("That download is gone"))?;
        let work = download.work.ok_or_else(|| said("That title is gone"))?;
        let playing = Playing {
            work,
            from_start: false,
            notice: None,
            source: Some(Source::Torrent {
                info_hash: download.info_hash,
                file: download.file,
            }),
        };
        self.0.play(playing, &opening.cancel)
    }

    /// Play a film the computer has. `card` is one of
    /// [`Torflix::computer_films`].
    pub fn play_kept(&self, card: Card, opening: &Opening) -> Result<Arc<Playback>> {
        let cancel = &opening.cancel;
        let kept = card
            .kept
            .ok_or_else(|| said("The computer has no copy of it"))?;
        let (copy, title): (Copy, String) = postcard::from_bytes(&kept).map_err(failed)?;
        let link = match &card.target {
            Some(target) => {
                let (saved, _) = self.0.saved_title(target)?;
                let number = target.number();
                let episode = saved
                    .episodes
                    .iter()
                    .find(|e| number.is_some() && e.number.map(|n| (e.season, n)) == number);
                let name = sources::work_title(&saved.title, episode);
                let link = CatalogLink {
                    id: saved.id,
                    episode: number,
                };
                Some((link, name))
            }
            None => None,
        };
        let there = self.0.way.reach(cancel)?;
        let work = self.0.keep(&there, copy, &title, link, false, cancel)?;
        let playing = Playing {
            work,
            from_start: false,
            notice: None,
            source: None,
        };
        self.0.play(playing, cancel)
    }
}

impl Inner {
    /// Keep a film the computer has as a title of this phone's library. One
    /// that was `waited` for is kept only while somebody still waits.
    pub fn keep_copy(
        &self,
        there: &There,
        kept: &Kept,
        link: Option<(CatalogLink, String)>,
        waited: bool,
        cancel: &Cancel,
    ) -> Result<WorkId> {
        let copy = match (&kept.what, &kept.source) {
            (What::Download(_), Some((info_hash, file))) => Copy::Torrent {
                info_hash: info_hash.clone(),
                file: *file,
            },
            (What::File(id), _) => Copy::File {
                id: *id,
                size: kept.size,
            },
            _ => return Err(said("The computer has no copy of it")),
        };
        self.keep(there, copy, &kept.title, link, waited, cancel)
    }

    fn keep(
        &self,
        there: &There,
        copy: Copy,
        title: &str,
        link: Option<(CatalogLink, String)>,
        waited: bool,
        cancel: &Cancel,
    ) -> Result<WorkId> {
        let work = match copy {
            Copy::File { id, size } => {
                let name = title.replace('/', "-");
                // The number means nothing to another computer.
                let path = Path::new(THERE).join(there.0.computer().id());
                let path = path.join(id.to_string()).join(name + ".mkv");
                self.read(move |r| {
                    let work = r.add_local_file(&path, size)?.id;
                    if let Some((link, title)) = link
                        && r.work_link(work)?.as_ref() != Some(&link)
                    {
                        r.link_work(work, &link, &title)?;
                    }
                    Ok(work)
                })?
            }
            Copy::Torrent { info_hash, file } => {
                let metainfo = there.saved(info_hash, cancel).map_err(said)?;
                let chosen = metainfo.files.get(file);
                let chosen = chosen.ok_or_else(|| said("It has no such file"))?;
                let traits = torflix_core::policy::release::traits(&chosen.path);
                let torrent = NewTorrent {
                    info_hash: metainfo.info_hash.clone(),
                    name: metainfo.name.clone(),
                    metainfo: metainfo.bytes.clone(),
                    file,
                    path: chosen.path.clone(),
                    size: chosen.size,
                };
                let title = title.to_owned();
                self.read(move |r| {
                    let Some((link, title)) = link else {
                        return Ok(r.add_torrent(&torrent, &title, true)?.work().id);
                    };
                    let hash = torrent.info_hash.clone();
                    let source = NewSource {
                        torrent,
                        quality: torflix_app::words::plain_traits(&traits).0,
                        height: traits.height,
                        hdr: traits.hdr.map(|h| h.label().to_owned()),
                        edition: traits.edition,
                        provenance: "[]".into(),
                        verified: None,
                    };
                    if waited {
                        let kept = seasons::save_found(r, &link, &title, &source)?;
                        return kept.ok_or_else(|| anyhow::anyhow!(NOBODY_WAITS));
                    }
                    let work = r.add_catalog_torrent(&link, &title, &source)?.work().id;
                    Ok(r.use_source(work, &hash, file)?.id)
                })?
            }
        };
        self.changed(Change::Library);
        Ok(work)
    }

    /// Open a title's source, from the computer or by this phone.
    pub fn play(self: &Arc<Self>, playing: Playing, cancel: &Cancel) -> Result<Arc<Playback>> {
        let (profile, id) = (self.someone()?, playing.work);
        let (work, progress, known) = self.read(move |r| {
            Ok((
                r.work(id)?,
                r.start_playback(profile, id)?,
                r.work_title(id)?,
            ))
        })?;
        let work = work.ok_or_else(|| said("That title no longer exists"))?;
        let source = playing.source.unwrap_or_else(|| source_of(&work));
        let folder = self.paths.cache.join("subtitles");
        let (mut prepared, source, files) =
            prepare(&self.store, Some((profile, id)), source, &folder, &|_| {});
        let mut info_hash = None;
        let (film, from_computer) = match source {
            Source::File(path) => match path.strip_prefix(THERE) {
                Ok(inside) => {
                    let mut parts = inside.iter().filter_map(|part| part.to_str());
                    let (whose, id) = (parts.next(), parts.next());
                    let there = self.way.reach(cancel)?;
                    if whose != Some(there.0.computer().id().as_str()) {
                        return Err(said("It is on another computer than the paired one"));
                    }
                    let id = id.and_then(|id| id.parse().ok());
                    let id = id.ok_or_else(|| said("The computer does not have it any more"))?;
                    let film = torflix_app::films::Finder::open(&there, What::File(id), cancel);
                    (film.map_err(said)?, true)
                }
                Err(_) => {
                    let film = FileFilm::open(&path, Vec::new()).map_err(failed)?;
                    (Arc::new(film) as Arc<dyn Film>, false)
                }
            },
            Source::Torrent {
                info_hash: hash,
                file,
            } => {
                info_hash = Some((hash.clone(), file));
                let metainfo = self.read(move |r| r.metainfo(&hash))?;
                let (finder, by_computer) = self.finder(cancel)?;
                let film = finder.open(What::Torrent { metainfo, file }, cancel);
                (film.map_err(said)?, by_computer)
            }
            Source::Trailer(_) => return Err(said("Trailers play in YouTube")),
        };
        if prepared.release.is_none() {
            prepared.release = Some(film.name().to_owned());
        }
        let settings = self.settings();
        let rule = prepared.rule.clone().unwrap_or_default();
        let target = known.as_ref().map(|(link, title)| {
            Target::of(&torflix_app::home::Open {
                title: title.clone(),
                catalog: Some(link.id),
                episode: link.episode,
            })
        });
        let (title, detail) = match &known {
            Some((link, title)) => {
                let rest = work.title.strip_prefix(&title.name).unwrap_or_default();
                let rest = rest.trim_start_matches([' ', '·', '-', '–']);
                // A film's name ends with its year in brackets.
                let rest = rest.trim_start_matches('(').trim_end_matches(')');
                let rest = match link.episode {
                    Some((season, number)) => {
                        let code = format!("S{season:02}E{number:02}");
                        rest.replacen(&code, &format!("S{season} E{number}"), 1)
                    }
                    None => rest.to_owned(),
                };
                (title.name.clone(), rest)
            }
            None => (work.title.clone(), String::new()),
        };
        Ok(Arc::new(Playback {
            info: PlaybackInfo {
                title,
                detail,
                poster: known.and_then(|(_, title)| title.poster),
                target,
                start: match playing.from_start {
                    true => 0.,
                    false => progress.resume_at(),
                },
                from_computer,
                offline: !from_computer && prepared.offline,
                notice: playing.notice.or_else(|| prepared.notice.clone()),
                autoplay: settings.autoplay,
                audio_languages: tracks::audio_tags(
                    &settings.with_rule(&rule),
                    prepared.context.original_language.as_deref(),
                ),
                subtitle_size: settings.subtitle_size,
                subtitle_lift: settings.subtitle_lift,
                fill: settings.framing == torflix_core::Framing::Fill,
            },
            film: Mutex::new(Some(film)),
            profile,
            work: id,
            revision: progress.revision,
            info_hash,
            files,
            prefs: Mutex::new(Prefs {
                settings: settings.with_rule(&rule),
                rule,
                control: SubtitleControl::Automatic,
            }),
            prepared,
            watch: Mutex::new(Watch::new()),
            clock: Instant::now(),
            measured: Mutex::new(false),
            online: Mutex::default(),
            cancel: Cancel::new(),
            core: self.clone(),
        }))
    }
}

#[uniffi::export]
impl Playback {
    /// Does not block.
    pub fn info(&self) -> PlaybackInfo {
        self.info.clone()
    }

    /// The film's bytes.
    pub fn film(&self) -> Result<Arc<PhoneFilm>> {
        let film = lock(&self.film).clone();
        let film = film.ok_or(crate::PhoneError::Cancelled)?;
        Ok(Arc::new(PhoneFilm { film }))
    }

    /// Subtitle files that are here already.
    pub fn subtitle_files(&self) -> Vec<SubtitleFile> {
        self.files.iter().filter_map(|p| subtitle_file(p)).collect()
    }

    /// Hand over the subtitle files that came with the film as each
    /// arrives. Blocks until all did or the playback is closed.
    pub fn wait_for_subtitles(&self, listener: Arc<dyn SubtitleListener>) {
        let Some(film) = lock(&self.film).clone() else {
            return;
        };
        let folder = self.core.paths.cache.join("subtitles").join("film");
        let mut count = 0;
        film.subtitles(&self.cancel, &mut |found| {
            // A folder each: names repeat from film to film.
            let place = folder.join(format!("{}-{count}", self.work.0));
            count += 1;
            let name = found
                .name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("subtitle.srt");
            let path = place.join(name);
            let written =
                std::fs::create_dir_all(&place).and_then(|()| std::fs::write(&path, &found.body));
            match (written, path.to_str()) {
                (Ok(()), Some(text)) => listener.found(SubtitleFile {
                    path: text.into(),
                    name: name.into(),
                    language: found.language,
                }),
                (Err(e), _) => log::warn!("Cannot write subtitles for the player: {e}"),
                _ => {}
            }
        });
    }

    /// The tracks that suit the profile, once the player lists them.
    pub fn choose_tracks(&self, tracks: Vec<Track>) -> Choice {
        let tracks = all(&tracks);
        let prefs = lock(&self.prefs);
        let original = self.prepared.context.original_language.as_deref();
        let audio = choose_audio(&tracks, &prefs.settings, original);
        Choice {
            subtitle: choose_subtitle(&tracks, audio, &prefs.settings),
            audio,
        }
    }

    /// The subtitles after the audio became another, or a subtitle file
    /// arrived. None leaves what is shown.
    pub fn follow_audio(&self, tracks: Vec<Track>, audio: i64) -> Option<Choice> {
        let prefs = lock(&self.prefs);
        let wanted = follow_audio(&all(&tracks), audio, &prefs.settings, prefs.control)?;
        Some(Choice {
            audio: Some(audio),
            subtitle: wanted,
        })
    }

    /// The viewer chose the subtitles: nothing changes them by itself.
    pub fn subtitles_chosen(&self) {
        lock(&self.prefs).control = SubtitleControl::Manual;
    }

    /// Use this audio track for every episode of the series.
    pub fn keep_audio(&self, track: Track) -> Result<()> {
        let language = tracks::Track::from(&track).spoken();
        let language = language.ok_or_else(|| said("This audio track names no language"))?;
        self.keep_rule(|rule| rule.audio_languages = Some(vec![language]))
    }

    /// Use these subtitles, or none, for every episode of the series.
    pub fn keep_subtitles(&self, track: Option<Track>) -> Result<()> {
        let Some(track) = track else {
            return self.keep_rule(|rule| {
                rule.subtitles = Some(SubtitleMode::Off);
                rule.subtitle_languages = None;
            });
        };
        let track = tracks::Track::from(&track);
        let language = track.spoken();
        let language = language.ok_or_else(|| said("This subtitle track names no language"))?;
        self.keep_rule(|rule| {
            rule.subtitles = Some(match track.is_forced() {
                true => SubtitleMode::ForcedOnly,
                false => SubtitleMode::Always,
            });
            rule.subtitle_languages = Some(vec![language]);
        })
    }

    /// Forget what was kept for the series.
    pub fn forget_rule(&self) -> Result<()> {
        self.keep_rule(|rule| *rule = TrackRule::default())
    }

    pub fn has_rule(&self) -> bool {
        !lock(&self.prefs).rule.is_empty()
    }

    /// The film is an episode, so choices can be kept for its series.
    pub fn is_series(&self) -> bool {
        self.series().is_some()
    }

    /// How late this subtitle was last set to show on this file, in
    /// milliseconds.
    pub fn subtitle_delay(&self, track: Track) -> i64 {
        let key = subtitles::subtitle_key(&(&track).into());
        let media = self.prepared.media.clone();
        let kept = self.core.read(move |r| r.subtitle_delay(&media, &key));
        kept.ok().flatten().unwrap_or(0)
    }

    pub fn save_subtitle_delay(&self, track: Track, delay_ms: i64) -> Result<()> {
        let key = subtitles::subtitle_key(&(&track).into());
        let media = self.prepared.media.clone();
        self.core
            .read(move |r| r.save_subtitle_delay(&media, &key, delay_ms))
    }

    /// Look online for the subtitles the profile wants and the film lacks,
    /// and fetch them when one is a sure match.
    pub fn look_for_subtitles(&self, tracks: Vec<Track>) -> Result<Option<SubtitleFile>> {
        let tracks = all(&tracks);
        let audio = tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio && t.selected);
        let settings = lock(&self.prefs).settings.clone();
        if self.info.offline || !settings.online_subtitles {
            return Ok(None);
        }
        let Some(need) = missing(&tracks, audio.map(|t| t.id), &settings) else {
            return Ok(None);
        };
        let keys = self.core.live.subtitles();
        let release = self.prepared.release.clone();
        let lookup = subtitles::lookup(&self.prepared.context, &need, release);
        let Some(lookup) = lookup.filter(|_| subtitles::searchable(&keys)) else {
            return Ok(None);
        };
        match subtitles::auto(&self.core.http, &keys, &lookup) {
            Auto::Fetched(found) => self.save_subtitles(found.1).map(Some),
            Auto::Uncertain(found) => {
                *lock(&self.online) = found;
                Ok(None)
            }
            Auto::Nothing(why) => {
                log::info!("No subtitles online: {why}");
                Ok(None)
            }
        }
    }

    /// Search online for subtitles in these languages, or the profile's.
    pub fn find_subtitles(&self, languages: Vec<String>) -> Result<Vec<SubtitleRow>> {
        let keys = self.core.live.subtitles();
        if !subtitles::searchable(&keys) {
            return Err(said("Add a SubDL key in Settings to find subtitles online"));
        }
        let lookup = self.subtitle_lookup(languages)?;
        let found = search(&self.core.http, &keys, &lookup);
        if found.candidates.is_empty() {
            return Err(said(match found.failures.is_empty() {
                true => "Nothing found",
                false => "Nothing found: not every subtitle site answered. Search again later.",
            }));
        }
        let rows = found.candidates.iter().map(|c| SubtitleRow {
            name: match c.subtitle.release.is_empty() {
                true => "Subtitles".into(),
                false => c.subtitle.release.clone(),
            },
            detail: std::iter::once(display_name(c.subtitle.provider).to_owned())
                .chain(c.reasons.iter().cloned())
                .collect::<Vec<_>>()
                .join(" · "),
            strong: c.strong,
        });
        let rows = rows.collect();
        *lock(&self.online) = found.candidates;
        Ok(rows)
    }

    /// Fetch one of what [`Playback::find_subtitles`] listed.
    pub fn fetch_subtitles(&self, row: u32, languages: Vec<String>) -> Result<SubtitleFile> {
        let candidate = lock(&self.online).get(row as usize).cloned();
        let candidate = candidate.ok_or_else(|| said("Search again"))?;
        let lookup = self.subtitle_lookup(languages)?;
        let keys = self.core.live.subtitles();
        let (fetched, _) = fetch_first(&self.core.http, &keys, &[candidate], &lookup, 2);
        let (candidate, file) =
            fetched.ok_or_else(|| said("The subtitle site did not deliver them"))?;
        let language = lookup.languages.first().cloned().unwrap_or_default();
        self.subtitles_chosen();
        self.save_subtitles(subtitles::to_match(&candidate, &file, &language))
    }

    /// Where the intro and the credits are, from the file's chapters or
    /// from what others noted of the episode.
    pub fn marks(&self, duration: f64, chapters: Vec<Chapter>) -> Marks {
        let context = &self.prepared.context;
        let chapters: Vec<_> = chapters.into_iter().map(|c| (c.at, c.title)).collect();
        // A film's opening credits run over the story as often as not.
        let film = context.catalog_id.is_some() && !context.series;
        let intro = marks::intro_chapter(&chapters).filter(|_| !film);
        let credits = marks::credits_chapter(&chapters);
        let known = marks::intro(intro, None, duration).is_some()
            && marks::known_credits(credits, None, duration).is_some();
        let ask = context.series && !known && !self.info.offline;
        let ask = ask && lock(&self.prefs).settings.online_marks;
        let asked = context.imdb.as_ref().zip(context.released).filter(|_| ask);
        let found = asked.and_then(|(imdb, episode)| {
            introdb::marks(&self.core.http, imdb, episode)
                .inspect_err(|e| log::info!("No intro and credits times: {e}"))
                .ok()
        });
        let found = found.unwrap_or_default();
        let intro = marks::intro(intro, found.intro, duration).filter(|_| !film);
        Marks {
            intro_from: intro.map(|i| i.0),
            intro_to: intro.map(|i| i.1),
            credits: duration - marks::credits(credits, found.credits, duration),
        }
    }

    /// The player is here now. Called about twice a second, also while it
    /// is paused. Does not block.
    pub fn observe(&self, time: f64, duration: Option<f64>, paused: bool) {
        if let Some(duration) = duration.filter(|d| d.is_finite() && *d > 0.) {
            self.measure(duration);
        }
        let sample = Sample {
            clock: self.clock.elapsed().as_secs_f64(),
            time,
            duration,
            paused,
        };
        let checkpoint = lock(&self.watch).observe(sample);
        if let Some(checkpoint) = checkpoint {
            let nudge = !matches!(checkpoint.reason, Reason::Interval | Reason::Seek);
            let (profile, work, revision) = (self.profile, self.work, self.revision);
            let save =
                move |r: &torflix_store::Repo| r.checkpoint(profile, work, revision, &checkpoint);
            drop(self.core.store.run(save));
            if nudge {
                let command = torflix_app::sync::Command::Nudge;
                self.core.syncer.send(command);
            }
        }
    }

    /// The viewer moved to another place.
    pub fn seeked(&self) {
        lock(&self.watch).seeked();
    }

    /// It ended, at its end or because the viewer stopped it or went on to
    /// the next episode over the credits. Its place is saved.
    pub fn finish(&self, natural: bool) {
        let end = if natural { End::Natural } else { End::Stopped };
        let checkpoint = lock(&self.watch).finish(end);
        if let Some(checkpoint) = checkpoint {
            let (profile, work, revision) = (self.profile, self.work, self.revision);
            let saved = self
                .core
                .read(move |r| r.checkpoint(profile, work, revision, &checkpoint));
            match saved {
                Ok(Applied::Saved | Applied::Stale) => {}
                Err(e) => log::error!("Cannot save progress: {e}"),
            }
            self.core.syncer.send(torflix_app::sync::Command::Nudge);
        }
        self.close();
        let background = &self.core.background;
        background.send(torflix_app::background::Command::Reconcile);
        self.core.changed(Change::Library);
        if natural {
            self.core.suggest();
        }
    }

    /// The episode after this one, if it is out.
    pub fn next(&self) -> Result<Option<Next>> {
        let (profile, work, now) = (self.profile, self.work, now_ms());
        let next = self
            .core
            .read(move |r| next_card(r, profile, work, now, After::Following))?;
        Ok(next.map(|(card, line)| Next {
            line,
            card: Card::of(&card),
        }))
    }

    /// Let go of the film. Whatever waits for it ends.
    pub fn close(&self) {
        self.cancel.cancel();
        // May stop an engine, which takes a moment.
        drop(lock(&self.film).take());
    }
}

impl Playback {
    pub fn info_hash(&self) -> Option<String> {
        self.info_hash.as_ref().map(|(hash, _)| hash.clone())
    }

    fn series(&self) -> Option<i64> {
        let context = &self.prepared.context;
        context.catalog_id.filter(|_| context.series)
    }

    fn keep_rule(&self, change: impl FnOnce(&mut TrackRule)) -> Result<()> {
        let series = self.series();
        let series = series.ok_or_else(|| said("Only a series' episodes share a choice"))?;
        let rule = {
            let mut prefs = lock(&self.prefs);
            change(&mut prefs.rule);
            prefs.settings = self.core.settings().with_rule(&prefs.rule);
            prefs.rule.clone()
        };
        let profile = self.profile;
        self.core
            .read(move |r| r.save_track_rule(profile, series, &rule))
    }

    fn subtitle_lookup(
        &self,
        languages: Vec<String>,
    ) -> Result<torflix_providers::subtitles::Lookup> {
        let settings = lock(&self.prefs).settings.clone();
        let need = Need {
            languages: match languages.is_empty() {
                true => settings.subtitle_languages,
                false => languages,
            },
            hearing_impaired: settings.accessibility,
        };
        let release = self.prepared.release.clone();
        subtitles::lookup(&self.prepared.context, &need, release).ok_or_else(|| {
            said("Subtitles are found by the title: match this film with the catalog first")
        })
    }

    fn save_subtitles(&self, found: SubtitleMatch) -> Result<SubtitleFile> {
        let folder = self.core.paths.cache.join("subtitles");
        let only = std::slice::from_ref(&found);
        let written = subtitles::write_matches(&folder, self.work.0, only);
        let file = written.first().and_then(|path| subtitle_file(path));
        let work = self.work;
        self.core
            .read(move |r| r.save_subtitle_match(work, &found))?;
        file.ok_or_else(|| said("The subtitles could not be saved"))
    }

    /// Remember how long this very file runs.
    fn measure(&self, duration: f64) {
        if std::mem::replace(&mut *lock(&self.measured), true) {
            return;
        }
        if let Some((hash, file)) = self.info_hash.clone() {
            let ms = (duration * 1000.) as u64;
            drop(
                self.core
                    .store
                    .run(move |r| r.record_duration(&hash, file, ms)),
            );
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
