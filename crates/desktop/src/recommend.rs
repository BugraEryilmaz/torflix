//! Suggestions made from a profile's whole history, in the background: by
//! the recommendation model, if the viewer chose one, or from what TMDB
//! lists as related to each title. What is made is saved, and Home reads it
//! from there, so it is the same offline.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use gpui::BackgroundExecutor;
use torflix_core::ProfileId;
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::suggest::{self, Candidate, Key, Past, Taste};
use torflix_core::policy::taste::{Part, Says, Watched, weigh};
use torflix_providers::{Failure, Http, Kind, meta, tmdb};
use torflix_recommend::{Described, Model, Release};
use torflix_store::{Because, Card, POPULAR, Picked, Repo, Store, TitleRef, seed_key, seed_name};

/// Home's shelves, by the names their picks are saved under.
pub const FOR_YOU: &str = "for you";
pub const NEW: &str = "new";
pub const LESSER_KNOWN: &str = "lesser known";

/// Picks shown of a shelf.
pub const SHOWN: usize = 40;
/// New releases shown. There are fewer to choose from.
pub const SHOWN_NEW: usize = 20;
/// More is saved than shown, so that one taken off leaves no gap.
const KEPT: usize = 100;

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
        let title = saved.title;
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
            overview: title.overview,
            genres: title.genres,
            language: title.original_language.unwrap_or_default(),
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
    now: i64,
}

/// What is never suggested: anything of the history, and the watchlist.
pub fn left_out(r: &Repo, profile: ProfileId, history: &[Watched]) -> Result<HashSet<Key>> {
    let feedback = r.feedback(profile)?;
    let kept = feedback.iter().filter(|f| f.watchlist.is_some());
    Ok(history
        .iter()
        .map(|t| t.key)
        .chain(kept.map(|f| f.title.key()))
        .collect())
}

impl Input {
    fn read(r: &Repo, profile: ProfileId, now: i64) -> Result<Self> {
        let history = r.history(profile, now)?;
        let mut releases = Vec::new();
        for (seed, _) in RELEASED {
            for row in r.suggestions(&[seed.into()])? {
                if let Some(card) = r.card(row.title.key())? {
                    releases.push(Release {
                        key: row.title.key(),
                        name: card.title.name.clone(),
                        told: described(&card),
                    });
                }
            }
        }
        let carded = r.carded()?;
        Ok(Self {
            carded: history.iter().filter(|t| carded.contains(&t.key)).count(),
            exclude: left_out(r, profile, &history)?,
            genres: r.profile_settings(profile)?.genres,
            history,
            releases,
            now,
        })
    }

    /// The same for the same input, so that nothing is made twice. Time
    /// changes it once a day.
    fn stamp(&self, profile: ProfileId, model: Option<(u64, i64)>, lists: i64) -> u64 {
        let mut hash = DefaultHasher::new();
        let mut exclude: Vec<(&str, u64)> = self
            .exclude
            .iter()
            .map(|key| (key.0.as_str(), key.1))
            .collect();
        exclude.sort_unstable();
        (
            profile.0,
            model,
            lists,
            self.carded,
            self.now / DAY_MS,
            exclude,
        )
            .hash(&mut hash);
        format!("{:?} {:?}", self.history, self.genres).hash(&mut hash);
        for release in &self.releases {
            (release.key.0.as_str(), release.key.1).hash(&mut hash);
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

/// Titles that could be suggested without a model: those TMDB lists as
/// related to any title of the history, and the popular ones.
fn candidates(r: &Repo, input: &Input) -> Result<(Vec<Candidate>, Taste, HashMap<Key, TitleRef>)> {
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
            });
            found.len() - 1
        });
        match seed_key(&row.seed) {
            Some(seed) => found[at].related.push((seed, row.position)),
            None => found[at].popular = Some(row.position),
        }
        titles.entry(key).or_insert(row.title);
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
    };
    Ok((found, taste, titles))
}

type Shelves = Vec<(&'static str, Vec<Picked>)>;

fn without_model(found: &[Candidate], taste: &Taste, titles: &HashMap<Key, TitleRef>) -> Shelves {
    let picks = suggest::recommend(found, taste, KEPT)
        .into_iter()
        .filter_map(|s| {
            let title = titles.get(&s.key)?;
            Some(Picked {
                key: s.key,
                name: title.name.clone(),
                year: title.year,
                because: Because {
                    names: s.because,
                    speak: s.speak,
                    note: s.note,
                },
            })
        })
        .collect();
    vec![
        (FOR_YOU, picks),
        (NEW, Vec::new()),
        (LESSER_KNOWN, Vec::new()),
    ]
}

fn with_model(model: &Model, input: &Input, told: &HashMap<Key, Described>) -> Shelves {
    let reading = model.read_history(&input.history, &input.genres, input.now, |key| {
        told.get(&key).cloned()
    });
    let note = match (reading.titles(), input.genres.is_empty()) {
        (1.., _) => "Goes with everything you watched",
        (0, false) => "Popular in the genres you chose",
        (0, true) => "Popular now",
    };
    let saved = |pick: torflix_recommend::Pick| Picked {
        key: pick.key,
        name: pick.name,
        year: pick.year,
        because: Because {
            note: pick.because.is_empty().then(|| note.to_owned()),
            names: pick.because.into_iter().map(|r| r.name).collect(),
            speak: pick.speak,
        },
    };
    let mut taken = input.exclude.clone();
    let mut shelves = Shelves::new();
    // No title stands on two shelves.
    for (shelf, shown) in [(NEW, SHOWN_NEW), (FOR_YOU, SHOWN), (LESSER_KNOWN, SHOWN)] {
        let picks = match shelf {
            NEW => reading.new_releases(&input.releases, &taken, 2 * SHOWN_NEW),
            FOR_YOU => reading.recommended(&taken, KEPT),
            // Of what nobody has told the model anything, it can only say
            // that few people know it.
            _ if reading.titles() == 0 => Vec::new(),
            _ => reading.lesser_known(&taken, KEPT),
        };
        taken.extend(picks.iter().take(shown).map(|p| p.key));
        shelves.push((shelf, picks.into_iter().map(saved).collect()));
    }
    shelves
}

/// What one round came to.
pub struct Made {
    /// What it was made from: see [`make`].
    pub stamp: u64,
    /// Home has something else to show.
    pub changed: bool,
    /// Titles of the history the model does not know, for TMDB to describe.
    pub unknown: Vec<Key>,
    /// It was made with the model.
    pub model: bool,
    /// Why the chosen model could not be read.
    pub failed: Option<String>,
}

/// Make a profile's suggestions and save them, unless they were made from
/// the very same things last time, as `last` says.
pub async fn make(
    store: &Store,
    executor: &BackgroundExecutor,
    file: PathBuf,
    profile: ProfileId,
    last: Option<u64>,
) -> Result<Option<Made>> {
    let now = torflix_store::now_ms();
    let mark = std::fs::metadata(&file).ok().map(|m| {
        let changed = m.modified().ok();
        let changed = changed.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        (m.len(), changed.map_or(0, |d| d.as_millis() as i64))
    });
    let (input, lists) = store
        .run(move |r| {
            r.forget_cards(now - CARDS_KEPT_MS)?;
            Ok((Input::read(r, profile, now)?, r.suggestions_changed()?))
        })
        .await?;
    // With a model, what is related to what does not matter.
    let stamp = input.stamp(profile, mark, if mark.is_some() { 0 } else { lists });
    if last == Some(stamp) {
        return Ok(None);
    }
    let model = match mark {
        Some(_) => Some(executor.spawn(async move { Model::open(&file) }).await),
        None => None,
    };
    let (model, failed) = match model {
        Some(Ok(model)) => (Some(model), None),
        Some(Err(e)) => (None, Some(format!("{e:#}"))),
        None => (None, None),
    };
    let mut unknown = Vec::new();
    let made_with = model.is_some();
    let shelves = match model {
        Some(model) => {
            unknown = input
                .history
                .iter()
                .filter(|t| model.find(t.key).is_none() && t.verdict(now).is_some())
                .map(|t| t.key)
                .collect();
            let asked = unknown.clone();
            let told = store
                .run(move |r| {
                    let mut told = HashMap::new();
                    for key in asked {
                        if let Some(described) = describe(r, key)? {
                            told.insert(key, described);
                        }
                    }
                    Ok(told)
                })
                .await?;
            unknown.retain(|key| !told.contains_key(key));
            executor
                .spawn(async move { with_model(&model, &input, &told) })
                .await
        }
        None => {
            let (found, taste, titles) = store.run(move |r| candidates(r, &input)).await?;
            executor
                .spawn(async move { without_model(&found, &taste, &titles) })
                .await
        }
    };
    let changed = store
        .run(move |r| {
            let mut changed = false;
            for (shelf, picks) in shelves {
                changed |= r.save_picks(profile, shelf, &picks)?;
            }
            Ok(changed)
        })
        .await?;
    Ok(Some(Made {
        stamp,
        changed,
        unknown,
        model: made_with,
        failed,
    }))
}

/// Something to ask TMDB for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fetch {
    Popular,
    /// What came out lately, of both kinds.
    Released,
    Card(Key),
    Related(Key),
}

/// What is missing or old, the most useful first, at most a batch of it.
/// `apart` could not be found before. Cards of titles on Home come alone,
/// so that their posters show soon.
pub fn due(
    r: &Repo,
    profile: ProfileId,
    model: bool,
    unknown: &[Key],
    apart: &HashSet<Fetch>,
    now: i64,
) -> Result<Vec<Fetch>> {
    let old = |seed: &str, every: i64| -> Result<bool> {
        Ok(r.suggestions_fetched(seed)?
            .is_none_or(|at| now - at > every))
    };
    let mut wanted = Vec::new();
    for (shelf, shown) in [(NEW, SHOWN_NEW), (FOR_YOU, SHOWN), (LESSER_KNOWN, SHOWN)] {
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
    if model {
        wanted.extend(unknown.iter().map(|key| Fetch::Card(*key)));
        if old(RELEASED[0].0, LISTS_EVERY_MS)? {
            wanted.push(Fetch::Released);
        }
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

pub fn title_ref(suggested: tmdb::Suggested) -> TitleRef {
    let hit = suggested.hit;
    TitleRef {
        kind: match hit.kind {
            Kind::Movie => TitleKind::Movie,
            Kind::Series => TitleKind::Series,
        },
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
            kind: match details.kind {
                Kind::Movie => TitleKind::Movie,
                Kind::Series => TitleKind::Series,
            },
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
    let list = |listed: Vec<tmdb::Suggested>| -> Vec<TitleRef> {
        listed.into_iter().map(title_ref).collect()
    };
    match fetch {
        Fetch::Popular => {
            let titles = list(meta::popular(http, key)?);
            store.run_blocking(move |r| r.save_suggestions(POPULAR, &titles))?;
        }
        Fetch::Related((kind, id)) => {
            let titles = list(meta::related(http, key, kind, id)?);
            store.run_blocking(move |r| r.save_suggestions(&seed_name((kind, id)), &titles))?;
        }
        Fetch::Card((kind, id)) => {
            let card = card(meta::details(http, key, tmdb_kind(kind), id)?);
            store.run_blocking(move |r| r.save_card(&card))?;
        }
        Fetch::Released => {
            let now = torflix_store::now_ms();
            for ((seed, kind), days) in RELEASED.into_iter().zip(NEW_DAYS) {
                let mut titles: Vec<TitleRef> = Vec::new();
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
                    titles.extend(list(found));
                    if last {
                        break;
                    }
                }
                store.run_blocking(move |r| r.save_suggestions(seed, &titles))?;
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
    for shelf in [FOR_YOU, NEW, LESSER_KNOWN] {
        let picks = r.picks(profile, shelf)?;
        let Some(pick) = picks.into_iter().find(|p| p.key == key) else {
            continue;
        };
        let names = pick.because.names.len();
        return Ok((names > 0).then(|| {
            let more = match pick.because.speak > names {
                true => " titles of your history",
                false => ", from your history",
            };
            format!(
                "Suggested for you: {}{more}",
                lower(&reason(&pick.because, 3))
            )
        }));
    }
    Ok(None)
}

fn lower(text: &str) -> String {
    text.replacen("Like", "like", 1)
}

/// Why a title was suggested, in a sentence part: "Like Dark, Severance and
/// 12 more". `most` limits the names.
pub fn reason(because: &Because, most: usize) -> String {
    let names = &because.names[..because.names.len().min(most)];
    let more = because.speak.saturating_sub(names.len());
    match (names, more) {
        ([], _) => because.note.clone().unwrap_or_default(),
        ([one], 0) => format!("Like {one}"),
        ([all @ .., last], 0) => format!("Like {} and {last}", all.join(", ")),
        (names, more) => format!("Like {} and {more} more", names.join(", ")),
    }
}
