//! Suggestions made from a profile's whole history, in the background: from
//! the catalog's index of series and the recommendation model, whichever of
//! them there are, or from what TMDB lists as related to each title. What is
//! made is saved, and Home reads it from there, so it is the same offline.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use torflix_core::ProfileId;
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::suggest::{Candidate, Key, Past, Taste};
use torflix_core::policy::taste::{Part, SERIES_TRIED, Says, Watched, weigh};
use torflix_core::settings::{Explore, Format};
use torflix_providers::{Failure, Http, Kind, meta, tmdb};
use torflix_recommend::blend::Weights;
use torflix_recommend::shelves::{Listed, Shelf};
use torflix_recommend::{Described, Index, IndexAbout, Model, Release, Show, shelves};
use torflix_store::{
    Because, Card, Comparison, POPULAR, Picked, Repo, Shown, Side, Store, TitleRef, Vote, seed_key,
    seed_name,
};

pub use torflix_recommend::shelves::{
    DIFFERENT, FOR_YOU, INTERESTS, LESSER_KNOWN, NEW, SHOWN, SHOWN_NEW,
};

/// The app that asks for suggestions.
pub trait Host: Sync {
    /// Its version. Another one makes its own shelves.
    fn version(&self) -> &str;

    /// Do work that takes a while away from the thread that asks.
    fn work<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> impl Future<Output = T> + Send;
}

const DAY_MS: i64 = 86_400_000;
/// Lists of what is popular and what came out are fetched again after this
/// long, and a title's related titles after much longer: they hardly change.
const LISTS_EVERY_MS: i64 = DAY_MS;
const RELATED_EVERY_MS: i64 = 30 * DAY_MS;
/// TMDB lets its details be kept for six months at most.
const CARDS_KEPT_MS: i64 = 170 * DAY_MS;
/// Requests to TMDB before what they brought is put to use.
const BATCH: usize = 200;
/// With a model, titles watched last whose related titles are still fetched,
/// for "More like this" on their pages.
const LATEST: usize = 12;

/// Where the new releases are saved, by kind.
const RELEASED: [(&str, Kind); 2] = [("new-movies", Kind::Movie), ("new-series", Kind::Series)];
/// How far back a release is new: a movie since it can be watched at home,
/// and a series since it began. Series reach back further, to before the
/// model's last look at what people watch.
const NEW_DAYS: [i64; 2] = [150, 400];
/// Pages of 20 of each kind.
const PAGES: u32 = 5;

/// The chosen model, in the data folder.
pub fn model_file(data: &Path) -> PathBuf {
    data.join("recommender.safetensors")
}

/// Home's shelves of suggestions, in the order they are filled: no title
/// stands on two. With how many of each are shown.
pub const SHELVES: [(&str, usize); 6] = [
    (FOR_YOU, SHOWN),
    (NEW, SHOWN_NEW),
    (INTERESTS[0], SHOWN),
    (INTERESTS[1], SHOWN),
    (LESSER_KNOWN, SHOWN),
    (DIFFERENT, SHOWN),
];
/// Series asked of TMDB by their IMDb number in one round.
const LOOKED_UP: usize = 80;

/// The catalog of series, in the data folder.
pub fn catalog_folder(data: &Path) -> torflix_catalog::Folder {
    torflix_catalog::Folder(data.join("catalog"))
}

fn tmdb_kind(kind: TitleKind) -> Kind {
    match kind {
        TitleKind::Movie => Kind::Movie,
        TitleKind::Series => Kind::Series,
    }
}

fn year(date: Option<&str>) -> Option<i32> {
    date?.get(..4)?.parse().ok()
}

fn described(card: &Card) -> Described {
    Described {
        overview: card.title.overview.clone(),
        genres: card.title.genres.clone(),
        makers: card.makers.clone(),
        cast: card.cast.clone(),
        language: card.language.clone(),
        year: year(card.released.as_deref()).or(card.title.year),
    }
}

/// What is known of a title: its card, or its saved catalog entry.
fn describe(r: &Repo, key: Key) -> Result<Option<Described>> {
    if let Some(card) = r.card(key)? {
        return Ok(Some(described(&card)));
    }
    let Some(id) = r.catalog_by_id(ids::tmdb(key.0), &key.1.to_string())? else {
        return Ok(None);
    };
    Ok(r.catalog(id)?.map(|saved| {
        let title = &saved.title;
        let job = match key.0 {
            TitleKind::Movie => "Director",
            TitleKind::Series => "Creator",
        };
        let names = |of: &dyn Fn(&torflix_core::catalog::Credit) -> bool| -> Vec<String> {
            let some = title.credits.iter().filter(|c| of(c));
            some.map(|c| c.name.clone()).collect()
        };
        Described {
            makers: names(&|c| !c.cast && c.role == job),
            cast: names(&|c| c.cast),
            overview: title.overview.clone(),
            genres: title.genres.clone(),
            language: title.original_language.clone().unwrap_or_default(),
            year: title.year,
        }
    }))
}

/// Everything a profile's suggestions are made from.
struct Input {
    history: Vec<Watched>,
    exclude: HashSet<Key>,
    genres: Vec<String>,
    releases: Vec<Release>,
    /// How many titles of the history have a card to describe them.
    carded: usize,
    format: Format,
    explore: Explore,
    /// On how many days each was shown and not opened.
    shown: HashMap<Key, u32>,
    /// TMDB's numbers for IMDb's: see [`Fetch::Number`].
    numbers: HashMap<u32, u64>,
    /// Of what genres films are, as far as their cards say.
    films: HashMap<Key, Vec<String>>,
    /// What TMDB's visitors rate titles, and how many did.
    ratings: HashMap<Key, (f32, u32)>,
    now: i64,
}

/// What is not suggested now: anything of the history, the watchlist, and
/// what the viewer hid or put off.
pub fn left_out(r: &Repo, profile: ProfileId, history: &[Watched]) -> Result<HashSet<Key>> {
    let feedback = r.feedback(profile)?;
    let kept = feedback.iter().filter(|f| f.watchlist.is_some());
    Ok(history
        .iter()
        .map(|t| t.key)
        .chain(kept.map(|f| f.title.key()))
        .chain(r.suppressed(profile, torflix_store::now_ms())?)
        .collect())
}

impl Input {
    fn read(r: &Repo, profile: ProfileId, now: i64) -> Result<Self> {
        let history = r.history(profile, now)?;
        let mut releases = Vec::new();
        for (seed, _) in RELEASED {
            for row in r.suggestions(&[seed.into()])? {
                let told = match r.card(row.title.key())? {
                    Some(card) => described(&card),
                    // The list tells the most of it until its card is here.
                    None => Described {
                        overview: row.title.overview,
                        genres: row.title.genres,
                        year: row.title.year,
                        ..Described::default()
                    },
                };
                releases.push(Release {
                    key: (row.title.kind, row.title.tmdb_id),
                    name: row.title.name,
                    told,
                });
            }
        }
        let carded = r.carded()?;
        let settings = r.profile_settings(profile)?;
        Ok(Self {
            format: settings.format,
            explore: settings.explore,
            shown: r.exposures(profile, now)?,
            numbers: r.imdb_links()?,
            films: r.film_genres()?,
            ratings: r.ratings()?,
            carded: history.iter().filter(|t| carded.contains(&t.key)).count(),
            exclude: left_out(r, profile, &history)?,
            genres: settings.genres,
            history,
            releases,
            now,
        })
    }

    /// The same for the same input, so that nothing is made twice. Time
    /// changes it once a day.
    fn stamp(&self, profile: ProfileId, files: &[Option<(u64, i64)>], lists: i64) -> u64 {
        let mut hash = DefaultHasher::new();
        let mut exclude: Vec<(&str, u64)> = self
            .exclude
            .iter()
            .map(|key| (key.0.as_str(), key.1))
            .collect();
        exclude.sort_unstable();
        (
            profile.0,
            files,
            lists,
            self.carded,
            self.now / DAY_MS,
            exclude,
            self.format,
            self.explore,
            self.numbers.len(),
            self.films.len(),
            self.ratings.len(),
        )
            .hash(&mut hash);
        format!("{:?} {:?}", self.history, self.genres).hash(&mut hash);
        for release in &self.releases {
            // Its card tells more of it than the list did.
            let told = release.told.makers.len() + release.told.cast.len();
            (release.key.0.as_str(), release.key.1, told).hash(&mut hash);
        }
        hash.finish()
    }

    fn says(&self) -> Vec<Says> {
        let parts: Vec<Part> = self
            .history
            .iter()
            .map(|title| Part {
                verdict: title.verdict(self.now),
                age_days: title.age_days(self.now),
            })
            .collect();
        weigh(&parts)
    }
}

/// Titles that could be suggested without a model.
#[derive(Default)]
struct Lists {
    /// Those TMDB lists as related to any title of the history, and the
    /// popular ones.
    found: Vec<Candidate>,
    /// Those that came out lately.
    fresh: Vec<Candidate>,
    taste: Taste,
    titles: HashMap<Key, TitleRef>,
}

fn candidates(r: &Repo, input: &Input) -> Result<Lists> {
    let ratings = &input.ratings;
    let mut names: Vec<String> = input.history.iter().map(|t| seed_name(t.key)).collect();
    names.push(POPULAR.into());
    let mut titles: HashMap<Key, TitleRef> = HashMap::new();
    let mut found: Vec<Candidate> = Vec::new();
    let mut places: HashMap<Key, usize> = HashMap::new();
    for row in r.suggestions(&names)? {
        let key = row.title.key();
        let at = *places.entry(key).or_insert_with(|| {
            found.push(Candidate {
                key,
                genres: row.title.genres.clone(),
                related: Vec::new(),
                popular: None,
                rating: ratings.get(&key).copied(),
                counts: 1.,
            });
            found.len() - 1
        });
        match seed_key(&row.seed) {
            Some(seed) => found[at].related.push((seed, row.position)),
            None => found[at].popular = Some(row.position),
        }
        titles.entry(key).or_insert(row.title);
    }
    let mut fresh = Vec::new();
    for (seed, _) in RELEASED {
        for row in r.suggestions(&[seed.into()])? {
            let key = row.title.key();
            fresh.push(Candidate {
                key,
                genres: row.title.genres.clone(),
                related: Vec::new(),
                popular: Some(row.position),
                rating: ratings.get(&key).copied(),
                counts: 1.,
            });
            titles.entry(key).or_insert(row.title);
        }
    }
    let mut history = Vec::new();
    for (title, says) in input.history.iter().zip(input.says()) {
        // Genres are known of what was suggested once or is saved.
        let genres = match titles.get(&title.key) {
            Some(known) => known.genres.clone(),
            None => describe(r, title.key)?.map_or(Vec::new(), |d| d.genres),
        };
        history.push(Past {
            key: title.key,
            name: title.name.clone(),
            genres,
            says,
        });
    }
    let taste = Taste {
        history,
        genres: input.genres.clone(),
        exclude: input.exclude.clone(),
        format: input.format,
    };
    Ok(Lists {
        found,
        fresh,
        taste,
        titles,
    })
}

/// A shelf as it is saved: its name, what it is called, and what is on it.
type Kept = (&'static str, Option<String>, Vec<Picked>);

fn saved(shelves: Vec<Shelf>) -> Vec<Kept> {
    let picked = |choice: shelves::Choice| Picked {
        key: choice.key,
        name: choice.name,
        year: choice.year,
        because: Because {
            names: choice.why.names,
            speak: choice.why.speak,
            tie: choice.why.tie,
            kind: choice.why.kind,
            note: choice.why.note,
            line: choice.why.line,
            detail: choice
                .why
                .detail
                .and_then(|d| serde_json::to_string(&d).ok()),
        },
    };
    shelves
        .into_iter()
        .map(|shelf| {
            let picks = shelf.choices.into_iter().map(picked).collect();
            (shelf.id, shelf.title, picks)
        })
        .collect()
}

/// What the shelves in the database were made from, kept beside them so
/// that a start finds them as they were left. Another version of Torflix may
/// choose otherwise from the same things, and makes its own.
#[derive(Serialize, Deserialize)]
struct Round {
    app: String,
    stamp: u64,
    /// As [`seed_name`] writes them.
    unknown: Vec<String>,
    numberless: Vec<u32>,
    model: bool,
    index: Option<IndexAbout>,
}

impl Round {
    /// The one the shelves of `profile` are from. One that cannot be read
    /// is no round.
    fn saved(r: &Repo, profile: ProfileId, version: &str) -> Result<Option<Self>> {
        let round = r.round(profile)?;
        let round = round.and_then(|text| serde_json::from_str::<Self>(&text).ok());
        Ok(round.filter(|round| round.app == version))
    }

    fn made(self) -> Made {
        Made {
            stamp: self.stamp,
            changed: false,
            unknown: self.unknown.iter().filter_map(|s| seed_key(s)).collect(),
            numberless: self.numberless,
            model: self.model,
            index: self.index,
            failed: None,
        }
    }
}

/// What one round came to.
pub struct Made {
    /// What it was made from: see [`make`].
    pub stamp: u64,
    /// Home has something else to show.
    pub changed: bool,
    /// Titles of the history the model does not know, for TMDB to describe.
    pub unknown: Vec<Key>,
    /// Series to be opened that only IMDb's numbers are known of.
    pub numberless: Vec<u32>,
    /// It was made with the model.
    pub model: bool,
    /// The index of series it was made from.
    pub index: Option<IndexAbout>,
    /// Why the chosen model or the index could not be read.
    pub failed: Option<String>,
}

/// When a file was last changed, and its size.
fn mark(file: &Path) -> Option<(u64, i64)> {
    std::fs::metadata(file).ok().map(|m| {
        let changed = m.modified().ok();
        let changed = changed.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        (m.len(), changed.map_or(0, |d| d.as_millis() as i64))
    })
}

/// Everything read for one round, off the interface's thread.
struct Tools {
    input: Input,
    model: Option<Model>,
    index: Option<Index>,
    told: HashMap<Key, Described>,
    lists: Lists,
}

impl Tools {
    fn listed_only(&self, format: Format, index: Option<&Index>) -> Vec<Shelf> {
        let lists = &self.lists;
        let taste = Taste {
            format,
            ..lists.taste.clone()
        };
        let name = |key| lists.titles.get(&key).map(|t| (t.name.clone(), t.year));
        let history = &self.input.history;
        shelves::from_lists(&lists.found, &lists.fresh, &taste, history, index, name)
    }

    /// The shelves, and IMDb's numbers of series that still lack TMDB's.
    fn shelves(&self) -> (Vec<Shelf>, Vec<u32>) {
        self.shelves_with(self.model.as_ref(), self.index.as_ref())
    }

    /// The same as if only some of what there is were there.
    fn shelves_with(&self, model: Option<&Model>, index: Option<&Index>) -> (Vec<Shelf>, Vec<u32>) {
        let input = &self.input;
        let request = shelves::Request {
            history: &input.history,
            exclude: &input.exclude,
            genres: &input.genres,
            releases: &input.releases,
            now_ms: input.now,
            format: input.format,
            explore: input.explore,
            shown: &input.shown,
            films: &input.films,
            ratings: &input.ratings,
        };
        let Some(index) = index else {
            let made = match model {
                Some(model) => shelves::from_model(model, &request, &self.told),
                None => self.listed_only(input.format, None),
            };
            return (made, Vec::new());
        };
        let mut listed = Listed::default();
        if model.is_none() {
            if input.format.allows(TitleKind::Movie) {
                for shelf in self.listed_only(Format::Movies, Some(index)) {
                    match shelf.id {
                        NEW => listed.new = shelf.choices,
                        FOR_YOU => listed.for_you = shelf.choices,
                        _ => listed.lesser_known = shelf.choices,
                    }
                }
            }
            if input.format.allows(TitleKind::Series) {
                let made = self.listed_only(Format::Series, Some(index)).into_iter();
                let mut first = made.filter(|s| s.id == FOR_YOU);
                listed.series = first.next().map_or(Vec::new(), |s| s.choices);
            }
        }
        let numberless = RefCell::new(Vec::new());
        let resolve = |show: &Show| -> Option<Key> {
            let imdb = show.imdb?;
            match input.numbers.get(&imdb) {
                Some(0) => None,
                Some(tmdb) => Some((TitleKind::Series, *tmdb)),
                None => {
                    let mut wanted = numberless.borrow_mut();
                    if wanted.len() < LOOKED_UP && !wanted.contains(&imdb) {
                        wanted.push(imdb);
                    }
                    None
                }
            }
        };
        let weights = Weights::default();
        let made = shelves::from_index(
            index, model, &request, &self.told, &weights, listed, &resolve,
        );
        (made, numberless.into_inner())
    }
}

/// Everything a round is made from, and what came of reading it.
struct Gathered {
    tools: Tools,
    stamp: u64,
    unknown: Vec<Key>,
    failed: Option<String>,
}

/// Read, or known from before.
enum Found {
    Same(Option<Round>),
    New(Box<Gathered>),
}

/// Read all of it, unless it is the very same as last time, as `last` says,
/// or without one the round the shelves were left by. `lists` asks for
/// TMDB's lists even where a model does without them.
async fn gather(
    store: &Store,
    host: &impl Host,
    data: PathBuf,
    profile: ProfileId,
    last: Option<u64>,
    lists: bool,
) -> Result<Found> {
    let wants_lists = lists;
    let now = torflix_store::now_ms();
    let (file, index) = (model_file(&data), catalog_folder(&data).in_use());
    let marks = [mark(&file), index.as_deref().and_then(mark)];
    let fresh = last.is_none() && !wants_lists;
    let version = host.version().to_owned();
    let (input, lists, left) = store
        .run(move |r| {
            r.forget_cards(now - CARDS_KEPT_MS)?;
            r.forget_imdb_links(now - CARDS_KEPT_MS)?;
            let left = match fresh {
                true => Round::saved(r, profile, &version)?,
                false => None,
            };
            let input = Input::read(r, profile, now)?;
            Ok((input, r.suggestions_changed()?, left))
        })
        .await?;
    // The lists matter with a model too: it may turn out to be damaged.
    let stamp = input.stamp(profile, &marks, lists);
    if last == Some(stamp) {
        return Ok(Found::Same(None));
    }
    if let Some(left) = left.filter(|left| left.stamp == stamp) {
        return Ok(Found::Same(Some(left)));
    }
    let had = marks[0].is_some();
    let (model, index) = host
        .work(move || {
            let model = had.then(|| Model::open(&file)).transpose();
            (model, index.map(|path| Index::open(&path)).transpose())
        })
        .await;
    let mut failed = Vec::new();
    let mut usable = |e: anyhow::Error| failed.push(format!("{e:#}"));
    let model = model.map_err(&mut usable).ok().flatten();
    let index = index.map_err(&mut usable).ok().flatten();
    // What a title is comes from the index where it can.
    let mut told: HashMap<Key, Described> = HashMap::new();
    let mut unknown: Vec<Key> = Vec::new();
    // The model knows who watches a film, but not what it is.
    let mut films: Vec<Key> = Vec::new();
    for title in &input.history {
        if title.verdict(now).is_none() {
            continue;
        }
        if model.as_ref().is_some_and(|m| m.find(title.key).is_some()) {
            if title.key.0 == TitleKind::Movie {
                films.push(title.key);
            }
            continue;
        }
        match index
            .as_ref()
            .and_then(|i| Some(i.show(i.find(title.key)?)))
        {
            Some(show) => drop(told.insert(title.key, show.described())),
            None => unknown.push(title.key),
        }
    }
    let asked = unknown.clone();
    let alone = model.is_none();
    let (input, more, lists) = store
        .run(move |r| {
            let mut told = HashMap::new();
            for key in asked.into_iter().chain(films) {
                if let Some(described) = describe(r, key)? {
                    told.insert(key, described);
                }
            }
            let lists = match alone || wants_lists {
                true => candidates(r, &input)?,
                false => Default::default(),
            };
            Ok((input, told, lists))
        })
        .await?;
    unknown.retain(|key| !more.contains_key(key));
    if alone && index.is_none() {
        // The lists need no descriptions.
        unknown.clear();
    }
    told.extend(more);
    Ok(Found::New(Box::new(Gathered {
        tools: Tools {
            input,
            model,
            index,
            told,
            lists,
        },
        stamp,
        unknown,
        failed: (!failed.is_empty()).then(|| failed.join("; ")),
    })))
}

/// Make a profile's suggestions and save them, unless they were made from
/// the very same things last time, as `last` says. Without one, those in the
/// database stay if they were.
pub async fn make(
    store: &Store,
    host: &impl Host,
    data: PathBuf,
    profile: ProfileId,
    last: Option<u64>,
) -> Result<Option<Made>> {
    let Gathered {
        tools,
        stamp,
        unknown,
        failed,
    } = match gather(store, host, data, profile, last, false).await? {
        Found::New(gathered) => *gathered,
        Found::Same(left) => return Ok(left.map(Round::made)),
    };
    let about = tools.index.as_ref().map(|i| i.about().clone());
    let alone = tools.model.is_none();
    let (shelves, numberless) = host
        .work(move || {
            let (made, numberless) = tools.shelves();
            (saved(made), numberless)
        })
        .await;
    let round = Round {
        app: host.version().into(),
        stamp,
        unknown: unknown.into_iter().map(seed_name).collect(),
        numberless,
        model: !alone,
        index: about,
    };
    // A file that could not be read is tried again, and said to be so.
    let kept = failed
        .is_none()
        .then(|| serde_json::to_string(&round))
        .transpose()?;
    let changed = store
        .run(move |r| {
            r.save_round(profile, kept.as_deref())?;
            let mut changed = false;
            for (shelf, _) in SHELVES {
                let made = shelves.iter().find(|(id, ..)| *id == shelf);
                let (title, picks) = made.map_or((None, &[][..]), |(_, t, p)| (t.as_deref(), p));
                changed |= r.save_picks(profile, shelf, picks)?;
                changed |= r.name_shelf(profile, shelf, title)?;
            }
            Ok(changed)
        })
        .await?;
    Ok(Some(Made {
        changed,
        failed,
        ..round.made()
    }))
}

/// Series whose makers and cast are read in one run from the app. The rest
/// follow in the next ones: Wikidata lets nobody hurry.
const FACTS: usize = 1000;

/// Bring the catalog of series up to date and put it to use: what
/// `torflix-catalog run` does, for whoever has only the app. It takes
/// minutes, and what it did stays if it is cut short.
pub fn refresh_catalog(data: &Path, mut said: impl FnMut(&str)) -> Result<torflix_catalog::Report> {
    use torflix_catalog::run::Lock;
    let folder = catalog_folder(data);
    let _lock = Lock::take(&folder, None)?;
    let config = torflix_catalog::Config::read(&folder)?;
    let known = torflix_catalog::encode::KNOWN;
    let at = folder.0.join("encoder").join(&config.encoder);
    if let Some(known) = known.iter().find(|k| k.name == config.encoder)
        && !at.join("model.safetensors").is_file()
    {
        said("Downloading what reads descriptions, about 90 MB");
        // Without it series are still told apart by their facts.
        if let Err(e) = known.fetch(&at, &config.agent) {
            log::warn!("The encoder could not be fetched: {e:#}");
        }
    }
    let mut catalog = torflix_catalog::Catalog::open(&folder.0)?;
    let web = torflix_catalog::web::Online::new(&catalog.config.agent, catalog.config.requests)?;
    let mut limits = torflix_catalog::Limits::of(&catalog.config);
    limits.facts = FACTS;
    // The computer is in use.
    limits.threads = (limits.threads / 2).max(1);
    catalog.refresh(&web, &limits, said)
}

/// A way to make suggestions, by what it draws on.
pub fn way(model: bool, index: bool) -> &'static str {
    match (model, index) {
        (true, true) => "The recommendation model and the series catalog",
        (true, false) => "The recommendation model",
        (false, true) => "The series catalog and TMDB's lists",
        (false, false) => "TMDB's lists of related titles",
    }
}

/// Titles of each comparison, on each side.
pub const COMPARED: usize = 6;

/// Two lists for the viewer to compare without knowing which is which: one
/// made as Home's is, the other in another way there is. Both are left
/// without what stands on the other. `turn` picks the other way and which
/// part of the lists is shown, `swap` the side each stands on.
pub async fn pair(
    store: &Store,
    host: &impl Host,
    data: PathBuf,
    profile: ProfileId,
    turn: usize,
    swap: bool,
) -> Result<Option<(Side, Side)>> {
    let Found::New(gathered) = gather(store, host, data, profile, None, true).await? else {
        anyhow::bail!("Nothing to compare");
    };
    let tools = gathered.tools;
    let made = host.work(move || {
        let mut tools = tools;
        // One way knows series far better than films: only like is set
        // against like.
        if tools.input.format == Format::Mixed {
            tools.input.format = Format::Series;
        }
        let (model, index) = (tools.model.as_ref(), tools.index.as_ref());
        // Each once, Home's own first.
        let mut ways = vec![(model, index), (model, None), (None, index), (None, None)];
        let mut seen = HashSet::new();
        // The catalog has no films, and so makes no other list of them.
        let films = tools.input.format == Format::Movies;
        ways.retain(|(m, i)| seen.insert((m.is_some(), i.is_some() && !films)));
        let first = |(model, index): (Option<&Model>, Option<&Index>)| -> Side {
            let (made, _) = tools.shelves_with(model, index);
            let shelf = made.into_iter().find(|s| s.id == FOR_YOU);
            let choices = shelf.map_or(Vec::new(), |s| s.choices);
            Side {
                method: way(model.is_some(), index.is_some()).into(),
                titles: choices
                    .into_iter()
                    .map(|c| Shown {
                        kind: c.key.0.as_str().into(),
                        id: c.key.1,
                        name: match c.year {
                            Some(year) => format!("{} ({year})", c.name),
                            None => c.name,
                        },
                    })
                    .collect(),
            }
        };
        if ways.len() < 2 {
            return None;
        }
        let (mut a, mut b) = (first(ways[0]), first(ways[1 + turn % (ways.len() - 1)]));
        // What both suggest says nothing of which is better.
        let of = |side: &Side| -> HashSet<(String, u64)> {
            let some = side.titles.iter().take(40);
            some.map(|t| (t.kind.clone(), t.id)).collect()
        };
        let (in_a, in_b) = (of(&a), of(&b));
        a.titles.retain(|t| !in_b.contains(&(t.kind.clone(), t.id)));
        b.titles.retain(|t| !in_a.contains(&(t.kind.clone(), t.id)));
        let from = turn / (ways.len() - 1) * COMPARED;
        a.titles = a.titles.drain(..).skip(from).take(COMPARED).collect();
        let shown = of(&a);
        b.titles
            .retain(|t| !shown.contains(&(t.kind.clone(), t.id)));
        b.titles = b.titles.drain(..).skip(from).take(COMPARED).collect();
        let enough = a.titles.len() >= 3 && b.titles.len() >= 3;
        enough.then_some(if swap { (b, a) } else { (a, b) })
    });
    Ok(made.await)
}

/// How the lists of one way did in the comparisons, and what became of the
/// titles on them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub method: String,
    pub lists: usize,
    pub preferred: usize,
    /// Liked along with the other, and neither liked.
    pub both: usize,
    pub neither: usize,
    pub titles: usize,
    pub tried: usize,
    pub continued: usize,
    pub enjoyed: usize,
}

pub fn tally(comparisons: &[Comparison], history: &[Watched]) -> Vec<Tally> {
    let mut all: Vec<Tally> = Vec::new();
    let watched: HashMap<(&str, u64), &Watched> = history
        .iter()
        .map(|t| ((t.key.0.as_str(), t.key.1), t))
        .collect();
    let mut counted = HashSet::new();
    for c in comparisons.iter().filter(|c| c.vote != Vote::Skip) {
        for (side, own) in [(&c.left, Vote::Left), (&c.right, Vote::Right)] {
            let at = all.iter().position(|t| t.method == side.method);
            let at = at.unwrap_or_else(|| {
                all.push(Tally {
                    method: side.method.clone(),
                    ..Tally::default()
                });
                all.len() - 1
            });
            let tally = &mut all[at];
            tally.lists += 1;
            tally.preferred += usize::from(c.vote == own);
            tally.both += usize::from(c.vote == Vote::Both);
            tally.neither += usize::from(c.vote == Vote::Neither);
            for title in &side.titles {
                if !counted.insert((side.method.clone(), title.kind.clone(), title.id)) {
                    continue;
                }
                tally.titles += 1;
                let Some(t) = watched.get(&(title.kind.as_str(), title.id)) else {
                    continue;
                };
                if !t.seen() || t.last_ms.is_none_or(|at| at < c.at_ms) {
                    continue;
                }
                tally.tried += 1;
                let on = t.finished || t.episodes >= SERIES_TRIED;
                tally.continued += usize::from(on);
                let said = t.rating.or(t.opinion.map(|o| o.rating()));
                let good = said.map_or(t.favorite, |r| r >= 7.);
                tally.enjoyed += usize::from(good);
            }
        }
    }
    all
}

/// Something to ask TMDB for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fetch {
    Popular,
    /// What came out lately, of both kinds.
    Released,
    Card(Key),
    Related(Key),
    /// TMDB's number of a series, by IMDb's.
    Number(u32),
}

/// What suggestions are made with, as far as it says what to ask for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct With {
    pub model: bool,
    pub index: bool,
    /// Titles of the history that nothing here describes.
    pub unknown: Vec<Key>,
    pub numberless: Vec<u32>,
}

/// What is missing or old, the most useful first, at most a batch of it.
/// `apart` could not be found before. Cards of titles on Home come alone,
/// so that their posters show soon.
pub fn due(
    r: &Repo,
    profile: ProfileId,
    with: &With,
    apart: &HashSet<Fetch>,
    now: i64,
) -> Result<Vec<Fetch>> {
    let old = |seed: &str, every: i64| -> Result<bool> {
        Ok(r.suggestions_fetched(seed)?
            .is_none_or(|at| now - at > every))
    };
    let mut wanted = Vec::new();
    // A series without a number is on no shelf yet, and may belong there.
    wanted.extend(with.numberless.iter().map(|imdb| Fetch::Number(*imdb)));
    for (shelf, shown) in SHELVES {
        for pick in r.picks(profile, shelf)?.into_iter().take(shown) {
            if r.suggested_title(pick.key)?.is_none() {
                wanted.push(Fetch::Card(pick.key));
            }
        }
    }
    wanted.retain(|fetch| !apart.contains(fetch));
    if !wanted.is_empty() {
        return Ok(wanted);
    }
    let history = r.history(profile, now)?;
    let films = r.profile_settings(profile)?.format != Format::Series;
    let parts: Vec<Part> = history
        .iter()
        .map(|t| Part {
            verdict: t.verdict(now),
            age_days: t.age_days(now),
        })
        .collect();
    let mut liked: Vec<(f32, Key)> = weigh(&parts)
        .into_iter()
        .zip(&history)
        .filter(|(says, _)| *says != Says::default())
        // What was disliked speaks too, against what is related to it.
        .map(|(says, t)| (says.watched + 2. * says.lately + says.away.abs(), t.key))
        .collect();
    if with.model || with.index {
        wanted.extend(with.unknown.iter().map(|key| Fetch::Card(*key)));
    }
    if (films || !with.index) && old(RELEASED[0].0, LISTS_EVERY_MS)? {
        wanted.push(Fetch::Released);
    }
    if with.model {
        let carded = r.carded()?;
        for (seed, _) in RELEASED {
            let listed = r.suggestions(&[seed.into()])?.into_iter();
            let missing = listed
                .map(|row| row.title.key())
                .filter(|k| !carded.contains(k));
            wanted.extend(missing.map(Fetch::Card));
        }
        liked.sort_by_key(|(_, key)| {
            let at = history.iter().position(|t| t.key == *key);
            at.unwrap_or(usize::MAX)
        });
        liked.truncate(LATEST);
    } else {
        if with.index && !films {
            // The index knows what a film is; its lists are full of films.
            liked.retain(|(_, key)| key.0 == TitleKind::Series);
        }
        if old(POPULAR, LISTS_EVERY_MS)? {
            wanted.push(Fetch::Popular);
        }
        liked.sort_by(|a, b| b.0.total_cmp(&a.0));
    }
    for (_, key) in liked {
        if wanted.len() >= BATCH + apart.len() {
            break;
        }
        if old(&seed_name(key), RELATED_EVERY_MS)? {
            wanted.push(Fetch::Related(key));
        }
    }
    let mut asked = HashSet::new();
    wanted.retain(|fetch| !apart.contains(fetch) && asked.insert(*fetch));
    wanted.truncate(BATCH);
    Ok(wanted)
}

/// What a batch of requests came to.
#[derive(Default)]
pub struct Fetched {
    pub saved: usize,
    /// TMDB no longer has these.
    pub gone: Vec<Fetch>,
    /// Why it stopped before the end.
    pub failure: Option<String>,
}

fn kind_of(kind: Kind) -> TitleKind {
    match kind {
        Kind::Movie => TitleKind::Movie,
        Kind::Series => TitleKind::Series,
    }
}

pub fn title_ref(suggested: tmdb::Suggested) -> TitleRef {
    let hit = suggested.hit;
    TitleRef {
        kind: kind_of(hit.kind),
        tmdb_id: hit.id,
        name: hit.name,
        year: hit.year,
        overview: hit.overview,
        poster: hit.poster,
        genres: suggested.genres,
    }
}

fn card(details: tmdb::Title) -> Card {
    let (makers, cast) = (details.makers(), details.cast());
    Card {
        title: TitleRef {
            kind: kind_of(details.kind),
            tmdb_id: details.id,
            name: details.name,
            year: year(details.date.as_deref()),
            overview: details.overview,
            poster: details.poster,
            // As Torflix names them, which is what its filters go by.
            genres: details
                .genres
                .iter()
                .flat_map(|g| torflix_core::settings::genre_names(g))
                .map(|g| (*g).to_owned())
                .collect(),
        },
        makers,
        cast,
        language: details.original_language,
        released: details.date,
    }
}

/// A day some days before `now`, as TMDB writes it.
fn days_ago(now: i64, days: i64) -> String {
    jiff::Timestamp::from_millisecond(now - days * DAY_MS)
        .map(|at| at.strftime("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn ask(http: &Http, key: &str, store: &Store, fetch: Fetch) -> Result<(), Trouble> {
    let save = |seed: String, listed: Vec<tmdb::Suggested>| {
        store.run_blocking(move |r| {
            let ratings = listed.iter().map(|s| (kind_of(s.hit.kind), s));
            let ratings = ratings.map(|(kind, s)| ((kind, s.hit.id), s.rating, s.votes));
            r.save_ratings(&ratings.collect::<Vec<_>>())?;
            let titles: Vec<TitleRef> = listed.into_iter().map(title_ref).collect();
            r.save_suggestions(&seed, &titles)
        })
    };
    match fetch {
        Fetch::Popular => save(POPULAR.into(), meta::popular(http, key)?)?,
        Fetch::Related((kind, id)) => {
            save(seed_name((kind, id)), meta::related(http, key, kind, id)?)?
        }
        Fetch::Card((kind, id)) => {
            let details = meta::details(http, key, tmdb_kind(kind), id)?;
            let rating = ((kind, details.id), details.rating, details.votes);
            let card = card(details);
            store.run_blocking(move |r| {
                r.save_ratings(&[rating])?;
                r.save_card(&card)
            })?;
        }
        Fetch::Number(imdb) => {
            let id = format!("tt{imdb:07}");
            let found = meta::by_imdb(http, key, &id, Kind::Series)?;
            store.run_blocking(move |r| r.save_imdb_link(imdb, found))?;
        }
        Fetch::Released => {
            let now = torflix_store::now_ms();
            for ((seed, kind), days) in RELEASED.into_iter().zip(NEW_DAYS) {
                let mut titles: Vec<tmdb::Suggested> = Vec::new();
                for page in 1..=PAGES {
                    let found = meta::released(
                        http,
                        key,
                        kind,
                        // Shown somewhere in the year before, which leaves
                        // out new discs of old movies.
                        [
                            &days_ago(now, days + 365),
                            &days_ago(now, days),
                            &days_ago(now, 0),
                        ],
                        page,
                    )?;
                    let last = found.len() < 20;
                    titles.extend(found);
                    if last {
                        break;
                    }
                }
                save(seed.into(), titles)?;
            }
        }
    }
    Ok(())
}

enum Trouble {
    Tmdb(torflix_providers::Error),
    Store(anyhow::Error),
}

impl From<torflix_providers::Error> for Trouble {
    fn from(e: torflix_providers::Error) -> Self {
        Self::Tmdb(e)
    }
}

impl From<anyhow::Error> for Trouble {
    fn from(e: anyhow::Error) -> Self {
        Self::Store(e)
    }
}

/// Ask TMDB for a batch, one after the other, saving each answer. A title
/// it does not have is noted; anything else that fails ends the batch, and
/// what was not asked for waits for the next one.
pub fn fetch(http: &Arc<Http>, key: &str, store: &Store, batch: &[Fetch]) -> Fetched {
    let mut done = Fetched::default();
    for fetch in batch {
        match ask(http, key, store, *fetch) {
            Ok(()) => done.saved += 1,
            Err(Trouble::Tmdb(e)) if e.failure == Failure::NotFound => done.gone.push(*fetch),
            Err(Trouble::Tmdb(e)) => {
                done.failure = Some(e.to_string());
                break;
            }
            Err(Trouble::Store(e)) => {
                done.failure = Some(format!("{e:#}"));
                break;
            }
        }
    }
    done
}

/// What the model in use says of itself.
pub fn about(file: &Path) -> Result<torflix_recommend::About> {
    Ok(Model::open(file)?.about().clone())
}

/// Check that a file is a model, then keep a copy of it in the data folder:
/// the file itself may be on a drive that is not always there.
pub fn keep_model(chosen: &Path, data: &Path) -> Result<torflix_recommend::About> {
    let about = about(chosen)?;
    let (kept, part) = (model_file(data), data.join("recommender.part"));
    if chosen != kept {
        std::fs::copy(chosen, &part).context("The model could not be copied")?;
        std::fs::rename(&part, &kept).context("The model could not be put in place")?;
    }
    Ok(about)
}

/// Why a title is suggested, for its own page.
pub fn why(r: &Repo, profile: ProfileId, key: Key) -> Result<Option<String>> {
    for (shelf, _) in SHELVES {
        let picks = r.picks(profile, shelf)?;
        let Some(pick) = picks.into_iter().find(|p| p.key == key) else {
            continue;
        };
        // On a shelf named after a title a card says no more than of what kind
        // it is.
        let told = |line: &&String| Some(*line) != pick.because.kind.as_ref();
        if let Some(line) = pick.because.line.as_ref().filter(told) {
            return Ok(Some(format!("Suggested for you: {}", lower(line))));
        }
        let names = pick.because.names.len();
        return Ok((names > 0).then(|| {
            let more = match pick.because.speak > names {
                true => " titles of your history",
                false => ", from your history",
            };
            let because = Because {
                line: None,
                ..pick.because.clone()
            };
            format!("Suggested for you: {}{more}", lower(&reason(&because, 3)))
        }));
    }
    Ok(None)
}

/// A reason as it goes on after other words. TMDB keeps its capitals, and so
/// does what is named after a people or a place.
fn lower(text: &str) -> String {
    let first = text.split([' ', ',']).next().unwrap_or_default();
    if first == "TMDB" || first == "Western" || shelves::is_from(first) {
        return text.to_owned();
    }
    let mut rest = text.chars();
    let first = rest.next().map(|c| c.to_lowercase().to_string());
    first.unwrap_or_default() + rest.as_str()
}

/// Why a title was suggested, in a sentence part: "Crime drama, like The Wire
/// and 12 more", "Watched by fans of Dark". `most` limits the names.
pub fn reason(because: &Because, most: usize) -> String {
    if let Some(line) = &because.line {
        return line.clone();
    }
    let names = &because.names[..because.names.len().min(most)];
    match names {
        [] => because.note.clone().unwrap_or_default(),
        names => shelves::named(names, because.speak, because.tie, because.kind.as_deref()),
    }
}

#[cfg(test)]
mod tests {
    use torflix_store::Db;

    use super::*;

    struct Here;

    impl Host for Here {
        fn version(&self) -> &str {
            "1.0.0"
        }

        async fn work<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> T {
            work()
        }
    }

    fn listed(nth: u64) -> TitleRef {
        // With a number alone they would be parts of one story.
        const NAMES: [&str; 8] = [
            "Amber", "Coral", "Garnet", "Jade", "Onyx", "Opal", "Pearl", "Topaz",
        ];
        TitleRef {
            kind: TitleKind::Movie,
            // No real film is of such a number.
            tmdb_id: 900_000_000 + nth,
            name: NAMES[nth as usize - 1].into(),
            year: Some(2020),
            overview: String::new(),
            poster: None,
            genres: vec!["Drama".into()],
        }
    }

    /// A start finds the shelves as they were left, and makes them anew only
    /// when something they are made from changed.
    #[test]
    fn a_start_leaves_the_shelves_as_they_are() {
        futures_lite::future::block_on(shelves_stay());
    }

    async fn shelves_stay() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().to_path_buf();
        let store = Store::spawn(Db::open_in_memory().unwrap());
        let list = |ids: std::ops::Range<u64>| {
            let titles: Vec<TitleRef> = ids.map(listed).collect();
            store
                .run_blocking(move |r| r.save_suggestions(POPULAR, &titles))
                .unwrap();
        };
        list(1..9);
        let ada = store
            .run_blocking(|r| Ok(r.create_profile("Ada")?.id))
            .unwrap();
        let picks = || {
            store
                .run_blocking(move |r| r.picks(ada, FOR_YOU))
                .unwrap()
                .len()
        };
        let start = async || {
            make(&store, &Here, folder.clone(), ada, None)
                .await
                .unwrap()
                .expect("what the shelves were made with")
        };

        let first = start().await;
        assert!(first.changed);
        assert_eq!(picks(), 8);
        // Taken away behind its back: a round that is not made again does
        // not bring them back.
        store
            .run_blocking(move |r| r.save_picks(ada, FOR_YOU, &[]))
            .unwrap();
        let second = start().await;
        assert!(!second.changed);
        assert_eq!((second.stamp, picks()), (first.stamp, 0));
        assert!(second.unknown == first.unknown && second.numberless == first.numberless);

        // Another list, and they are made.
        list(1..7);
        let third = start().await;
        assert!(third.changed);
        assert_eq!(picks(), 6);
        // The same by a model that cannot be read. It is tried at each
        // start, and the page can say why each time.
        std::fs::write(model_file(&folder), b"no model").unwrap();
        for _ in 0..2 {
            assert!(start().await.failed.is_some());
        }
        std::fs::remove_file(model_file(&folder)).unwrap();
        assert!(start().await.failed.is_none());

        // Another version of Torflix makes its own.
        store
            .run_blocking(move |r| {
                let round = r.round(ada)?.unwrap();
                r.save_picks(ada, FOR_YOU, &[])?;
                r.save_round(ada, Some(&round.replace("1.0.0", "0.0.1")))
            })
            .unwrap();
        assert!(start().await.changed);
        assert_eq!(picks(), 6);
    }
}
