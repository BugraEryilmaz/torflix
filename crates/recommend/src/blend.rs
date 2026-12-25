//! Series for a history, from everything there is to tell by: what people
//! with a like history watched, where the model knows; what a series is
//! about; and who made it, when and where. Each finds candidates by itself,
//! so a series no one has heard of can come forward by what it is alone.
//!
//! All of the history counts. It is drawn together into interests only to
//! compare it with tens of thousands of series at once.

mod choose;
mod reasons;
mod taste;
mod weights;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::{Key, Tie};
use torflix_core::policy::taste::{Part, Says, Watched, weigh};

use crate::Described;
use crate::index::{Index, Kinds, Show, Told};
use crate::kin::{ALIKE, CLEARLY, Group, Kin, Past, groups};
use crate::kinds;
use crate::leaning::{self, Leaning, RARE, telling};
use crate::likeness::{Film, belongs, is_a_kind, is_told, kind, kind_of, kinds_of};
use crate::model::{Model, Small, dot, unit};
use crate::story::{self, Progress, Turn};
use crate::suggest::Reading;
use crate::traits;

use taste::{Habit, themes};
pub use weights::Weights;

/// How many things speak for a series.
pub const PARTS: usize = 9;

/// Forms of series suggested unless the history says otherwise.
const FORMS: &[&str] = &["Scripted", "Animation", "Documentary", "Reality"];
/// Best of each kind of candidate looked at.
const EACH: usize = 200;
/// What a series left after its pilot says against others like it, next to
/// one the viewer said they dislike.
const LEFT: f32 = 0.4;
/// Titles of the history compared one by one, the most telling ones.
const COMPARED: usize = 200;
/// Days within which a series is new.
const NEW_DAYS: i64 = 400;
/// Steps that what speaks for a series counts for at most beside the first
/// shelf.
const MOST: f32 = 2.5;
/// People the model learned from who watched a title, from which on it can tell
/// what else they like. Of five it only knows what everybody watches.
const VERSED: f32 = 10.;
/// Steps from the usual under which a series is thought bad: a rating of 6
/// by many.
const BAD: f32 = -1.4;
/// Days of being shown after which more make no difference.
const SHOWN_DAYS: u32 = 10;

/// Where a candidate came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The recommendation model.
    Model,
    /// About the same as an interest.
    About,
    /// Shares makers, cast, genres or terms.
    Facts,
    /// TMDB lists it as related to titles of the history, or as popular.
    Listed,
    /// Came out lately.
    New,
    /// Few look at it, and those who did liked it.
    Niche,
    /// Widely known and liked.
    Popular,
    /// Unlike what was watched, on purpose.
    Stray,
}

/// What went into a value, for whoever wants to know.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Detail {
    pub from: Vec<Origin>,
    /// Part by part, each with its weight already in it.
    pub parts: Vec<(String, f32)>,
    /// What is not known of it.
    pub missing: Vec<String>,
}

/// A title of the history that speaks for a suggestion.
#[derive(Clone, Debug, PartialEq)]
pub struct Because {
    pub name: String,
    pub strength: f32,
    pub tie: Tie,
    /// What the two share, where that is certain, as a line of a card:
    /// "The time travel of Dark".
    pub shared: Option<String>,
    /// Of what kind both are: "Crime drama".
    pub kind: Option<String>,
}

/// A series of the index with what speaks for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub at: usize,
    pub value: f32,
    /// The strongest first.
    pub because: Vec<Because>,
    /// Of what kind both it and something they liked are, where it is like that
    /// and a card cannot say so: the one is known for something else first.
    pub kin: Option<String>,
    /// Why it is there, if not because of titles of the history.
    pub note: Option<String>,
    pub detail: Detail,
}

impl Found {
    /// Whether something of the history speaks for it.
    pub(crate) fn speaks(&self) -> bool {
        !self.because.is_empty() || self.kin.is_some()
    }
}

/// A part of the taste, as a shelf of its own.
#[derive(Default)]
pub struct Interest {
    /// The one or two titles of the history it is named after.
    pub names: Vec<String>,
    /// The same by their places among those that say something.
    pub leads: Vec<usize>,
    /// How much each series that belongs there is like them.
    pub near: HashMap<usize, f32>,
}

/// The genres of a history, and of all there is.
pub struct Genres<'a> {
    pub leaning: Leaning,
    /// How many series there are of each.
    all: &'a HashMap<String, usize>,
}

impl<'a> Genres<'a> {
    fn of(index: &'a Index, leaning: Leaning) -> Self {
        let all = &index.of_genre;
        Self { leaning, all }
    }

    /// The genre by which a series is of another kind than what the viewer
    /// watches, if it is. Drama says little beside another one.
    pub fn rare<'s>(&self, show: &'s Show) -> Option<&'s str> {
        let mut telling = telling(&show.genres);
        let had = |g: &str| self.leaning.to(g);
        // Nobody is offered these unasked.
        if show.genres.iter().any(|g| g == "Adult") {
            return None;
        }
        // "Western" tells more than "Adventure".
        let first = telling.clone().min_by_key(|g| self.all.get(*g))?;
        telling
            .all(|g| (0. ..RARE).contains(&had(g)))
            .then_some(first)
    }
}

/// One series of the history the index knows.
struct Liked {
    at: usize,
    weight: f32,
    vector: Vec<f32>,
}

pub struct Blend<'a> {
    /// Whether there is a model, which may know none of this, and whether it
    /// learned enough about anything that was liked.
    modelled: bool,
    versed: bool,
    pub(crate) index: &'a Index,
    history: &'a [Watched],
    /// What is told of titles of the history no index has, by their place.
    films: HashMap<usize, Film<'a>>,
    weights: Weights,
    /// Whether each series may be suggested at all.
    open: Vec<bool>,
    /// Whether each title of the history was liked, and how many were.
    liked: Vec<bool>,
    likes: usize,
    genres: Genres<'a>,
    /// The titles of the history that say most, and how like them the
    /// candidates are.
    past: Vec<Past>,
    kin: Kin,
    pub groups: Vec<Group>,
    /// Per candidate: how much the model has each title of the history speak
    /// for it, where it knows both.
    linear: HashMap<usize, Vec<f32>>,
    /// Candidates, by where they come from.
    found: HashMap<usize, Vec<Origin>>,
    /// Those of a world of stories the viewer knows nothing of.
    foreign: HashSet<usize>,
    /// Those a liked story goes on with, and the title of the history they
    /// come right after, by its place there.
    next: HashMap<usize, usize>,
    /// Per series: what speaks for it, before weights.
    model: Vec<Option<f32>>,
    about: Vec<f32>,
    lately: Vec<f32>,
    facts: Vec<f32>,
    /// Its place on the lists, if it is there.
    listed: Vec<Option<usize>>,
    /// What speaks against it, weighed already.
    against: Vec<f32>,
    habit: Vec<f32>,
    guess: Vec<f32>,
    value: Vec<f32>,
    /// Per candidate: what it is worth on the first shelf, and on the others.
    worth: HashMap<usize, (f32, f32)>,
    /// A step between candidates by what they are worth, and their middle.
    spread: (f32, f32),
    now_day: i64,
    /// Whether the viewer watches series of each language, by its number.
    spoken: Vec<bool>,
    /// The middle of all that was liked.
    whole: Small,
}

/// What a blend is made for.
pub struct Ask<'a> {
    pub history: &'a [Watched],
    pub exclude: &'a HashSet<Key>,
    pub genres: &'a [String],
    pub now_ms: i64,
    /// What titles are that are not in the index, films above all.
    pub told: &'a HashMap<Key, Described>,
    /// On how many days each was shown and not opened.
    pub shown: &'a HashMap<Key, u32>,
    /// Series found by lists of related titles, the best first.
    pub listed: &'a [Key],
    /// The genres of the history.
    pub leaning: &'a Leaning,
}

/// How each title of a history counts, and what it says in all: from liked a
/// lot to disliked. A few minutes of a pilot say little; a rating says it
/// all.
pub(crate) fn judged(history: &[Watched], now_ms: i64) -> Vec<(Says, f32)> {
    let part = |t: &Watched| Part {
        verdict: t.verdict(now_ms),
        age_days: t.age_days(now_ms),
    };
    let parts: Vec<Part> = history.iter().map(part).collect();
    let judge = |(title, says): (&Watched, Says)| {
        let all = says.watched * title.depth() + says.away;
        let left = all < 0. && !title.told();
        (says, if left { all * LEFT } else { all })
    };
    history.iter().zip(weigh(&parts)).map(judge).collect()
}

/// How much of a taste something is that was watched so many days ago. It
/// fades, and never wholly: a year later it is two thirds, and five years
/// later a third. Whoever watched nothing since still has all of it, as only
/// what one part of a taste is beside the others counts.
pub(crate) fn fresh(age_days: Option<f32>) -> f32 {
    age_days.map_or(0.6, |days| 0.25 + 0.75 * (-days.max(0.) / 700.).exp())
}

/// The same for what is of these months: what was watched five months ago is
/// half of it.
fn these_months(age_days: Option<f32>) -> f32 {
    age_days.map_or(0.2, |days| (-days.max(0.) / 200.).exp())
}

/// The same for each number up to `n`, by a few threads at once: there are
/// tens of thousands of descriptions to compare.
pub(crate) fn side_by_side<T: Send>(n: usize, each: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let part = n.div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let parts: Vec<_> = (0..n)
            .step_by(part)
            .map(|from| {
                let each = &each;
                scope.spawn(move || (from..(from + part).min(n)).map(each).collect::<Vec<T>>())
            })
            .collect();
        let done = parts.into_iter();
        done.flat_map(|p| p.join().expect("a comparison panicked"))
            .collect()
    })
}

/// Values as steps from the usual one, over the series that count.
fn level(values: &mut [f32], open: &[bool]) {
    let some = || {
        values
            .iter()
            .zip(open)
            .filter(|(_, o)| **o)
            .map(|(v, _)| *v)
    };
    let n = some().count().max(2) as f32;
    let mean = some().sum::<f32>() / n;
    let spread = (some().map(|v| (v - mean).powi(2)).sum::<f32>() / n).sqrt();
    // Where all are the same nothing is said.
    let by = if spread > 1e-6 { 1. / spread } else { 0. };
    values
        .iter_mut()
        .for_each(|v| *v = ((*v - mean) * by).clamp(-6., 6.));
}

/// Least squares for `y` by the columns of each row, a little shrunk.
fn fit<const N: usize>(rows: impl Iterator<Item = ([f32; N], f32)>) -> [f32; N] {
    let mut a = [[0f64; N]; N];
    let mut b = [0f64; N];
    for (x, y) in rows {
        for i in 0..N {
            b[i] += f64::from(x[i]) * f64::from(y);
            for j in 0..N {
                a[i][j] += f64::from(x[i]) * f64::from(x[j]);
            }
        }
    }
    for (i, row) in a.iter_mut().enumerate() {
        row[i] += 10.;
    }
    for i in 0..N {
        let by = a[i][i];
        for j in i + 1..N {
            let factor = a[j][i] / by;
            let own = a[i];
            for (to, from) in a[j].iter_mut().zip(own).skip(i) {
                *to -= factor * from;
            }
            b[j] -= factor * b[i];
        }
    }
    let mut out = [0f64; N];
    for i in (0..N).rev() {
        let rest: f64 = (i + 1..N).map(|j| a[i][j] * out[j]).sum();
        out[i] = (b[i] - rest) / a[i][i];
    }
    out.map(|v| v as f32)
}

/// How well a series is liked, in steps from what is usual. A rating counts
/// for as much as people look at it, and what nobody rated is not taken for
/// better than it likely is.
fn standing(show: &Show) -> f32 {
    let known = f32::from(show.fame) / 100.;
    let rating = match show.rating {
        Some(rating) => 6.8 + (rating - 6.8) * (0.3 + 0.7 * known),
        None => 6.2 + 0.3 * known,
    };
    ((rating - 7.) / 0.7).clamp(-3., 2.)
}

impl<'a> Blend<'a> {
    pub fn new(
        index: &'a Index,
        reading: Option<(&'a Model, &Reading<'a>)>,
        ask: &Ask<'a>,
        weights: &Weights,
    ) -> Self {
        let shows = index.shows();
        let now_day = ask.now_ms.div_euclid(86_400_000);
        let says = judged(ask.history, ask.now_ms);
        let place = |title: &Watched| {
            index.find(title.key).or_else(|| {
                let same = index.named(&title.name, Some(title.year?));
                (title.key.0 == TitleKind::Series && same.len() == 1).then(|| same[0])
            })
        };
        let places: Vec<Option<usize>> = ask.history.iter().map(place).collect();

        let (mut liked, mut disliked) = (Vec::new(), Vec::new());
        let mut past: Vec<(f32, Past)> = Vec::new();
        let mut versed = false;
        let mut wants = index.features().empty();
        let mut lately = vec![0f32; index.about().dims];
        for (i, (title, (says, base))) in ask.history.iter().zip(&says).enumerate() {
            let base = *base;
            if base == 0. {
                continue;
            }
            let mut own = Past {
                history: i,
                weight: base,
                fresh: fresh(title.age_days(ask.now_ms)),
                lately: these_months(title.age_days(ask.now_ms)),
                at: places[i],
                ..Past::default()
            };
            if let Some((_, reading)) = reading {
                own.audience = reading.direction_of(title.key);
                versed |= base > 0. && reading.watched_by(title.key) >= VERSED;
            }
            let Some(at) = places[i] else {
                // A film, or a series no index has: its genres still tell.
                if let Some(told) = ask.told.get(&title.key) {
                    let about = crate::subjects::of(title.key);
                    let kind = if title.key.0 == TitleKind::Series {
                        1.
                    } else {
                        0.35
                    };
                    // The model knows better who watches what beside a film.
                    if own.audience.is_empty() {
                        index
                            .features()
                            .want_told(told, about, base * kind, &mut wants);
                    }
                    own.facts = index.features().told(told, about);
                }
                past.push((base.abs() * (1. + says.lately), own));
                continue;
            };
            index.features().want(at, base, &mut wants);
            let vector = index.vector(at);
            own.vector = Small::of(&vector);
            past.push((base.abs() * (1. + says.lately), own));
            if base < 0. {
                disliked.push((-base, Small::of(&vector)));
                continue;
            }
            if says.lately > 0.05 {
                let weight = base * says.lately;
                lately
                    .iter_mut()
                    .zip(&vector)
                    .for_each(|(l, v)| *l += weight * v);
            }
            liked.push(Liked {
                at,
                weight: base,
                vector,
            });
        }
        past.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.history.cmp(&b.1.history)));
        past.truncate(COMPARED);
        let genres = Genres::of(index, ask.leaning.clone());
        let past: Vec<Past> = past.into_iter().map(|(_, past)| past).collect();
        let likes = says.iter().filter(|(s, _)| s.watched > 0.).count();
        // Chosen genres stand in until there is a history, then fade.
        let faint = 3. / (3. + liked.len() as f32);
        let chosen = Described {
            genres: ask.genres.to_vec(),
            ..Described::default()
        };
        index.features().want_told(&chosen, &[], faint, &mut wants);

        let forms: HashSet<&str> = liked.iter().map(|l| shows[l.at].form.as_str()).collect();
        let forms: Vec<bool> = (index.forms.names.iter())
            .map(|form| FORMS.contains(&form.as_str()) || forms.contains(form.as_str()))
            .collect();
        // Those of the history, and what is never to be suggested.
        let mut out = vec![false; shows.len()];
        let excluded = ask.exclude.iter().filter_map(|key| index.find(*key));
        for at in places.iter().copied().flatten().chain(excluded) {
            out[at] = true;
        }
        let open: Vec<bool> = shows
            .iter()
            .enumerate()
            .map(|(i, show)| {
                index.began[i].is_some_and(|d| d <= ask.now_ms)
                    && forms[usize::from(index.forms.of[i])]
                    && !out[i]
                    && !ask.leaning.is_unasked(show.key(), &show.genres)
                    // The genres chosen are all there is to go by at first.
                    && (likes > 0
                        || ask.genres.is_empty()
                        || crate::shelves::chosen_for(&show.genres, ask.genres))
            })
            .collect();

        let interests = themes(&liked);
        let all = unit(
            liked
                .iter()
                .fold(vec![0.; index.about().dims], |mut sum, l| {
                    sum.iter_mut()
                        .zip(&l.vector)
                        .for_each(|(s, v)| *s += l.weight * v);
                    sum
                }),
        );
        let most = interests
            .iter()
            .map(|i| i.weight)
            .fold(0f32, f32::max)
            .max(1e-6);
        let lately = unit(lately);
        let (all, lately) = (Small::of(&all), Small::of(&lately));
        let (has_all, has_lately) = (!all.is_empty(), !lately.is_empty());
        let interests: Vec<(Small, f32)> = interests
            .iter()
            .map(|c| (Small::of(&c.centre), 0.7 + 0.3 * (c.weight / most).sqrt()))
            .collect();
        let n = shows.len();
        // What it is about, the same next to what was watched lately, and
        // what speaks against it.
        let compare = |i: usize| -> [f32; 3] {
            if !open[i] || !index.has_vector(i) {
                return [0.; 3];
            }
            // The nearest interest, a small one a little less, and the
            // history as a whole.
            let near = interests
                .iter()
                .map(|(centre, weight)| index.like(i, centre) * weight)
                .fold(0f32, f32::max);
            let about = match has_all {
                true => near + 0.5 * index.like(i, &all),
                false => 0.,
            };
            let now = match has_lately {
                true => index.like(i, &lately),
                false => 0.,
            };
            let against = disliked
                .iter()
                .map(|(weight, v)| weight.min(1.5) * (index.like(i, v) - 0.3).max(0.))
                .fold(0., f32::max);
            [about, now, 5. * weights.against * against]
        };
        let compared = side_by_side(n, compare);
        let of = |part: usize| -> Vec<f32> { compared.iter().map(|c| c[part]).collect() };
        let (mut about, mut now, against) = (of(0), of(1), of(2));
        let mut facts = side_by_side(n, |i| match open[i] {
            true => index.features().score(i, &wants),
            false => 0.,
        });
        level(&mut about, &open);
        level(&mut now, &open);
        level(&mut facts, &open);
        let watched: Vec<usize> = liked.iter().map(|l| l.at).collect();
        let usual = Habit::of(index, &watched);
        let mut spoken = vec![false; index.languages.usual.len()];
        for at in &watched {
            spoken[usize::from(index.languages.of[*at])] = true;
        }
        let habit = side_by_side(n, |i| if open[i] { usual.fits(i) } else { 0. });

        let mut listed = vec![None; n];
        for (place, key) in ask.listed.iter().enumerate() {
            if let Some(at) = index.find(*key) {
                listed[at] = Some(place);
            }
        }

        // What the model says of the series it knows, by steps as well.
        let mut model = vec![None; n];
        if let Some((known, reading)) = reading {
            let mut scores: Vec<(usize, f32)> = Vec::new();
            for title in known.places_of(TitleKind::Series) {
                if let Some(at) = index.find(known.key(title)).filter(|at| open[*at]) {
                    scores.push((at, reading.score(title)));
                }
            }
            let mut values: Vec<f32> = scores.iter().map(|(_, s)| *s).collect();
            let open = vec![true; values.len()];
            level(&mut values, &open);
            for ((at, _), value) in scores.iter().zip(values) {
                model[*at] = Some(value);
            }
        }
        // What it would likely say of the others, by how what is known of
        // both goes with what it does say.
        let tell = |i: usize| {
            let show = &shows[i];
            let fame = f32::from(show.fame) / 50. - 1.;
            [1., about[i], now[i], facts[i], standing(show), fame]
        };
        let by = fit((0..n).filter_map(|i| Some((tell(i), model[i]?))));
        let guess: Vec<f32> = (0..n)
            .map(|i| if open[i] { dot(&tell(i), &by) } else { 0. })
            .collect();

        let mut blend = Self {
            index,
            modelled: reading.is_some(),
            versed,
            history: ask.history,
            films: (ask.history.iter().enumerate())
                .filter(|(i, _)| places[*i].is_none())
                .filter_map(|(i, title)| {
                    let told = ask.told.get(&title.key)?;
                    Some((i, Film::told(title.key, &title.name, told)))
                })
                .collect(),
            weights: weights.clone(),
            open,
            liked: says.iter().map(|(_, by)| *by > 0.).collect(),
            likes,
            genres,
            past,
            kin: Kin::of(index, &[], &[], |_| None),
            groups: Vec::new(),
            linear: HashMap::new(),
            found: HashMap::new(),
            foreign: HashSet::new(),
            next: HashMap::new(),
            model,
            about,
            lately: now,
            facts,
            listed,
            against,
            habit,
            guess,
            value: Vec::new(),
            worth: HashMap::new(),
            spread: (1., 0.),
            now_day,
            spoken,
            whole: all,
        };
        blend.value = side_by_side(n, |i| {
            if !blend.open[i] {
                return f32::NEG_INFINITY;
            }
            let days = shows[i].key().and_then(|k| ask.shown.get(&k)).copied();
            let shown = days.unwrap_or(0).min(SHOWN_DAYS) as f32;
            blend.parts(i).iter().map(|(_, v)| v).sum::<f32>() - weights.shown * shown
        });
        blend
    }

    /// Bring the candidates together, which shelves are made of, and compare
    /// them with the history title by title. That would take too long for
    /// every series there is.
    pub fn find(mut self, reading: Option<(&Model, &Reading)>) -> Self {
        let mut found = self.candidates();
        found.retain(|i, _| !Progress::is_extra(self.index, *i));
        // Whoever has not begun a story is sent to its beginning.
        let progress = Progress::of(self.history, Some(self.index));
        found.retain(|i, _| !progress.is_seen_anew(self.index, *i));
        let foreign = found.keys().copied().filter(|i| {
            let show = self.index.show(*i);
            show.key()
                .is_some_and(|key| progress.is_foreign(key, &show.name))
        });
        self.foreign = foreign.collect();
        for key in progress.next_parts() {
            let before = progress.goes_on_from(key);
            let before = self.history.iter().position(|t| Some(t.key) == before);
            let at = self.index.find(key).filter(|at| self.open[*at]);
            if let (Some(at), Some(before)) = (at, before.filter(|i| self.liked[*i])) {
                found.entry(at).or_insert_with(|| vec![Origin::Facts]);
                self.next.insert(at, before);
            }
        }
        let mut some: Vec<usize> = found.keys().copied().collect();
        some.sort_unstable();
        let before = side_by_side(some.len(), |n| progress.series(self.index, some[n]));
        for (part, turn) in some.into_iter().zip(before) {
            let Turn::After(first) = turn else { continue };
            let from = found.remove(&part).unwrap_or_default();
            // A film that comes first has its place on its own account.
            let first = first.and_then(|key| self.index.find(key));
            if let Some(first) = first.filter(|i| *i != part && self.open[*i]) {
                self.value[first] = self.value[first].max(self.value[part]);
                found.entry(first).or_insert(from);
            }
        }
        // In one order, so that the same is made of the same to the last bit.
        let mut all: Vec<usize> = found.keys().copied().collect();
        all.sort_unstable();
        let mut places = all.clone();
        places.extend(self.past.iter().filter_map(|p| p.at));
        places.sort_unstable();
        places.dedup();
        let audience = |at: usize| {
            let (model, reading) = reading?;
            Some(reading.own(model.find(self.index.show(at).key()?)?))
        };
        self.kin = Kin::of(self.index, &places, &self.past, audience);
        if let Some((model, reading)) = reading {
            let place = |past: &Past| reading.place(self.history[past.history].key);
            let read: Vec<Option<usize>> = self.past.iter().map(place).collect();
            for i in found.keys() {
                let known = self.index.show(*i).key().and_then(|k| model.find(k));
                let Some(title) = known else { continue };
                let says = reading.linear(title);
                let of = |at: &Option<usize>| at.map_or(0., |at| says[at]);
                self.linear.insert(*i, read.iter().map(of).collect());
            }
        }
        let line = |m: usize| story::line(&self.name(&self.past[m]));
        self.groups = groups(&self.past, &self.kin, line);
        self.turn_away();
        // What is of a kind they would rather not see is on no shelf, unless
        // it is like something they liked all the same.
        let refused = side_by_side(all.len(), |n| self.is_refused(all[n]));
        let mut refused = refused.into_iter();
        all.retain(|_| !refused.next().unwrap_or(false));
        found.retain(|i, _| all.binary_search(i).is_ok());
        for i in &all {
            let more = self.weights.dislike * self.disliked(*i);
            // Lists of what else people watch hold much that is nothing like
            // the history.
            if self.close(*i) < ALIKE / 2. && self.likes > 0 {
                let kindred = self.genres.leaning.kindred(kinds_of(self.index.show(*i)));
                let apart = match kindred == Some(0.) {
                    true => self.weights.strange,
                    false => self.weights.apart,
                };
                self.value[*i] -= apart * self.part_listed(*i);
            }
            self.value[*i] -= more;
            self.against[*i] += more;
        }
        let values: Vec<f32> = all.iter().map(|i| self.value[*i]).collect();
        let n = values.len().max(1) as f32;
        let mean = values.iter().sum::<f32>() / n;
        let spread = (values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n).sqrt();
        self.spread = (spread.max(1e-3), mean);
        let worth = |i: &usize| {
            let spurned = self.spurned(*i);
            let first = self.first(*i, spurned);
            (*i, (first, self.further(*i, first, spurned)))
        };
        self.worth = all.iter().map(worth).collect();
        self.found = found;
        self
    }

    /// Take from each part of the taste what was disliked of it: whoever liked
    /// crime for years, and gives the last two of it a 3, goes for less of it
    /// now.
    fn turn_away(&mut self) {
        let mut shares: Vec<f32> = self.groups.iter().map(|g| g.share).collect();
        let now = |past: &Past| past.weight * past.fresh;
        let liked = self.past.iter().filter(|p| p.weight > 0. && p.at.is_some());
        let all = liked.map(now).sum::<f32>().max(1e-6);
        for past in self.past.iter().filter(|p| p.weight < 0.) {
            let Some(at) = past.at else { continue };
            if let Some(group) = self.group(at) {
                // Of a part there is much of one bad title says little.
                shares[group] += now(past) / all;
            }
        }
        let left: f32 = shares.iter().map(|s| s.max(0.)).sum();
        if left > 1e-6 {
            for (group, share) in self.groups.iter_mut().zip(shares) {
                group.share = share.max(0.) / left;
            }
            self.groups.sort_by(|a, b| b.share.total_cmp(&a.share));
        }
    }

    /// How much of a group was watched in the last months.
    pub fn lately(&self, group: &Group) -> f32 {
        let of = |m: &usize| {
            let past = &self.past[*m];
            past.weight * past.lately
        };
        group.members.iter().map(of).sum()
    }

    /// How much more it is like something disliked than like anything liked.
    fn disliked(&self, i: usize) -> f32 {
        let (mut good, mut bad) = (ALIKE, 0f32);
        for (step, past) in self.kin.row(i).iter().zip(&self.past) {
            if past.weight > 0. {
                good = good.max(*step);
            } else {
                bad = bad.max(step * past.weight.abs().min(1.5));
            }
        }
        (bad - good).max(0.)
    }

    /// Titles of the history that are liked.
    pub fn known(&self) -> usize {
        self.likes
    }

    /// Its place on the lists of related and popular titles.
    pub fn place(&self, i: usize) -> Option<usize> {
        self.listed[i]
    }

    /// What the model says of it, if it knows it.
    pub(crate) fn of_model(&self, i: usize) -> Option<f32> {
        self.model[i]
    }

    fn part_listed(&self, i: usize) -> f32 {
        let place = self.listed[i].map(|p| p as f32);
        place.map_or(0., |p| self.weights.listed / (1. + p / 20.))
    }

    /// What speaks for a series, by name.
    pub fn parts(&self, i: usize) -> [(&'static str, f32); PARTS] {
        let (w, show) = (&self.weights, self.index.show(i));
        let model = self.model[i].unwrap_or(self.guess[i] * w.guess);
        [
            ("model", w.model * model),
            ("about", w.about * self.about[i]),
            ("lately", w.lately * self.lately[i]),
            ("facts", w.facts * self.facts[i]),
            ("listed", self.part_listed(i)),
            ("liked", w.liked * standing(show)),
            ("fame", w.fame * (f32::from(show.fame) / 50. - 1.)),
            ("habit", w.habit * self.habit[i]),
            ("against", -self.against[i]),
        ]
    }

    /// Days since it came out.
    fn age(&self, i: usize) -> i64 {
        let day = self.index.began[i];
        day.map_or(i64::MAX, |ms| self.now_day - ms.div_euclid(86_400_000))
    }

    /// Whether it is of a world of stories the viewer knows nothing of. One a
    /// story begins with takes the place of others, and is none.
    pub fn is_foreign(&self, i: usize) -> bool {
        self.foreign.contains(&i)
    }

    pub fn is_new(&self, i: usize) -> bool {
        self.age(i) <= NEW_DAYS
    }

    /// Little known, and liked by those who know it: neither much looked at,
    /// nor among the most watched of the people the model learned from.
    pub fn is_niche(&self, i: usize, known: Option<&HashSet<Key>>) -> bool {
        let show = self.index.show(i);
        let watched = known.is_some_and(|k| show.key().is_some_and(|key| k.contains(&key)));
        let good = match show.rating {
            Some(rating) => rating >= 7.,
            None => self.model[i].is_some(),
        };
        show.fame < 85 && !watched && good
    }

    /// The best by each way of finding, together.
    fn candidates(&self) -> HashMap<usize, Vec<Origin>> {
        type Value<'v> = Box<dyn Fn(usize) -> Option<f32> + Sync + 'v>;
        let shows = self.index.shows();
        let mut ways: Vec<(Origin, Value)> = vec![(Origin::Model, Box::new(|i| self.model[i]))];
        if self.past.iter().any(|p| p.at.is_some() && p.weight > 0.) {
            let about = |i| self.index.has_vector(i).then(|| self.about[i]);
            ways.push((Origin::About, Box::new(about)));
            // Of what it is about there are many hardly anyone vouches for.
            let good = move |i: usize| standing(&shows[i]) > -0.5 && shows[i].fame >= 60;
            let known = move |i| good(i).then(|| about(i)).flatten();
            ways.push((Origin::About, Box::new(known)));
        }
        let listed = |i: usize| Some(-(self.listed[i]? as f32));
        let new = |i| self.is_new(i).then(|| self.beside(i));
        let niche = |i| self.is_niche(i, None).then(|| self.beside(i));
        let popular = |i: usize| Some(f32::from(shows[i].fame) / 50. + standing(&shows[i]));
        ways.push((Origin::Facts, Box::new(|i| Some(self.facts[i]))));
        ways.push((Origin::Listed, Box::new(listed)));
        ways.push((Origin::New, Box::new(new)));
        ways.push((Origin::Niche, Box::new(niche)));
        ways.push((Origin::Popular, Box::new(popular)));
        let best = side_by_side(ways.len(), |way| {
            let value = &ways[way].1;
            let some = (0..shows.len()).filter(|i| self.open[*i]);
            let mut best: Vec<(usize, f32)> = some.filter_map(|i| Some((i, value(i)?))).collect();
            if best.len() > EACH {
                best.select_nth_unstable_by(EACH, |a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                best.truncate(EACH);
            }
            best
        });
        let mut found: HashMap<usize, Vec<Origin>> = HashMap::new();
        for ((origin, _), best) in ways.iter().zip(best) {
            for (i, _) in best {
                let from = found.entry(i).or_default();
                if !from.contains(origin) {
                    from.push(*origin);
                }
            }
        }
        found
    }

    /// Which part of the taste a series belongs to, if any.
    fn group(&self, i: usize) -> Option<usize> {
        let near = self.groups.iter().enumerate().map(|(g, group)| {
            let mut steps: Vec<f32> = self.steps(i, group).map(|(step, _)| step).collect();
            steps.sort_by(|a, b| b.total_cmp(a));
            steps.truncate(3);
            (g, steps.iter().sum::<f32>() / steps.len().max(1) as f32)
        });
        near.max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
            .filter(|(_, near)| *near >= ALIKE)
            .map(|(g, _)| g)
    }

    fn steps<'s>(&'s self, i: usize, group: &'s Group) -> impl Iterator<Item = (f32, f32)> + 's {
        let row = self.kin.row(i);
        let of = |m: &usize| Some((*row.get(*m)?, self.past[*m].weight));
        group.members.iter().filter_map(of)
    }

    /// How much it is like all of a group.
    pub fn near(&self, i: usize, group: &Group) -> f32 {
        let sum = self.steps(i, group).fold((0., 0.), |sum, (step, weight)| {
            (sum.0 + step * weight, sum.1 + weight)
        });
        sum.0 / f32::max(sum.1, 1e-6)
    }

    /// Whether it is anything like what the viewer watches: a shelf of new
    /// series is better short than full of what everybody is told of.
    pub fn fits(&self, i: usize) -> bool {
        self.likes < leaning::KNOWN
            || self.close(i) >= ALIKE / 2.
            || self.genres.leaning.fits(&self.index.show(i).genres) >= 0.5
    }

    /// Those found that may be suggested, the best first.
    pub fn best(&self, free: impl Fn(usize) -> bool) -> Vec<usize> {
        let some = self.found.keys().copied();
        let some = some.filter(|i| free(*i) && self.is_known(*i) && !self.is_bad(*i));
        let mut some: Vec<usize> = some.collect();
        some.sort_by(|a, b| self.value(*b).total_cmp(&self.value(*a)).then(a.cmp(b)));
        some
    }

    /// Of those the first that something of the history speaks for.
    pub fn speaking(&self, some: impl Iterator<Item = usize>, count: usize) -> Vec<Found> {
        // Told only of what is close enough for it.
        let close = some.filter(|i| self.close(*i) >= ALIKE);
        let told = close.take(2 * count).map(|i| self.tell(i));
        let told = told.filter(Found::speaks);
        told.take(count).collect()
    }

    /// The parts that come next of stories they liked, the best first.
    pub fn next_parts(&self, free: impl Fn(usize) -> bool) -> Vec<Found> {
        let next = self.next.keys().copied();
        let next = next.filter(|i| free(*i) && self.found.contains_key(i) && !self.is_bad(*i));
        let mut next: Vec<usize> = next.collect();
        next.sort_by(|a, b| self.value(*b).total_cmp(&self.value(*a)).then(a.cmp(b)));
        next.into_iter().map(|i| self.tell(i)).collect()
    }

    /// What it is worth on the first shelf, in steps between candidates.
    pub fn value(&self, i: usize) -> f32 {
        match self.worth.get(&i) {
            Some((first, _)) => *first,
            None => self.first(i, self.spurned(i)),
        }
    }

    fn first(&self, i: usize, spurned: f32) -> f32 {
        (self.value[i] - self.spread.1) / self.spread.0 + self.poor(i)
            - self.weights.genres * spurned
            - self.weights.foreign * self.foreign(i)
            + self.weights.finer * self.drawn(i)
            + if self.next.contains_key(&i) {
                self.weights.next
            } else {
                0.
            }
    }

    /// As with genres, a model knows better what else somebody may like, if it
    /// learned enough about what they liked.
    fn kinds_say(&self) -> f32 {
        if self.versed { 0.4 } else { 1. }
    }

    /// Whether the viewer watches any of its form: whoever watches contests
    /// and nothing that is made up goes for no comedy because "Taskmaster" is
    /// said to be one.
    pub fn is_usual_form(&self, i: usize) -> bool {
        let told = is_told(self.index.show(i));
        let mut liked = self.past.iter().filter(|p| p.weight > 0.);
        self.likes < 3
            || liked.any(|past| {
                past.at
                    .is_none_or(|at| is_told(self.index.show(at)) == told)
            })
    }

    /// How much it is of the finer kinds of what was liked, in steps.
    fn drawn(&self, i: usize) -> f32 {
        self.kinds_say() * self.genres.leaning.drawn(kinds_of(self.index.show(i)))
    }

    /// From 0 to 1, how little it is of the genres of the history.
    fn foreign(&self, i: usize) -> f32 {
        let fits = self.genres.leaning.fits(&self.index.show(i).genres);
        // A model knows better than genres do what else somebody may like.
        let known = if self.modelled { 0.2 } else { 1. };
        known * (1. - 2. * fits).max(0.)
    }

    /// How much it is of a kind that was disliked on the whole.
    fn spurned(&self, i: usize) -> f32 {
        let leaning = &self.genres.leaning;
        let subjects = match leaning.minds_subjects() {
            true => self.index.subjects(i),
            false => Vec::new(),
        };
        let show = self.index.show(i);
        leaning.against(show.key(), &show.genres, &subjects)
    }

    /// Whether it is of a kind that was disliked, and like nothing that was
    /// liked: a space series with monsters in it stays for whoever loves such.
    fn is_refused(&self, i: usize) -> bool {
        self.spurned(i) >= leaning::SPURNED && {
            let mut liked = self.past.iter().filter(|p| p.weight > 0.);
            !liked.any(|past| self.likeness(i, past) >= 1.)
        }
    }

    /// Nobody having rated it is no word against it.
    fn poor(&self, i: usize) -> f32 {
        let show = self.index.show(i);
        match show.rating {
            Some(_) => self.weights.poor * (standing(show) + 1.).min(0.),
            None => 0.,
        }
    }

    /// Whether the viewer watches series in its language.
    pub fn spoken(&self, i: usize) -> bool {
        self.spoken[usize::from(self.index.languages.of[i])]
    }

    /// Whether anyone has said anything of it: people rated it, the model
    /// learned from some who watch it, or TMDB lists it. Of the other old ones
    /// there are thousands, and only what they are about speaks for them.
    pub fn is_known(&self, i: usize) -> bool {
        let rated = self.index.show(i).rating.is_some();
        rated || self.model[i].is_some() || self.is_new(i) || self.place(i).is_some()
    }

    /// Whether most people think it bad, and enough of them said so.
    pub fn is_bad(&self, i: usize) -> bool {
        standing(self.index.show(i)) < BAD && self.index.show(i).rating.is_some()
    }

    /// Whether anyone vouches for it: some rated it and do not think it poor,
    /// people the model learned from watch it, or many look at it. Nobody
    /// having rated what is new, that must be much like what is watched, and
    /// in a language that is.
    pub fn vouched(&self, i: usize) -> bool {
        let show = self.index.show(i);
        match show.rating {
            Some(rating) => rating >= 6.3,
            None if self.model[i].is_some() => true,
            None if self.is_new(i) => {
                show.fame >= 80 && self.spoken(i) && {
                    let mut liked = self.past.iter().filter(|p| p.weight > 0.);
                    liked.any(|past| self.likeness(i, past) >= 1.)
                }
            }
            // Nothing is known of how good it is.
            None => self.place(i).is_some(),
        }
    }

    /// How alike a series and a title of the history are by what they are: 1
    /// is enough to say so.
    fn likeness(&self, i: usize, past: &Past) -> f32 {
        match past.at {
            Some(at) => self.index.alike(i, at),
            None => {
                let film = self.films.get(&past.history);
                film.map_or(0., |film| crate::likeness::told(film, self.index, i))
            }
        }
    }

    pub(super) fn kinds_of(&self, past: &Past) -> &'static [kinds::Kind] {
        match past.at {
            Some(at) => kinds_of(self.index.show(at)),
            None => kinds::of(self.history[past.history].key),
        }
    }

    fn genres_of(&self, past: &Past) -> &[String] {
        match past.at {
            Some(at) => &self.index.show(at).genres,
            None => self.films.get(&past.history).map_or(&[], |f| f.genres),
        }
    }

    /// How much it is like the few titles of the history nearest to it.
    fn close(&self, i: usize) -> f32 {
        let liked = self.kin.row(i).iter().zip(&self.past);
        let mut steps: Vec<f32> = liked
            .filter(|(_, past)| past.weight > 0.)
            .map(|(step, _)| *step)
            .collect();
        steps.sort_by(|a, b| b.total_cmp(a));
        steps.truncate(3);
        steps.iter().sum::<f32>().max(0.) / 3.
    }

    /// The same for the shelves beside it, which go further out: there it
    /// also matters whether anyone likes it and whether it is what the
    /// viewer watches at all.
    pub fn beside(&self, i: usize) -> f32 {
        if let Some((_, further)) = self.worth.get(&i) {
            return *further;
        }
        let spurned = self.spurned(i);
        self.further(i, self.first(i, spurned), spurned)
    }

    fn further(&self, i: usize, first: f32, spurned: f32) -> f32 {
        let w = &self.weights;
        let show = self.index.show(i);
        let known = 0.5 * (f32::from(show.fame) / 50. - 1.);
        // However much speaks for it, it must not be a bad one.
        first.min(MOST)
            + w.close * self.close(i)
            + w.worthy * (standing(show) + known)
            + w.usual * self.habit[i]
            + w.kind * self.genres.leaning.fits(&show.genres)
            - w.genres * spurned
    }

    /// How much more it is like what this viewer goes for than like what
    /// everybody looks at.
    fn own(&self, i: usize) -> f32 {
        match self.whole.is_empty() || !self.index.has_vector(i) {
            true => 0.,
            false => self.index.like(i, &self.whole) - self.index.like_most(i),
        }
    }

    /// How much of the history is of each genre, films too where it is known
    /// what they are.
    pub fn genres(&self) -> &Genres<'_> {
        &self.genres
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::tests::show;

    #[test]
    fn a_taste_fades_and_never_wholly() {
        let of = |days: f32| fresh(Some(days));
        assert!((of(0.) - 1.).abs() < 1e-6 && of(-3.) <= 1.);
        assert!((0.6..0.75).contains(&of(365.)) && (0.25..0.4).contains(&of(5. * 365.)));
        // Of what nobody knows the day of it is neither of today nor long ago.
        assert!((of(700.)..of(100.)).contains(&fresh(None)));
        assert!(these_months(Some(150.)) < 0.5 && these_months(None) < 0.5);
    }

    #[test]
    fn values_are_told_in_steps_among_what_may_be_suggested() {
        let mut values = [1., 2., 3., 1000.];
        level(&mut values, &[true, true, true, false]);
        assert!((values[0] + values[2]).abs() < 1e-5 && values[1].abs() < 1e-5);
        assert!((values[2] - 1.2247).abs() < 1e-3 && values[3] == 6.);
        // Where all are the same nothing is said.
        let mut same = [5.; 3];
        level(&mut same, &[true; 3]);
        assert_eq!(same, [0.; 3]);
    }

    #[test]
    fn a_line_through_enough_points_is_found() {
        let rows = (0..2000).map(|n| {
            let x = (n % 17) as f32 / 17.;
            ([1., x], 0.5 + 2. * x)
        });
        let [at_zero, slope] = fit(rows);
        assert!((at_zero - 0.5).abs() < 0.05 && (slope - 2.).abs() < 0.1);
    }

    #[test]
    fn a_rating_counts_for_as_much_as_people_look_at_it() {
        let of = |rating, fame| {
            standing(&Show {
                rating,
                fame,
                ..show(1, "Some", "2020-01-01", &["Drama"])
            })
        };
        assert!(of(Some(8.5), 95) > of(Some(8.5), 10));
        assert!(of(Some(4.), 95) < of(Some(4.), 10));
        // What nobody rated is taken for no better than it likely is.
        assert!(of(None, 50) < 0. && of(None, 50) > of(Some(4.), 95));
    }

    #[test]
    fn everything_is_compared_once_and_in_order() {
        let some = side_by_side(1003, |n| 2 * n);
        assert!(some.iter().enumerate().all(|(n, twice)| *twice == 2 * n));
        assert_eq!((some.len(), side_by_side(0, |n| n).len()), (1003, 0));
    }
}
