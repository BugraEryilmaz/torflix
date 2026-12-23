//! Measure suggestions on people kept out of training, through the very code
//! that fills Home. See docs/recommendations.md for how to run it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::date_ms;
use torflix_core::policy::suggest::{Candidate, Key, Past, Taste};
use torflix_core::policy::taste::{Part, weigh};
use torflix_core::settings::{Explore, Format};
use torflix_recommend::blend::Weights;
use torflix_recommend::evaluate::{
    Case, DEPTHS, Dice, Events, List, Mean, Score, Title, mean, score,
};
use torflix_recommend::shelves::{self, Listed, Request, Shelf};
use torflix_recommend::{Described, Index, IndexAbout, Model};

const USAGE: &str = "torflix-evaluate WORK [--model FILE] [--index FILE] [--weights JSON]
    [--split val|test] [--methods lists,listed,model,content,hybrid] [--tasks dated,short,hidden]
    [--people N] [--seed N] [--threads N] [--out FILE]

A method can name a file of its own: model@FILE or hybrid@FILE for another
model, content@FILE for another index. hybrid-model leaves the model out of a
hybrid, and so with -about, -lately, -facts, -liked, -fame and -against.
hybrid-own and content-own fit the weights to each person first.
words is content with the model's averages of words in place of the index's
vectors.

WORK holds people.jsonl, titles.jsonl and lists.jsonl from tools/recommender/histories.py.";

/// Days after a cut in which a title must be begun to be looked for.
const AHEAD_DAYS: i64 = 120;
const CUTS: [&str; 3] = ["2025-02-01", "2025-04-01", "2025-06-01"];
const SHORT: [usize; 6] = [0, 1, 3, 5, 10, 30];
/// Series outside this many of the most watched are little known.
const WELL_KNOWN: usize = 400;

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
    /// The series by how many people watched them, and where each stands.
    places: Vec<Key>,
    place: HashMap<Key, usize>,
    /// The best known series.
    known: HashSet<Key>,
    /// The day series began, as far as the index says.
    began: HashMap<Key, i64>,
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
            let at = list.iter().position(|(_, v)| *v < value);
            list.insert(at.unwrap_or(list.len()), (key, value));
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
    ms: f64,
}

/// How many series about as well known a wanted one is set against.
const PEERS: usize = 60;

impl Tools {
    fn of_lists(&self, case: &Case, exclude: &HashSet<Key>) -> (Vec<Shelf>, HashSet<Key>) {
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
                });
                found.len() - 1
            })
        };
        for title in &case.history {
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
            genres: Vec::new(),
            exclude: exclude.clone(),
            format: Format::Series,
        };
        let pool = found
            .iter()
            .map(|c| c.key)
            .filter(|k| !exclude.contains(k))
            .collect();
        let shelves = shelves::from_lists(&found, &taste, |key| {
            self.titles
                .get(&key)
                .map(|t| (t.name.clone(), Some(t.year)))
        });
        (shelves, pool)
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
            };
            let parts = shelves::worth(index, model, &request, &HashMap::new(), &ones);
            // Without the lists and fame, which are not fitted.
            let of = |k: &Key| {
                let p = parts.get(k)?;
                Some([p[0], p[1], p[2], p[3], p[5], p[7]].map(f64::from))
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

    fn ask(&self, method: &str, case: &Case) -> Result<Answer> {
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
            genres: &[],
            releases: &[],
            now_ms: case.now_ms,
            format: Format::Series,
            // What strays from the history is not there to be found again.
            explore: Explore::Never,
            shown: &HashMap::new(),
        };
        let told: HashMap<Key, Described> = HashMap::new();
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
        let blended = |index: &Index, model: Option<&Model>, listed: Listed| {
            let resolve = |_: &_| None;
            shelves::from_index(index, model, &request, &told, &weights, listed, &resolve)
        };
        let open = |index: &Index| -> HashSet<Key> {
            let keys = index.shows().iter().filter_map(|s| s.key());
            keys.filter(|k| !exclude.contains(k)).collect()
        };
        let (made, pool) = match kind {
            "lists" => self.of_lists(case, &exclude),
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
                let (made, _) = self.of_lists(case, &exclude);
                let series = made.into_iter().next().map_or(Vec::new(), |s| s.choices);
                let listed = Listed {
                    series,
                    ..Listed::default()
                };
                (blended(index(file)?, None, listed), open(index(file)?))
            }
            "hybrid" => {
                let made = blended(index("")?, Some(model()?), Listed::default());
                (made, open(index("")?))
            }
            other => bail!("There is no method {other}"),
        };
        let ms = start.elapsed().as_secs_f64() * 1000.;
        let series: Vec<Key> = together(&made)
            .into_iter()
            .filter(|k| k.0 == TitleKind::Series)
            .collect();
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
            ms,
        })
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
    let mut series: Vec<&Title> = titles
        .iter()
        .filter(|t| t.key().0 == TitleKind::Series)
        .collect();
    series.sort_by(|a, b| {
        b.people
            .total_cmp(&a.people)
            .then(a.key().1.cmp(&b.key().1))
    });
    let places: Vec<Key> = series.iter().map(|t| t.key()).collect();
    let mut tools = Tools {
        known: places.iter().take(WELL_KNOWN).copied().collect(),
        place: places.iter().enumerate().map(|(i, k)| (*k, i)).collect(),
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
        titles: titles.into_iter().map(|t| (t.key(), t)).collect(),
        models: HashMap::new(),
        indexes: HashMap::new(),
        weights: args.weights.clone(),
        began: HashMap::new(),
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
                        p.without_some(&mut Dice::new(args.seed * 100 + turn, p.u), by_key)
                    })
                });
                tasks.push(("hidden favorites".into(), cases.collect()));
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
        let mut asked: Vec<(usize, Asked)> = std::thread::scope(|scope| {
            let work = || -> Result<Vec<(usize, Asked)>> {
                let mut done = Vec::new();
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(case) = cases.get(at) else {
                        return Ok(done);
                    };
                    let mut answers = Vec::new();
                    for method in &methods {
                        let answer = tools.ask(method, case)?;
                        answers.push(Scored {
                            score: score(&answer.series, &answer.pool, &case.liked, &case.disliked),
                            fair: tools.fair(case, &answer),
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
            let range = |m: &Mean| format!("{:.3} ({:.3}–{:.3})", m.mean, m.low, m.high);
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
