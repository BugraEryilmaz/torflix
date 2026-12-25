//! Measure suggestions on people kept out of training, through the very code
//! that fills Home. See docs/recommendations.md for how to run it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::date_ms;
use torflix_core::policy::suggest::{Candidate, Key, Past, Taste};
use torflix_core::policy::taste::{Part, Watched, weigh};
use torflix_core::settings::{Explore, Format};
use torflix_recommend::blend::Weights;
use torflix_recommend::evaluate::{
    Case, DAY_MS, DEPTHS, Dice, Events, Faults, List, Look, Mean, SEEN, Score, Title, faults, look,
    mean, score,
};
use torflix_recommend::likeness::{self, Film};
use torflix_recommend::shelves::{self, Listed, Request, Shelf};
use torflix_recommend::story::{Progress, Turn};
use torflix_recommend::words::plain_name;
use torflix_recommend::{Described, Index, IndexAbout, Model, Reading, Release};

const USAGE: &str = "torflix-evaluate WORK [--model FILE] [--index FILE] [--weights JSON]
    [--split val|test] [--methods lists,listed,model,content,hybrid] [--tasks dated,short,hidden,films]
    [--people N] [--seed N] [--threads N] [--out FILE] [--show VIEWERS]
    [--pairs PAIRS] [--faults yes] [--explore never|sometimes|often]

A method can name a file of its own: model@FILE or hybrid@FILE for another
model, content@FILE for another index. hybrid-model leaves the model out of a
hybrid, and so with -about, -lately, -facts, -liked, -fame and -against.
hybrid-own and content-own fit the weights to each person first.
words is content with the model's averages of words in place of the index's
vectors.

--show measures nothing: it prints the whole of Home for each viewer of a file
like tools/recommender/viewers.json, for reading.

--pairs counts how many titles of a file like tools/recommender/pairs.json are
said to be alike where somebody judged that they are, or are not.

--faults yes counts what must not be on Home, by shelf: later parts of stories,
two parts of one, poor titles, series unlike what their shelf is named after, and
what is of a kind disliked.

WORK holds people.jsonl, titles.jsonl and lists.jsonl from tools/recommender/histories.py.";

/// Days after a cut in which a title must be begun to be looked for.
const AHEAD_DAYS: i64 = 120;
const CUTS: [&str; 3] = ["2025-02-01", "2025-04-01", "2025-06-01"];
const SHORT: [usize; 6] = [0, 1, 3, 5, 10, 30];
/// Series outside this many of the most watched are little known, and films
/// outside this many.
const WELL_KNOWN: usize = 400;
const WELL_KNOWN_FILMS: usize = 5000;

struct Args {
    work: PathBuf,
    model: Option<PathBuf>,
    index: Option<PathBuf>,
    weights: Weights,
    split: String,
    methods: Vec<String>,
    tasks: Vec<String>,
    people: usize,
    seed: u64,
    threads: usize,
    out: Option<PathBuf>,
    show: Option<PathBuf>,
    pairs: Option<PathBuf>,
    faults: bool,
    explore: Explore,
}

fn args() -> Result<Args> {
    let mut given = std::env::args().skip(1);
    let list = |text: String| text.split(',').map(str::to_owned).collect();
    let mut args = Args {
        work: given.next().context(USAGE)?.into(),
        model: None,
        index: None,
        weights: Weights::default(),
        split: "val".into(),
        methods: Vec::new(),
        tasks: list("dated,short,hidden".into()),
        people: usize::MAX,
        seed: 1,
        threads: std::thread::available_parallelism()
            .map_or(4, |n| n.get() / 2)
            .max(1),
        out: None,
        show: None,
        pairs: None,
        faults: false,
        // As Home is made for whoever changes no setting.
        explore: Explore::default(),
    };
    while let Some(flag) = given.next() {
        let value = given
            .next()
            .with_context(|| format!("{flag} takes a value"))?;
        match flag.as_str() {
            "--model" => args.model = Some(value.into()),
            "--index" => args.index = Some(value.into()),
            "--weights" => {
                args.weights = match Path::new(&value).is_file() {
                    true => serde_json::from_slice(&std::fs::read(&value)?)?,
                    false => serde_json::from_str(&value)?,
                }
            }
            "--split" => args.split = value,
            "--methods" => args.methods = list(value),
            "--tasks" => args.tasks = list(value),
            "--people" => args.people = value.parse()?,
            "--seed" => args.seed = value.parse()?,
            "--threads" => args.threads = value.parse()?,
            "--out" => args.out = Some(value.into()),
            "--show" => args.show = Some(value.into()),
            "--pairs" => args.pairs = Some(value.into()),
            "--faults" => args.faults = value == "yes",
            "--explore" => args.explore = serde_json::from_value(value.into())?,
            _ => bail!("{USAGE}"),
        }
    }
    Ok(args)
}

fn lines<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let file =
        std::fs::File::open(path).with_context(|| format!("Cannot read {}", path.display()))?;
    BufReader::new(file)
        .lines()
        .map(|line| Ok(serde_json::from_str(&line?)?))
        .collect()
}

/// Everything the methods draw on.
struct Tools {
    titles: HashMap<Key, Title>,
    lists: HashMap<Key, Vec<Key>>,
    popular: Vec<Key>,
    models: HashMap<String, Model>,
    indexes: HashMap<String, Index>,
    weights: Weights,
    /// The series by how many people watched them, and where each stands, or
    /// each film among films.
    places: Vec<Key>,
    place: HashMap<Key, usize>,
    /// The best known of each kind.
    known: HashSet<Key>,
    /// The genres of films, and what stands in for TMDB's ratings of them.
    films: HashMap<Key, Vec<String>>,
    ratings: HashMap<Key, (f32, u32)>,
    /// The day series began, as far as the index says.
    began: HashMap<Key, i64>,
    /// How often a suggestion strays.
    explore: Explore,
}

/// The first shelf with the new series put back where they would stand on
/// it: they are on a shelf of their own only because no title is on two.
fn together(made: &[Shelf]) -> Vec<Key> {
    let of = |id: &str| -> Vec<(Key, f32)> {
        let shelf = made.iter().find(|s| s.id == id);
        let choices = shelf.into_iter().flat_map(|s| &s.choices);
        choices
            .map(|c| {
                let parts = c.why.detail.iter().flat_map(|d| &d.parts);
                (c.key, parts.map(|(_, v)| v).sum())
            })
            .collect()
    };
    let mut list = of(shelves::FOR_YOU);
    for (key, value) in of(shelves::NEW) {
        if list.iter().all(|(k, _)| *k != key) {
            // Variety moves some down, so the list does not fall evenly.
            let at = list.iter().filter(|(_, v)| *v >= value).count();
            list.insert(at, (key, value));
        }
    }
    list.into_iter().map(|(key, _)| key).collect()
}

/// What came of asking one method for one case.
struct Answer {
    series: Vec<Key>,
    pool: HashSet<Key>,
    /// What each title is worth, to set one against others as well known.
    values: HashMap<Key, f32>,
    /// What stands on Home at a glance, where there is an index to tell.
    look: Option<Look>,
    ms: f64,
}

/// What a viewer asked for. What strays from the history is not there to be
/// found again, so nothing does unless it is asked for.
struct Wants<'a> {
    genres: &'a [String],
    /// Films that came out lately.
    releases: &'a [Release],
    format: Format,
    explore: Explore,
}

impl Default for Wants<'_> {
    fn default() -> Self {
        Self {
            genres: &[],
            releases: &[],
            format: Format::Series,
            explore: Explore::Never,
        }
    }
}

/// What a title is, as far as the data says.
fn described(title: &Title) -> Described {
    Described {
        genres: title.genres.clone(),
        year: Some(title.year),
        ..Described::default()
    }
}

/// What a method made, and from what.
struct Made {
    shelves: Vec<Shelf>,
    pool: HashSet<Key>,
    told: HashMap<Key, Described>,
    exclude: HashSet<Key>,
    weights: Weights,
    ms: f64,
}

/// How many series about as well known a wanted one is set against.
const PEERS: usize = 60;

impl Tools {
    fn of_lists(&self, request: &Request, index: Option<&Index>) -> (Vec<Shelf>, HashSet<Key>) {
        let (case, exclude) = (request, request.exclude);
        let mut places: HashMap<Key, usize> = HashMap::new();
        let mut found: Vec<Candidate> = Vec::new();
        let mut at = |key: Key, found: &mut Vec<Candidate>| {
            *places.entry(key).or_insert_with(|| {
                found.push(Candidate {
                    key,
                    genres: self
                        .titles
                        .get(&key)
                        .map_or(Vec::new(), |t| t.genres.clone()),
                    related: Vec::new(),
                    popular: None,
                    // TVmaze's stands in for TMDB's.
                    rating: self.rating(key),
                    counts: 1.,
                });
                found.len() - 1
            })
        };
        for title in case.history {
            for (rank, key) in self.lists.get(&title.key).into_iter().flatten().enumerate() {
                let i = at(*key, &mut found);
                found[i].related.push((title.key, rank));
            }
        }
        for (rank, key) in self.popular.iter().enumerate() {
            let i = at(*key, &mut found);
            found[i].popular = Some(rank % 20);
        }
        let parts: Vec<Part> = case
            .history
            .iter()
            .map(|t| Part {
                verdict: t.verdict(case.now_ms),
                age_days: t.age_days(case.now_ms),
            })
            .collect();
        let history = case
            .history
            .iter()
            .zip(weigh(&parts))
            .map(|(t, says)| Past {
                key: t.key,
                name: t.name.clone(),
                genres: self
                    .titles
                    .get(&t.key)
                    .map_or(Vec::new(), |t| t.genres.clone()),
                says,
            });
        let taste = Taste {
            history: history.collect(),
            genres: request.genres.to_vec(),
            exclude: exclude.clone(),
            format: request.format,
        };
        let pool = found
            .iter()
            .map(|c| c.key)
            .filter(|k| !exclude.contains(k))
            .collect();
        let fresh = request.releases.iter().enumerate();
        let fresh = fresh.map(|(place, release)| Candidate {
            key: release.key,
            genres: release.told.genres.clone(),
            related: Vec::new(),
            popular: Some(place),
            rating: self.rating(release.key),
            counts: 1.,
        });
        let fresh: Vec<Candidate> = fresh.collect();
        let shelves = shelves::from_lists(&found, &fresh, &taste, case.history, index, |key| {
            self.titles
                .get(&key)
                .map(|t| (t.name.clone(), Some(t.year)))
        });
        (shelves, pool)
    }

    fn rating(&self, key: Key) -> Option<(f32, u32)> {
        if let Some(rating) = self.ratings.get(&key) {
            return Some(*rating);
        }
        let index = self.indexes.get("")?;
        let rating = index.show(index.find(key)?).rating?;
        // About how many more rate a series on TMDB than are in the data.
        let votes = self.titles.get(&key).map_or(0., |t| 20. * t.people);
        Some((rating, votes as u32))
    }

    /// Weights fitted to one person: parts of the history are hidden in
    /// turn, and what is liked of them is to be worth more than series as
    /// well known that the person did not watch, and what is disliked less.
    /// They are held to the fixed ones the harder, the less there is to
    /// learn from.
    fn own_weights(
        &self,
        case: &Case,
        index: &Index,
        model: Option<&Model>,
        fixed: &Weights,
    ) -> Weights {
        const FOLDS: usize = 4;
        const HELD: f64 = 8.;
        let of = |w: &Weights| {
            let all = [w.model, w.about, w.lately, w.facts, w.liked, w.against];
            all.map(f64::from)
        };
        let ones = Weights {
            model: 1.,
            about: 1.,
            lately: 1.,
            facts: 1.,
            liked: 1.,
            fame: 1.,
            against: 1.,
            ..fixed.clone()
        };
        let mut famous: Vec<(&Key, f64)> = self
            .titles
            .iter()
            .filter(|(k, _)| k.0 == TitleKind::Series)
            .map(|(k, t)| (k, t.people))
            .collect();
        famous.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.1.cmp(&b.0.1)));
        let watched: HashSet<Key> = case.history.iter().map(|t| t.key).collect();
        let judged: Vec<(usize, bool)> = case
            .history
            .iter()
            .enumerate()
            .filter(|(_, t)| t.key.0 == TitleKind::Series)
            .filter_map(|(i, t)| match t.rating {
                Some(r) if r >= 7.5 => Some((i, true)),
                Some(r) if r < 5.5 => Some((i, false)),
                None if t.episodes >= 3 => Some((i, true)),
                _ => None,
            })
            .collect();
        // Differences that should come out above zero.
        let mut pairs: Vec<[f64; 6]> = Vec::new();
        for fold in 0..FOLDS {
            let hidden: Vec<(Key, bool)> = judged
                .iter()
                .enumerate()
                .filter(|(n, _)| n % FOLDS == fold)
                .map(|(_, (i, good))| (case.history[*i].key, *good))
                .collect();
            let rest: Vec<_> = case
                .history
                .iter()
                .filter(|t| hidden.iter().all(|(k, _)| *k != t.key))
                .cloned()
                .collect();
            if hidden.is_empty() || rest.is_empty() {
                continue;
            }
            let exclude: HashSet<Key> = rest.iter().map(|t| t.key).collect();
            let request = Request {
                history: &rest,
                exclude: &exclude,
                genres: &[],
                releases: &[],
                now_ms: case.now_ms,
                format: Format::Series,
                explore: Explore::Never,
                shown: &HashMap::new(),
                films: &self.films,
                ratings: &self.ratings,
            };
            let parts = shelves::worth(index, model, &request, &HashMap::new(), &ones);
            // Without the lists, fame and habit, which are not fitted.
            let of = |k: &Key| {
                let p = parts.get(k)?;
                Some([p[0], p[1], p[2], p[3], p[5], p[8]].map(f64::from))
            };
            for (key, good) in hidden {
                let place = famous.iter().position(|(k, _)| **k == key);
                let (Some(place), Some(own)) = (place, of(&key)) else {
                    continue;
                };
                let near = famous[place.saturating_sub(10)..].iter().take(21);
                for other in near.filter(|(k, _)| !watched.contains(k)) {
                    let Some(other) = of(other.0) else { continue };
                    let way = if good { 1. } else { -1. };
                    pairs.push(std::array::from_fn(|i| way * (own[i] - other[i])));
                }
            }
        }
        let from = of(fixed);
        let mut now = from;
        let each = 1. / 20.;
        for _ in 0..300 {
            let mut slope: [f64; 6] = std::array::from_fn(|i| -HELD * (now[i] - from[i]));
            for pair in &pairs {
                let sum: f64 = pair.iter().zip(&now).map(|(a, b)| a * b).sum();
                let miss = 1. / (1. + sum.exp());
                slope
                    .iter_mut()
                    .zip(pair)
                    .for_each(|(s, p)| *s += each * miss * p);
            }
            for (i, weight) in now.iter_mut().enumerate() {
                *weight = (*weight + 0.02 * slope[i]).max(0.);
            }
        }
        let [model, about, lately, facts, liked, against] = now.map(|v| v as f32);
        Weights {
            model,
            about,
            lately,
            facts,
            liked,
            against,
            ..fixed.clone()
        }
    }

    /// Whether a title goes on from one that is not in the history. Of each
    /// person only the last hundred plays are known, so nobody can tell if
    /// they had seen what came before. It is left out of the test for every
    /// method: finding it is no hit, and suggesting it no miss.
    fn untold(&self, progress: &Progress, key: Key) -> bool {
        let title = self.titles.get(&key);
        match key.0 {
            TitleKind::Movie => {
                let (name, year) = title.map_or(("", None), |t| (&t.name, Some(t.year)));
                progress.film(key.1, name, year) != Turn::Now
            }
            TitleKind::Series => self
                .indexes
                .get("")
                .and_then(|index| Some(progress.series(index, index.find(key)?)))
                .is_some_and(|turn| turn != Turn::Now),
        }
    }

    /// How often a wanted title is worth more than one watched by about as
    /// many people: 0.5 is chance, and being popular is no help.
    fn fair(&self, case: &Case, answer: &Answer) -> Option<f64> {
        let seen: HashSet<Key> = case.history.iter().map(|t| t.key).collect();
        let worth = |k: &Key| answer.values.get(k).copied().unwrap_or(0.);
        let mut sum = (0., 0);
        for wanted in case.liked.iter().filter(|k| answer.pool.contains(k)) {
            let Some(at) = self.place.get(wanted) else {
                continue;
            };
            let own = worth(wanted);
            let near = self.places[at.saturating_sub(PEERS / 2)..].iter();
            for peer in near
                .take(PEERS + 1)
                .filter(|k| !seen.contains(k) && !case.liked.contains(k) && answer.pool.contains(k))
            {
                sum.0 += match own.total_cmp(&worth(peer)) {
                    std::cmp::Ordering::Greater => 1.,
                    std::cmp::Ordering::Equal => 0.5,
                    std::cmp::Ordering::Less => 0.,
                };
                sum.1 += 1;
            }
        }
        (sum.1 > 0).then(|| sum.0 / f64::from(sum.1))
    }

    /// What Home would hold by a method.
    fn shelves(&self, method: &str, case: &Case, wants: &Wants) -> Result<Made> {
        let year = jiff::Timestamp::from_millisecond(case.now_ms)?
            .to_zoned(jiff::tz::TimeZone::UTC)
            .year();
        // A title of a later year was not there to be suggested yet.
        let mut exclude: HashSet<Key> = case.history.iter().map(|t| t.key).collect();
        let later = self.titles.values().filter(|t| t.year > i32::from(year));
        exclude.extend(later.map(Title::key));
        let later = self.began.iter().filter(|(_, day)| **day > case.now_ms);
        exclude.extend(later.map(|(key, _)| *key));
        let start = Instant::now();
        let request = Request {
            history: &case.history,
            exclude: &exclude,
            genres: wants.genres,
            releases: wants.releases,
            now_ms: case.now_ms,
            format: wants.format,
            explore: wants.explore,
            shown: &HashMap::new(),
            films: &self.films,
            ratings: &self.ratings,
        };
        let (kind, file) = method.split_once('@').unwrap_or((method, ""));
        let (kind, without) = kind.split_once('-').unwrap_or((kind, ""));
        let model = || self.models.get(file).context("--model is missing");
        let index = |file| self.indexes.get(file).context("--index is missing");
        let mut weights = self.weights.clone();
        match without {
            "" => {}
            "model" => weights.model = 0.,
            "about" => (weights.about, weights.against) = (0., 0.),
            "lately" => weights.lately = 0.,
            "facts" => weights.facts = 0.,
            "liked" => weights.liked = 0.,
            "fame" => weights.fame = 0.,
            "against" => weights.against = 0.,
            "own" => {
                let index = index(if kind == "hybrid" { "" } else { file })?;
                let model = (kind == "hybrid").then(model).transpose()?;
                weights = self.own_weights(case, index, model, &weights);
            }
            other => bail!("There is no part {other}"),
        }
        // The index does not tell of films, so they are told by genre.
        let films = case.history.iter().filter(|t| t.key.0 == TitleKind::Movie);
        let told = films.filter_map(|t| Some((t.key, described(self.titles.get(&t.key)?))));
        let told: HashMap<Key, Described> = told.collect();
        let blended = |index: &Index, model: Option<&Model>, listed: Listed| {
            let resolve = |_: &_| None;
            shelves::from_index(index, model, &request, &told, &weights, listed, &resolve)
        };
        let open = |index: &Index| -> HashSet<Key> {
            let keys = index.shows().iter().filter_map(|s| s.key());
            keys.filter(|k| !exclude.contains(k)).collect()
        };
        let (shelves, pool) = match kind {
            "lists" => self.of_lists(&request, None),
            "model" => {
                let model = model()?;
                let pool = self.titles.keys().filter(|k| !exclude.contains(k));
                let made = shelves::from_model(model, &request, &told);
                (made, pool.copied().collect())
            }
            "content" => (
                blended(index(file)?, None, Listed::default()),
                open(index(file)?),
            ),
            "words" => (
                blended(index("words")?, None, Listed::default()),
                open(index("words")?),
            ),
            // As the app does with an index and no model.
            "listed" => {
                let mut listed = Listed::default();
                for (kind, format) in [
                    (TitleKind::Movie, Format::Movies),
                    (TitleKind::Series, Format::Series),
                ] {
                    if !wants.format.allows(kind) {
                        continue;
                    }
                    let request = Request { format, ..request };
                    for shelf in self.of_lists(&request, self.indexes.get(file)).0 {
                        let to = match (kind, shelf.id) {
                            (TitleKind::Movie, shelves::NEW) => &mut listed.new,
                            (TitleKind::Movie, shelves::FOR_YOU) => &mut listed.for_you,
                            (TitleKind::Movie, _) => &mut listed.lesser_known,
                            (TitleKind::Series, shelves::FOR_YOU) => &mut listed.series,
                            _ => continue,
                        };
                        *to = shelf.choices;
                    }
                }
                (blended(index(file)?, None, listed), open(index(file)?))
            }
            "hybrid" => {
                let made = blended(index("")?, Some(model()?), Listed::default());
                (made, open(index("")?))
            }
            other => bail!("There is no method {other}"),
        };
        Ok(Made {
            shelves,
            pool,
            told,
            exclude,
            weights,
            ms: start.elapsed().as_secs_f64() * 1000.,
        })
    }

    fn ask(&self, method: &str, case: &Case, wanted: TitleKind) -> Result<Answer> {
        let wants = Wants {
            explore: self.explore,
            format: match wanted {
                TitleKind::Movie => Format::Movies,
                TitleKind::Series => Format::Series,
            },
            ..Wants::default()
        };
        let made = self.shelves(method, case, &wants)?;
        let Made {
            shelves,
            pool,
            told,
            exclude,
            weights,
            ms,
        } = made;
        let request = Request {
            history: &case.history,
            exclude: &exclude,
            genres: &[],
            releases: &[],
            now_ms: case.now_ms,
            format: Format::Series,
            explore: Explore::Never,
            shown: &HashMap::new(),
            films: &self.films,
            ratings: &self.ratings,
        };
        let (kind, file) = method.split_once('@').unwrap_or((method, ""));
        let kind = kind.split_once('-').map_or(kind, |(kind, _)| kind);
        let model = || self.models.get(file).context("--model is missing");
        let index = |file| self.indexes.get(file).context("--index is missing");
        let series: Vec<Key> = together(&shelves)
            .into_iter()
            .filter(|k| k.0 == wanted)
            .collect();
        let look = self
            .indexes
            .get("")
            .map(|index| look(&shelves, &case.history, &case.liked, index));
        if wanted == TitleKind::Movie {
            let films = self.titles.keys().filter(|k| k.0 == wanted);
            let pool = match kind {
                "lists" => pool,
                "listed" => self.of_lists(&request, None).1,
                _ => films.filter(|k| !exclude.contains(k)).copied().collect(),
            };
            return Ok(Answer {
                series,
                pool,
                values: HashMap::new(),
                look,
                ms,
            });
        }
        let of = |index: &Index, model: Option<&Model>, weights: &Weights| {
            let parts = shelves::worth(index, model, &request, &told, weights);
            let sums = parts.into_iter().map(|(k, p)| (k, p.iter().sum()));
            sums.collect::<HashMap<Key, f32>>()
        };
        let values = match kind {
            "content" | "listed" => of(index(file)?, None, &weights),
            "words" => of(index("words")?, None, &weights),
            "hybrid" => of(index("")?, Some(model()?), &weights),
            // The lists know no more than an order, and the model says what
            // it does of the index's series through the index.
            "model" if self.indexes.contains_key("") => {
                let alone = Weights {
                    model: 1.,
                    about: 0.,
                    lately: 0.,
                    facts: 0.,
                    liked: 0.,
                    fame: 0.,
                    habit: 0.,
                    against: 0.,
                    ..weights.clone()
                };
                of(index("")?, Some(model()?), &alone)
            }
            _ => {
                let order = series.iter().enumerate();
                order.map(|(at, k)| (*k, 1. / (at + 1) as f32)).collect()
            }
        };
        Ok(Answer {
            series,
            pool,
            values,
            look,
            ms,
        })
    }
}

impl Tools {
    /// How alike two titles are, as the reasons on Home tell it, with a
    /// catalog of series or without one.
    fn alike(
        &self,
        a: (&str, TitleKind),
        b: (&str, TitleKind),
        catalog: bool,
        reading: &Reading,
    ) -> Result<f32> {
        let index = self.indexes.get("").context("--index is missing")?;
        let model = self.models.get("").context("--model is missing")?;
        let find = |(name, kind): (&str, TitleKind)| -> Result<Key> {
            if kind == TitleKind::Series {
                let same = index.named(name, None).into_iter();
                let best = same.max_by_key(|at| index.show(*at).fame);
                let best = best.with_context(|| format!("No series is called {name}"))?;
                return index.show(best).key().context("It has no number");
            }
            let same = self.titles.values().filter(|t| t.name == name);
            let films = same.filter(|t| t.key().0 == TitleKind::Movie);
            let best = films.max_by(|a, b| a.people.total_cmp(&b.people));
            Ok(best
                .with_context(|| format!("No film is called {name}"))?
                .key())
        };
        let (x, y) = (find(a)?, find(b)?);
        if catalog && let Some(series) = index.find(y) {
            if let Some(other) = index.find(x) {
                return Ok(index.alike(other, series));
            }
            let film = described(&self.titles[&x]);
            return Ok(likeness::told(&Film::told(x, a.0, &film), index, series));
        }
        let watched = match (model.find(x), model.find(y)) {
            (Some(a), Some(b)) => reading.watched_alike(a, b),
            _ => likeness::WATCHED,
        };
        let title = |key: Key, name: &str| {
            let known = self.titles.get(&key);
            let genres = known.map_or(Vec::new(), |t| t.genres.clone());
            let year = match index.find(key) {
                Some(at) => index.show(at).year(),
                None => known.map(|t| t.year),
            };
            (key, name.to_owned(), genres, year)
        };
        let (x, y) = (title(x, a.0), title(y, b.0));
        let film = |t| -> Film<'_> {
            let (key, name, genres, year): &(Key, String, Vec<String>, Option<i32>) = t;
            Film::new(*key, name, genres, *year)
        };
        Ok(likeness::films(watched, &film(&x), &film(&y)))
    }

    fn pairs(&self, file: &Path) -> Result<()> {
        type Pairs = BTreeMap<String, BTreeMap<String, Vec<(String, String)>>>;
        let text = std::fs::read_to_string(file).context("Cannot read the pairs")?;
        let all: Pairs = serde_json::from_str(&text)?;
        let model = self.models.get("").context("--model is missing")?;
        let reading = model.read_history(&[], &[], 0, |_| None);
        for (what, groups) in &all {
            let kinds = match what.split(' ').next() {
                Some("series") => (TitleKind::Series, TitleKind::Series),
                _ if what.starts_with("films and series") => (TitleKind::Movie, TitleKind::Series),
                _ => (TitleKind::Movie, TitleKind::Movie),
            };
            let ways: &[bool] = match kinds.1 {
                TitleKind::Series => &[true, false],
                TitleKind::Movie => &[true],
            };
            for catalog in ways {
                let how = if *catalog {
                    ""
                } else {
                    ", without the catalog"
                };
                for (judged, pairs) in groups {
                    let mut wrong = Vec::new();
                    for (a, b) in pairs {
                        let alike = self.alike((a, kinds.0), (b, kinds.1), *catalog, &reading)?;
                        if (alike >= 1.) != (judged == "alike") {
                            wrong.push(format!("{a} and {b} ({alike:.2})"));
                        }
                    }
                    let right = pairs.len() - wrong.len();
                    println!("{what}{how}, {judged}: {right} of {} right", pairs.len());
                    for pair in wrong {
                        println!("  not {pair}");
                    }
                }
            }
        }
        Ok(())
    }
}

/// Someone made up, or a history taken from the app, to look at Home for.
#[derive(Deserialize)]
struct Viewer {
    name: String,
    #[serde(default)]
    genres: Vec<String>,
    #[serde(default)]
    format: Format,
    #[serde(default)]
    explore: Explore,
    history: Vec<Had>,
}

/// A title a viewer watched.
#[derive(Deserialize)]
struct Had {
    /// "m" or "s".
    kind: String,
    name: String,
    year: Option<i32>,
    /// Looked for by its name where it is not given.
    tmdb: Option<u64>,
    rating: Option<f32>,
    /// All of a series that matters, if not given.
    episodes: Option<u32>,
    #[serde(default)]
    stopped: bool,
    #[serde(default)]
    following: bool,
    /// How long ago.
    #[serde(default)]
    days: i64,
}

impl Tools {
    /// The best known title of a name that came out about then.
    fn find(&self, kind: TitleKind, name: &str, year: i32) -> Option<Key> {
        let plain = plain_name(name);
        let near = |other: i32| (other - year).abs() <= 1;
        if kind == TitleKind::Series
            && let Some(index) = self.indexes.get("")
        {
            let same = index.named(name, None).into_iter();
            let same = same.filter(|at| index.show(*at).year().is_some_and(near));
            let best = same.max_by_key(|at| index.show(*at).fame);
            return index.show(best?).key();
        }
        let same = self.titles.values().filter(|t| t.key().0 == kind);
        let same = same.filter(|t| near(t.year) && plain_name(&t.name) == plain);
        let best = same.max_by(|a, b| a.people.total_cmp(&b.people));
        best.map(Title::key)
    }

    /// A title of a viewer's history, or nothing if neither the data nor the
    /// catalog has one of its name.
    fn had(&self, had: &Had, now_ms: i64) -> Option<Watched> {
        let kind = match had.kind.as_str() {
            "m" => TitleKind::Movie,
            _ => TitleKind::Series,
        };
        let named = |t: &&Title| {
            t.key().0 == kind && t.name == had.name && had.year.is_none_or(|y| y == t.year)
        };
        let known = || {
            let some = self.titles.values().filter(named);
            some.max_by(|a, b| a.people.total_cmp(&b.people))
        };
        let (id, year) = match (had.tmdb, known()) {
            (Some(id), _) => (id, had.year),
            (None, Some(title)) => (title.key().1, Some(title.year)),
            (None, None) => {
                let found = self.find(kind, &had.name, had.year.unwrap_or(0));
                let Some((_, id)) = found else {
                    println!("Not known here, and left out: {}", had.name);
                    return None;
                };
                (id, had.year)
            }
        };
        let mut watched = Watched::new((kind, id), &had.name, year);
        watched.rating = had.rating;
        watched.stopped = had.stopped;
        watched.following = had.following;
        watched.finished = kind == TitleKind::Movie;
        if kind == TitleKind::Series {
            watched.episodes = had.episodes.unwrap_or(20);
        }
        watched.last_ms = Some(now_ms - had.days * DAY_MS);
        Some(watched)
    }

    /// Films of a year, the most watched first, stand in for TMDB's list of
    /// what came out.
    fn releases(&self, now_ms: i64) -> Result<Vec<Release>> {
        let year = jiff::Timestamp::from_millisecond(now_ms)?.to_zoned(jiff::tz::TimeZone::UTC);
        let year = i32::from(year.year());
        let new = |t: &&Title| t.key().0 == TitleKind::Movie && t.year == year;
        let mut fresh: Vec<&Title> = self.titles.values().filter(new).collect();
        fresh.sort_by(|a, b| b.people.total_cmp(&a.people));
        let release = |t: &&Title| Release {
            key: t.key(),
            name: t.name.clone(),
            told: described(t),
        };
        Ok(fresh.iter().take(100).map(release).collect())
    }

    /// Count what must not be on Home, over people of the data.
    fn faults(&self, people: &[Case], methods: &[String], threads: usize) -> Result<()> {
        let index = self.indexes.get("").context("--index is missing")?;
        let now_ms = people.first().context("There is nobody")?.now_ms;
        let releases = self.releases(now_ms)?;
        type Found = (BTreeMap<&'static str, Faults>, Vec<f64>);
        for method in methods {
            let next = AtomicUsize::new(0);
            let work = || -> Result<Found> {
                let (mut all, mut took) = Found::default();
                while let Some(case) = people.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let wants = Wants {
                        releases: &releases,
                        format: Format::Mixed,
                        explore: self.explore,
                        ..Wants::default()
                    };
                    let Made { shelves, ms, .. } = self.shelves(method, case, &wants)?;
                    took.push(ms);
                    let rating = |key| Some(self.rating(key)?.0);
                    for (id, one) in faults(&shelves, &case.history, index, &self.films, rating) {
                        all.entry(id).or_default().add(&one);
                    }
                }
                Ok((all, took))
            };
            let done: Vec<_> = std::thread::scope(|scope| {
                let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
                let done = threads.into_iter();
                done.map(|t| t.join().expect("a worker panicked")).collect()
            });
            let (mut all, mut took) = Found::default();
            for part in done {
                let (part, ms) = part?;
                took.extend(ms);
                for (id, one) in part {
                    all.entry(id).or_default().add(&one);
                }
            }
            took.sort_by(f64::total_cmp);
            let at = |part: f64| took[((took.len() - 1) as f64 * part) as usize];
            println!(
                "{method}, {} people: a Home of films and series takes {:.0} ms in the middle, {:.0} for 95 of 100",
                people.len(),
                at(0.5),
                at(0.95)
            );
            println!(
                "{:13} {:>6}  later part  two of one  rated <6  unlike its name  disliked  twice on Home",
                "shelf", "cards"
            );
            let mut most: BTreeMap<&str, Vec<(&String, &usize)>> = BTreeMap::new();
            for ((what, name), times) in all.values().flat_map(|f| &f.names) {
                most.entry(what).or_default().push((name, times));
            }
            for (id, f) in &all {
                let share = |n: usize| format!("{:.1}%", 100. * n as f64 / f.cards.max(1) as f64);
                println!(
                    "{id:13} {:6}  {:>10}  {:>10}  {:>8}  {:>15}  {:>8}  {:>13}",
                    f.cards,
                    share(f.later),
                    share(f.twice),
                    share(f.bad),
                    share(f.unlike),
                    share(f.minded),
                    share(f.again),
                );
            }
            for (what, mut names) in most {
                names.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
                let all: usize = names.iter().map(|(_, n)| *n).sum();
                let names = names.iter().take(8);
                let names: Vec<_> = names.map(|(name, n)| format!("{name} on {n}")).collect();
                println!("{what}, {all} cards: {}", names.join(", "));
            }
        }
        Ok(())
    }

    /// Print all of Home for a viewer, by each method.
    fn show(&self, viewer: &Viewer, methods: &[String], now_ms: i64) -> Result<()> {
        let had = viewer.history.iter().filter_map(|h| self.had(h, now_ms));
        let case = Case {
            person: 0,
            history: had.collect(),
            now_ms,
            liked: Vec::new(),
            disliked: Vec::new(),
        };
        let releases = self.releases(now_ms)?;
        for method in methods {
            let wants = Wants {
                releases: &releases,
                genres: &viewer.genres,
                format: viewer.format,
                explore: viewer.explore,
            };
            let made = self.shelves(method, &case, &wants)?;
            println!(
                "\n# {} ({method}, {} titles)",
                viewer.name,
                case.history.len()
            );
            let (mut cards, mut named) = (0, HashMap::<&str, usize>::new());
            for shelf in &made.shelves {
                let shown = match shelf.id {
                    shelves::NEW => shelves::SHOWN_NEW,
                    _ => shelves::SHOWN,
                };
                println!("\n## {}", shelf.title.as_deref().unwrap_or(shelf.id));
                for (at, choice) in shelf.choices.iter().take(shown).enumerate() {
                    let why = &choice.why;
                    cards += 1;
                    for name in why.named() {
                        *named.entry(name).or_default() += 1;
                    }
                    if at >= SEEN {
                        continue;
                    }
                    let people = self.titles.get(&choice.key).map_or(0., |t| t.people);
                    let show = self.indexes.get("").and_then(|i| {
                        let at = i.find(choice.key)?;
                        Some(i.show(at))
                    });
                    let about = show.map_or(String::new(), |s| {
                        let rating = s.rating.map_or("-".into(), |r| format!("{r:.1}"));
                        let genres = s.genres.join("/");
                        format!("{} {genres}, rated {rating}, fame {}", s.language, s.fame)
                    });
                    let film = self.films.get(&choice.key).map(|genres| {
                        let rating = self.ratings.get(&choice.key);
                        let rating = rating.map_or("-".into(), |(r, _)| format!("{r:.1}"));
                        format!("{}, rated {rating}", genres.join("/"))
                    });
                    let about = film.unwrap_or(about);
                    // As the app says it.
                    let said = match (&why.line, &why.note) {
                        (Some(line), _) => line.clone(),
                        (None, Some(note)) => note.clone(),
                        _ => shelves::named(&why.names, why.speak, why.tie, why.kind.as_deref()),
                    };
                    println!(
                        "{:2}. {} {} ({}) [{about}, {people:.0} people] {said}",
                        at + 1,
                        if choice.key.0 == TitleKind::Movie {
                            "film"
                        } else {
                            "show"
                        },
                        choice.name,
                        choice.year.unwrap_or(0),
                    );
                }
            }
            let mut named: Vec<_> = named.into_iter().collect();
            named.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let most: Vec<String> = named
                .iter()
                .take(5)
                .map(|(name, n)| format!("{name} on {:.0}%", 100. * *n as f64 / cards as f64))
                .collect();
            println!("\nNamed most on {cards} cards: {}", most.join(", "));
        }
        Ok(())
    }
}

/// A line of the report: one method on one task.
#[derive(Serialize)]
struct Row {
    task: String,
    method: String,
    cases: usize,
    /// Liked series that could have been suggested, of all.
    pooled: Mean,
    recall: BTreeMap<String, Mean>,
    ndcg20: Mean,
    /// How often a wanted title is worth more than one as well known.
    fair: Mean,
    /// Against the first method, person by person.
    gain: Option<Mean>,
    recent: Mean,
    little_known: Mean,
    unknown_to_model: Mean,
    disliked_per_list: Mean,
    /// Different series on all lists, and how alike two of a list are.
    different: usize,
    genre_overlap: f64,
    /// The middle place of what is suggested among the most watched.
    fame_place: f64,
    /// How much of a list is on the same person's list at the next cut.
    repeated: Option<f64>,
    /// The first cards of every shelf together: see [`Look`].
    found: Mean,
    found_gain: Option<Mean>,
    shelves: BTreeMap<String, Mean>,
    doubtful: Mean,
    foreign: Mean,
    named: Mean,
    balance: Mean,
    ms_middle: f64,
    ms_slow: f64,
}

type Asked = (Case, Vec<Scored>);

/// What is kept of an answer: with the worth of every series, those of a
/// few thousand people would not fit in memory.
struct Scored {
    series: Vec<Key>,
    score: Score,
    fair: Option<f64>,
    look: Option<Look>,
    ms: f64,
}

fn overlap(tools: &Tools, list: &[Key]) -> Option<f64> {
    let genres: Vec<HashSet<&str>> = list
        .iter()
        .take(20)
        .filter_map(|k| tools.titles.get(k))
        .map(|t| t.genres.iter().map(String::as_str).collect())
        .collect();
    let mut sum = (0., 0);
    for (i, a) in genres.iter().enumerate() {
        for b in &genres[..i] {
            let both = a.intersection(b).count() as f64;
            sum.0 += both / a.union(b).count().max(1) as f64;
            sum.1 += 1;
        }
    }
    (sum.1 > 0).then(|| sum.0 / f64::from(sum.1))
}

fn rows(tools: &Tools, task: &str, methods: &[String], asked: &[Asked]) -> Vec<Row> {
    let middle = |mut values: Vec<f64>, at: f64| {
        values.sort_by(f64::total_cmp);
        values
            .get(((values.len() as f64 - 1.) * at).max(0.) as usize)
            .copied()
            .unwrap_or(0.)
    };
    let each = |m: usize, of: &dyn Fn(&Case, &Scored) -> Option<f64>| {
        let values: Vec<(u64, f64)> = asked
            .iter()
            .filter_map(|(case, a)| Some((case.person, of(case, &a[m])?)))
            .collect();
        mean(&values)
    };
    let glance =
        |m: usize, of: &dyn Fn(&Look) -> Option<f64>| each(m, &|_, a| of(a.look.as_ref()?));
    // Recall in the first 20 of only those wanted titles that are such.
    let part = |m: usize, such: &dyn Fn(&Case, Key) -> bool| {
        each(m, &|case, answer| {
            let wanted: HashSet<Key> = case
                .liked
                .iter()
                .copied()
                .filter(|k| such(case, *k))
                .collect();
            let hits = answer
                .series
                .iter()
                .take(20)
                .filter(|k| wanted.contains(k))
                .count();
            (!wanted.is_empty()).then(|| hits as f64 / wanted.len() as f64)
        })
    };
    methods
        .iter()
        .enumerate()
        .map(|(m, method)| {
            let different: HashSet<Key> = asked
                .iter()
                .flat_map(|(_, a)| a[m].series.iter().take(20).copied())
                .collect();
            let overlaps: Vec<f64> = asked
                .iter()
                .filter_map(|(_, a)| overlap(tools, &a[m].series))
                .collect();
            let fame = asked
                .iter()
                .flat_map(|(_, a)| a[m].series.iter().take(20))
                .map(|k| tools.place.get(k).map_or(tools.places.len(), |p| *p) as f64)
                .collect();
            let mut again = Vec::new();
            for pair in asked.windows(2) {
                let first: HashSet<&Key> = pair[0].1[m].series.iter().take(20).collect();
                if pair[0].0.person == pair[1].0.person && !first.is_empty() && task == "dated" {
                    let next = pair[1].1[m].series.iter().take(20);
                    again.push(
                        next.filter(|k| first.contains(k)).count() as f64 / first.len() as f64,
                    );
                }
            }
            let took: Vec<f64> = asked.iter().map(|(_, a)| a[m].ms).collect();
            Row {
                task: task.into(),
                method: method.clone(),
                cases: asked.len(),
                pooled: each(m, &|_, a| {
                    Some(a.score.pooled as f64 / a.score.wanted as f64)
                }),
                recall: DEPTHS
                    .iter()
                    .enumerate()
                    .map(|(i, d)| (format!("{d:02}"), each(m, &|_, a| Some(a.score.recall[i]))))
                    .collect(),
                ndcg20: each(m, &|_, a| Some(a.score.ndcg)),
                gain: (m > 0).then(|| {
                    let gaps: Vec<(u64, f64)> = asked
                        .iter()
                        .map(|(case, a)| (case.person, a[m].score.ndcg - a[0].score.ndcg))
                        .collect();
                    mean(&gaps)
                }),
                fair: each(m, &|_, a| a.fair),
                recent: part(m, &|case, k| {
                    let year = tools.titles.get(&k).map_or(0, |t| t.year);
                    let now = 1970 + (case.now_ms / 31_556_952_000) as i32;
                    year >= now - 1
                }),
                little_known: part(m, &|_, k| !tools.known.contains(&k)),
                unknown_to_model: part(m, &|_, k| !tools.titles.contains_key(&k)),
                disliked_per_list: each(m, &|_, a| Some(a.score.disliked as f64)),
                different: different.len(),
                genre_overlap: overlaps.iter().sum::<f64>() / overlaps.len().max(1) as f64,
                fame_place: middle(fame, 0.5),
                repeated: (!again.is_empty())
                    .then(|| again.iter().sum::<f64>() / again.len() as f64),
                found: glance(m, &|l| Some(l.found)),
                found_gain: (m > 0).then(|| {
                    each(m, &|case, a| {
                        let first = asked.iter().find(|(c, _)| std::ptr::eq(c, case))?;
                        Some(a.look.as_ref()?.found - first.1[0].look.as_ref()?.found)
                    })
                }),
                shelves: [
                    shelves::FOR_YOU,
                    shelves::NEW,
                    shelves::INTERESTS[0],
                    shelves::INTERESTS[1],
                    shelves::LESSER_KNOWN,
                    shelves::DIFFERENT,
                ]
                .into_iter()
                .map(|id| {
                    let of = |l: &Look| l.shelves.iter().find(|(s, _)| *s == id).map(|(_, v)| *v);
                    (id.to_owned(), glance(m, &of))
                })
                .collect(),
                doubtful: glance(m, &|l| Some(l.doubtful)),
                foreign: glance(m, &|l| Some(l.foreign)),
                named: glance(m, &|l| Some(l.named)),
                balance: glance(m, &|l| Some(l.balance)),
                ms_middle: middle(took.clone(), 0.5),
                ms_slow: middle(took, 0.95),
            }
        })
        .collect()
}

fn main() -> Result<()> {
    let args = args()?;
    let start = Instant::now();
    let titles: Vec<Title> = lines(&args.work.join("titles.jsonl"))?;
    let lists: Vec<List> = lines(&args.work.join("lists.jsonl"))?;
    let mut people: Vec<Events> = lines(&args.work.join("people.jsonl"))?;
    people.retain(|p| p.split == args.split);
    people.sort_by_key(|p| p.u);
    people.truncate(args.people);
    let by_people = |kind: TitleKind| -> Vec<Key> {
        let mut some: Vec<&Title> = titles.iter().filter(|t| t.key().0 == kind).collect();
        some.sort_by(|a, b| {
            b.people
                .total_cmp(&a.people)
                .then(a.key().1.cmp(&b.key().1))
        });
        some.iter().map(|t| t.key()).collect()
    };
    let (places, films) = (by_people(TitleKind::Series), by_people(TitleKind::Movie));
    let known = places.iter().take(WELL_KNOWN);
    let known = known.chain(films.iter().take(WELL_KNOWN_FILMS));
    let place = places.iter().enumerate().chain(films.iter().enumerate());
    let mut tools = Tools {
        known: known.copied().collect(),
        place: place.map(|(i, k)| (*k, i)).collect(),
        places,
        popular: lists
            .iter()
            .filter(|l| l.of().is_none())
            .flat_map(List::listed)
            .collect(),
        lists: lists
            .iter()
            .filter_map(|l| Some((l.of()?, l.listed().collect())))
            .collect(),
        films: titles
            .iter()
            .filter(|t| t.key().0 == TitleKind::Movie)
            .map(|t| (t.key(), t.genres.clone()))
            .collect(),
        ratings: titles
            .iter()
            .filter_map(|t| Some((t.key(), t.rating?)))
            .collect(),
        titles: titles.into_iter().map(|t| (t.key(), t)).collect(),
        models: HashMap::new(),
        indexes: HashMap::new(),
        weights: args.weights.clone(),
        began: HashMap::new(),
        explore: args.explore,
    };
    if let Some(path) = &args.model {
        tools.models.insert(String::new(), Model::open(path)?);
    }
    if let Some(path) = &args.index {
        let index = Index::open(path)?;
        let days = index
            .shows()
            .iter()
            .filter_map(|s| Some((s.key()?, s.premiered.as_deref().and_then(date_ms)?)));
        tools.began = days.collect();
        tools.indexes.insert(String::new(), index);
    }
    for method in &args.methods {
        match method.split_once('@') {
            Some(("content" | "listed", file)) => {
                let index = Index::open(Path::new(file))?;
                tools.indexes.insert(file.into(), index);
            }
            Some((_, file)) => {
                tools
                    .models
                    .insert(file.into(), Model::open(Path::new(file))?);
            }
            None => {}
        }
    }
    if args.methods.iter().any(|m| m.starts_with("words")) {
        let (model, index) = (tools.models.get(""), tools.indexes.get(""));
        let model = model.context("--model is missing")?;
        let index = index.context("--index is missing")?;
        let vectors: Vec<Vec<f32>> = index
            .shows()
            .iter()
            .enumerate()
            .map(|(at, show)| match index.has_vector(at) {
                true => model.words_of(&format!("{}. {}", show.genres.join(", "), show.overview)),
                false => Vec::new(),
            })
            .collect();
        let about = IndexAbout {
            dims: vectors.iter().map(Vec::len).max().unwrap_or(0),
            ..index.about().clone()
        };
        let made = Index::read(&Index::pack(about, index.shows(), &vectors)?)?;
        tools.indexes.insert("words".into(), made);
    }
    let by_key: HashMap<Key, &Title> = tools.titles.iter().map(|(k, t)| (*k, t)).collect();
    let mut methods = args.methods.clone();
    if methods.is_empty() {
        methods.push("lists".into());
        methods.extend(args.model.as_ref().map(|_| "model".to_owned()));
        methods.extend(args.index.as_ref().map(|_| "content".to_owned()));
        let both = args.model.as_ref().and(args.index.as_ref());
        methods.extend(both.map(|_| "hybrid".to_owned()));
    }

    if let Some(file) = &args.pairs {
        return tools.pairs(file);
    }
    if let Some(file) = &args.show {
        let text = std::fs::read_to_string(file).context("Cannot read the viewers")?;
        let viewers: Vec<Viewer> = serde_json::from_str(&text)?;
        let now_ms = jiff::Timestamp::now().as_millisecond();
        for viewer in &viewers {
            tools.show(viewer, &methods, now_ms)?;
        }
        return Ok(());
    }

    if args.faults {
        let cut = date_ms(CUTS[CUTS.len() - 1]).context("The last cut is a day")?;
        let people = people.iter().filter_map(|p| p.at(cut, AHEAD_DAYS, &by_key));
        return tools.faults(&people.collect::<Vec<_>>(), &methods, args.threads);
    }

    let mut tasks: Vec<(String, Vec<Case>)> = Vec::new();
    for task in &args.tasks {
        match task.as_str() {
            "dated" => {
                let cuts: Vec<i64> = CUTS.iter().filter_map(|d| date_ms(d)).collect();
                let cases = people
                    .iter()
                    .flat_map(|p| {
                        cuts.iter()
                            .filter_map(|cut| p.at(*cut, AHEAD_DAYS, &by_key))
                    })
                    // Series are what is looked for here, and only those
                    // that could be suggested on that day.
                    .map(|mut case| {
                        let began = |k: &Key| tools.began.get(k).copied().unwrap_or(0);
                        case.liked
                            .retain(|k| k.0 == TitleKind::Series && began(k) <= case.now_ms);
                        case
                    })
                    .filter(|case| !case.liked.is_empty());
                tasks.push(("dated".into(), cases.collect()));
            }
            "short" => {
                for n in SHORT {
                    let cases = people
                        .iter()
                        .filter_map(|p| p.short(n, &mut Dice::new(args.seed, p.u), &by_key))
                        .filter(|case| !case.liked.is_empty());
                    tasks.push((format!("short {n:02} (simulated)"), cases.collect()));
                }
            }
            "hidden" => {
                let cases = people.iter().flat_map(|p| {
                    let by_key = &by_key;
                    (0..3).filter_map(move |turn| {
                        let mut dice = Dice::new(args.seed * 100 + turn, p.u);
                        p.without_some(TitleKind::Series, &mut dice, by_key)
                    })
                });
                tasks.push(("hidden favorites".into(), cases.collect()));
            }
            "films" => {
                let cuts: Vec<i64> = CUTS.iter().filter_map(|d| date_ms(d)).collect();
                let film = |k: &Key| k.0 == TitleKind::Movie;
                let cases = people.iter().flat_map(|p| {
                    let cuts = cuts.iter();
                    cuts.filter_map(|cut| p.at(*cut, AHEAD_DAYS, &by_key))
                });
                let cases = cases.map(|mut case| {
                    case.liked.retain(film);
                    case
                });
                let cases = cases.filter(|case| !case.liked.is_empty());
                tasks.push(("films, dated".into(), cases.collect()));
                let cases = people.iter().filter_map(|p| {
                    let mut dice = Dice::new(args.seed * 100, p.u);
                    p.without_some(TitleKind::Movie, &mut dice, &by_key)
                });
                tasks.push(("films, hidden favorites".into(), cases.collect()));
            }
            other => bail!("There is no task {other}"),
        }
    }

    let mut report = Vec::new();
    println!(
        "{:26} {:9} {:>5} {:>5}  in pool  R@10   R@20   R@50   NDCG@20 (95% range)      gain over first (95% range)     fair (95% range)     recent little  unknown  disl. differ alike fame repeat   ms  slow",
        "task", "method", "cases", "ppl"
    );
    for (task, cases) in tasks {
        let next = AtomicUsize::new(0);
        let wanted = match task.starts_with("films") {
            true => TitleKind::Movie,
            false => TitleKind::Series,
        };
        let mut asked: Vec<(usize, Asked)> = std::thread::scope(|scope| {
            let work = || -> Result<Vec<(usize, Asked)>> {
                let mut done = Vec::new();
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(case) = cases.get(at) else {
                        return Ok(done);
                    };
                    let mut answers = Vec::new();
                    let progress = Progress::of(&case.history, tools.indexes.get(""));
                    let mut case = case.clone();
                    case.liked.retain(|key| !tools.untold(&progress, *key));
                    if case.liked.is_empty() {
                        continue;
                    }
                    let case = &case;
                    for method in &methods {
                        let mut answer = tools.ask(method, case, wanted)?;
                        answer.series.retain(|key| !tools.untold(&progress, *key));
                        answers.push(Scored {
                            score: score(&answer.series, &answer.pool, &case.liked, &case.disliked),
                            fair: (wanted == TitleKind::Series)
                                .then(|| tools.fair(case, &answer))
                                .flatten(),
                            look: answer.look,
                            series: answer.series,
                            ms: answer.ms,
                        });
                    }
                    done.push((at, (case.clone(), answers)));
                }
            };
            let threads: Vec<_> = (0..args.threads).map(|_| scope.spawn(work)).collect();
            let done = threads
                .into_iter()
                .map(|t| t.join().expect("a worker panicked"));
            Ok::<_, anyhow::Error>(
                done.collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .flatten()
                    .collect(),
            )
        })?;
        asked.sort_by_key(|(at, _)| *at);
        let asked: Vec<Asked> = asked.into_iter().map(|(_, a)| a).collect();
        for row in rows(&tools, &task, &methods, &asked) {
            let range = |m: &Mean| match m.people {
                0 => "-".to_owned(),
                _ => format!("{:.3} ({:.3}–{:.3})", m.mean, m.low, m.high),
            };
            let gain = row.gain.as_ref().map_or(String::new(), |g| {
                format!("{:+.3} ({:+.3}–{:+.3})", g.mean, g.low, g.high)
            });
            println!(
                "{:26} {:9} {:5} {:5}  {:.3}    {}  {:24} {:30} {:21} {:.3}  {:.3}   {:.3}   {:.2}  {:5} {:.2} {:5.0} {:5}  {:4.0} {:5.0}",
                row.task,
                row.method,
                row.cases,
                row.ndcg20.people,
                row.pooled.mean,
                row.recall
                    .values()
                    .map(|m| format!("{:.3}", m.mean))
                    .collect::<Vec<_>>()
                    .join("  "),
                range(&row.ndcg20),
                gain,
                range(&row.fair),
                row.recent.mean,
                row.little_known.mean,
                row.unknown_to_model.mean,
                row.disliked_per_list.mean,
                row.different,
                row.genre_overlap,
                row.fame_place,
                row.repeated.map_or("-".into(), |r| format!("{r:.2}")),
                row.ms_middle,
                row.ms_slow
            );
            report.push(row);
        }
    }
    // The same for all shelves, as far as they are seen at once.
    println!(
        "\nThe first {SEEN} of every shelf: how much of what is wanted is there, and how much of each shelf is wanted"
    );
    println!(
        "{:26} {:9} found (95% range)        gain over first (95% range)    for you  new    int. 1  int. 2  lesser  differ  doubtful foreign named balance",
        "task", "method"
    );
    for row in &report {
        let range = |m: &Mean| format!("{:.3} ({:.3}–{:.3})", m.mean, m.low, m.high);
        let gain = row.found_gain.as_ref().map_or(String::new(), |g| {
            format!("{:+.3} ({:+.3}–{:+.3})", g.mean, g.low, g.high)
        });
        let of = |id: &str| row.shelves.get(id).map_or(0., |m| m.mean);
        println!(
            "{:26} {:9} {:24} {:30} {:.3}    {:.3}  {:.3}   {:.3}   {:.3}   {:.3}   {:.2}     {:.2}    {:.2}  {:.2}",
            row.task,
            row.method,
            range(&row.found),
            gain,
            of(shelves::FOR_YOU),
            of(shelves::NEW),
            of(shelves::INTERESTS[0]),
            of(shelves::INTERESTS[1]),
            of(shelves::LESSER_KNOWN),
            of(shelves::DIFFERENT),
            row.doubtful.mean,
            row.foreign.mean,
            row.named.mean,
            row.balance.mean,
        );
    }
    println!(
        "{} people of {}, {:.0} s",
        people.len(),
        args.split,
        start.elapsed().as_secs_f64()
    );
    if let Some(out) = &args.out {
        std::fs::write(out, serde_json::to_string_pretty(&report)?)?;
    }
    Ok(())
}
