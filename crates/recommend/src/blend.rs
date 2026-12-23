//! Series for a history, from everything there is to tell by: what people
//! with a like history watched, where the model knows; what a series is
//! about; and who made it, when and where. Each finds candidates by itself,
//! so a series no one has heard of can come forward by what it is alone.
//!
//! All of the history counts. It is drawn together into interests only to
//! compare it with tens of thousands of series at once.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::date_ms;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Part, Watched, weigh};

use crate::Described;
use crate::index::{Index, Show, Told};
use crate::model::{Model, unit};
use crate::suggest::Reading;
use crate::traits;

/// How much each thing counts. The values are what did best on people kept
/// for choosing them; see docs/recommendations.md for how they were chosen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Weights {
    /// The model's opinion of the series it knows.
    pub model: f32,
    /// Being about what a whole interest is about.
    pub about: f32,
    /// The same for what was watched lately.
    pub lately: f32,
    /// Makers, cast, genres, terms, language, country and time.
    pub facts: f32,
    /// Being high on the lists of titles related to the history, for whoever
    /// has no model. Not being listed costs nothing.
    pub listed: f32,
    /// How well it is liked, and how much it is looked at.
    pub liked: f32,
    pub fame: f32,
    /// Being about what was disliked.
    pub against: f32,
    /// How much of the opinion the model would likely have is believed for a
    /// series it does not know. At 1 not being known costs nothing.
    pub guess: f32,
    /// Being like a series already on the shelf.
    pub alike: f32,
    /// Having been shown for a day without being opened.
    pub shown: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            model: 1.,
            about: 0.1,
            lately: 0.1,
            facts: 0.03,
            listed: 4.,
            liked: 0.02,
            fame: 0.03,
            against: 0.1,
            guess: 1.,
            alike: 0.17,
            shown: 0.03,
        }
    }
}

/// How many things speak for a series.
pub const PARTS: usize = 8;

/// Forms of series suggested unless the history says otherwise.
const FORMS: &[&str] = &["Scripted", "Animation", "Documentary", "Reality"];
/// Best of each kind of candidate looked at.
const EACH: usize = 200;
const POOL: usize = 300;
/// Interests a history is drawn together into, at most.
const INTERESTS: usize = 8;
/// How alike two series of one interest are at least.
const CLOSE: f32 = 0.22;
/// What a series left after its pilot says against others like it, next to
/// one the viewer said they dislike.
const LEFT: f32 = 0.4;
/// Days within which a series is new.
const NEW_DAYS: i64 = 400;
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

/// A series of the index with what speaks for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub at: usize,
    pub value: f32,
    /// Places in the history, the strongest first, with a shared trait each.
    pub because: Vec<(usize, Option<String>)>,
    pub speak: usize,
    pub detail: Detail,
}

/// Several titles of the history that are about the same.
#[derive(Clone, Debug)]
pub struct Interest {
    centre: Vec<f32>,
    weight: f32,
    /// Places in the history, the most telling first.
    pub members: Vec<usize>,
}

/// One series of the history the index knows.
struct Liked {
    /// Its place in the history, and in the index.
    history: usize,
    at: usize,
    weight: f32,
    vector: Vec<f32>,
}

pub struct Blend<'a> {
    /// Whether there is a model, which may know none of this.
    modelled: bool,
    index: &'a Index,
    history: &'a [Watched],
    weights: Weights,
    /// Whether each series may be suggested at all.
    open: Vec<bool>,
    liked: Vec<Liked>,
    pub interests: Vec<Interest>,
    /// Per series: what speaks for it, before weights.
    model: Vec<Option<f32>>,
    about: Vec<f32>,
    lately: Vec<f32>,
    facts: Vec<f32>,
    /// Its place on the lists, if it is there.
    listed: Vec<Option<usize>>,
    against: Vec<f32>,
    guess: Vec<f32>,
    value: Vec<f32>,
    now_day: i64,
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
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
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

/// How well a series is liked, for how many say so. Around 0.
fn standing(show: &Show) -> f32 {
    let Some(rating) = show.rating else { return 0. };
    let sure = 0.3 + 0.7 * f32::from(show.fame) / 100.;
    ((rating - 7.2) * sure).clamp(-2., 2.)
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
        let parts: Vec<Part> = ask
            .history
            .iter()
            .map(|t| Part {
                verdict: t.verdict(ask.now_ms),
                age_days: t.age_days(ask.now_ms),
            })
            .collect();
        let says = weigh(&parts);
        let place = |title: &Watched| {
            index.find(title.key).or_else(|| {
                let same = index.named(&title.name, Some(title.year?));
                (title.key.0 == TitleKind::Series && same.len() == 1).then(|| same[0])
            })
        };
        let places: Vec<Option<usize>> = ask.history.iter().map(place).collect();

        // What each title says, from liked a lot to disliked. A few minutes
        // of a pilot say little; a rating says it all.
        let (mut liked, mut disliked) = (Vec::new(), Vec::new());
        let mut wants = index.features().empty();
        let mut lately = vec![0f32; index.about().dims];
        for (i, (title, says)) in ask.history.iter().zip(&says).enumerate() {
            let mut base = says.watched * title.depth() + says.away;
            if base < 0. && !title.told() {
                base *= LEFT;
            }
            if base == 0. {
                continue;
            }
            let Some(at) = places[i] else {
                // A film, or a series no index has: its genres still tell.
                if let Some(told) = ask.told.get(&title.key) {
                    let kind = if title.key.0 == TitleKind::Series {
                        1.
                    } else {
                        0.35
                    };
                    index.features().want_told(told, base * kind, &mut wants);
                }
                continue;
            };
            index.features().want(at, base, &mut wants);
            let vector = index.vector(at);
            if base < 0. {
                disliked.push((at, -base, vector));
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
                history: i,
                at,
                weight: base,
                vector,
            });
        }
        // Chosen genres stand in until there is a history, then fade.
        let faint = 3. / (3. + liked.len() as f32);
        let chosen = Described {
            genres: ask.genres.to_vec(),
            ..Described::default()
        };
        index.features().want_told(&chosen, faint, &mut wants);

        let forms: HashSet<&str> = liked.iter().map(|l| shows[l.at].form.as_str()).collect();
        let own: HashSet<usize> = places.iter().copied().flatten().collect();
        let open: Vec<bool> = shows
            .iter()
            .enumerate()
            .map(|(i, show)| {
                let form = show.form.as_str();
                (FORMS.contains(&form) || forms.contains(form))
                    && !own.contains(&i)
                    && show.key().is_none_or(|k| !ask.exclude.contains(&k))
                    && show
                        .premiered
                        .as_deref()
                        .and_then(date_ms)
                        .is_some_and(|d| d <= ask.now_ms)
            })
            .collect();

        let interests = interests(&liked);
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
        let any = |x: &[f32]| x.iter().any(|v| *v != 0.);
        let (has_all, has_lately) = (any(&all), any(&lately));
        let n = shows.len();
        let mut about = vec![0f32; n];
        let mut now = vec![0f32; n];
        let mut against = vec![0f32; n];
        for i in (0..n).filter(|i| open[*i] && index.has_vector(*i)) {
            if has_all {
                // The nearest interest, a small one a little less, and the
                // history as a whole.
                let near = interests
                    .iter()
                    .map(|c| index.like(i, &c.centre) * (0.7 + 0.3 * (c.weight / most).sqrt()))
                    .fold(0f32, f32::max);
                about[i] = near + 0.5 * index.like(i, &all);
            }
            if has_lately {
                now[i] = index.like(i, &lately);
            }
            against[i] = disliked
                .iter()
                .map(|(_, weight, v)| weight.min(1.5) * (index.like(i, v) - 0.3).max(0.))
                .fold(0., f32::max);
        }
        let mut facts: Vec<f32> = (0..n)
            .map(|i| {
                if open[i] {
                    index.features().score(i, &wants)
                } else {
                    0.
                }
            })
            .collect();
        level(&mut about, &open);
        level(&mut now, &open);
        level(&mut facts, &open);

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
            history: ask.history,
            weights: weights.clone(),
            open,
            liked,
            interests,
            model,
            about,
            lately: now,
            facts,
            listed,
            against,
            guess,
            value: Vec::new(),
            now_day,
        };
        blend.value = (0..n)
            .map(|i| {
                if !blend.open[i] {
                    return f32::NEG_INFINITY;
                }
                let days = shows[i].key().and_then(|k| ask.shown.get(&k)).copied();
                let shown = days.unwrap_or(0).min(SHOWN_DAYS) as f32;
                blend.parts(i).iter().map(|(_, v)| v).sum::<f32>() - weights.shown * shown
            })
            .collect();
        blend
    }

    /// Series of the history that are liked and in the index.
    pub fn known(&self) -> usize {
        self.liked.len()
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
            (
                "listed",
                self.listed[i].map_or(0., |p| w.listed / (1. + p as f32 / 20.)),
            ),
            ("liked", w.liked * standing(show)),
            ("fame", w.fame * (f32::from(show.fame) / 50. - 1.)),
            ("against", -w.against * self.against[i] * 5.),
        ]
    }

    /// Days since it came out.
    fn age(&self, i: usize) -> i64 {
        let day = self.index.show(i).premiered.as_deref().and_then(date_ms);
        day.map_or(i64::MAX, |ms| self.now_day - ms.div_euclid(86_400_000))
    }

    pub fn is_new(&self, i: usize) -> bool {
        self.age(i) <= NEW_DAYS
    }

    /// Little known: neither much looked at, nor among the most watched of
    /// the people the model learned from.
    pub fn is_niche(&self, i: usize, known: Option<&HashSet<Key>>) -> bool {
        let show = self.index.show(i);
        let watched = known.is_some_and(|k| show.key().is_some_and(|key| k.contains(&key)));
        show.fame < 85 && !watched
    }

    /// The best by each way of finding, together.
    pub fn candidates(&self) -> HashMap<usize, Vec<Origin>> {
        let mut found: HashMap<usize, Vec<Origin>> = HashMap::new();
        let shows = self.index.shows();
        let mut add = |origin: Origin, value: &dyn Fn(usize) -> Option<f32>| {
            let some = (0..shows.len()).filter(|i| self.open[*i]);
            let mut best: Vec<(usize, f32)> = some.filter_map(|i| Some((i, value(i)?))).collect();
            if best.len() > EACH {
                best.select_nth_unstable_by(EACH, |a, b| b.1.total_cmp(&a.1));
                best.truncate(EACH);
            }
            for (i, _) in best {
                let from = found.entry(i).or_default();
                if !from.contains(&origin) {
                    from.push(origin);
                }
            }
        };
        add(Origin::Model, &|i| self.model[i]);
        if !self.liked.is_empty() {
            add(Origin::About, &|i| {
                self.index.has_vector(i).then(|| self.about[i])
            });
        }
        add(Origin::Facts, &|i| Some(self.facts[i]));
        add(Origin::Listed, &|i| Some(-(self.listed[i]? as f32)));
        add(Origin::New, &|i| self.is_new(i).then(|| self.value[i]));
        add(Origin::Niche, &|i| {
            let show = &shows[i];
            (show.fame < 70 && show.rating.is_some_and(|r| r >= 7.)).then(|| self.value[i])
        });
        add(Origin::Popular, &|i| {
            Some(f32::from(shows[i].fame) / 50. + standing(&shows[i]))
        });
        found
    }

    /// How alike two series are, to keep a shelf from being all the same.
    fn alike(&self, a: usize, b: usize, directions: &HashMap<usize, Vec<f32>>) -> f32 {
        let facts = self.index.features().alike(a, b);
        match directions.get(&a) {
            Some(x) if self.index.has_vector(b) => 0.6 * self.index.like(b, x) + 0.4 * facts,
            _ => facts,
        }
    }

    /// The best of some candidates by `value`, each a step down for being
    /// like one already taken.
    pub fn choose(
        &self,
        from: &HashMap<usize, Vec<Origin>>,
        count: usize,
        value: impl Fn(usize) -> Option<f32>,
    ) -> Vec<Found> {
        let some = from.keys().filter_map(|i| Some((*i, value(*i)?)));
        let mut pool: Vec<(usize, f32, f32)> = some.map(|(i, v)| (i, v, 0.)).collect();
        pool.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        pool.truncate(POOL.max(2 * count));
        let mut directions: HashMap<usize, Vec<f32>> = HashMap::new();
        let mut out = Vec::new();
        while out.len() < count && !pool.is_empty() {
            let worth = |p: &(usize, f32, f32)| p.1 - self.weights.alike * p.2;
            let best = (0..pool.len())
                .max_by(|a, b| worth(&pool[*a]).total_cmp(&worth(&pool[*b])).then(b.cmp(a)))
                .expect("the pool is not empty");
            let (at, value, _) = pool.remove(best);
            if self.index.has_vector(at) {
                directions.insert(at, self.index.vector(at));
            }
            for other in &mut pool {
                other.2 = other.2.max(self.alike(at, other.0, &directions));
            }
            out.push(self.found(at, value, from.get(&at).cloned().unwrap_or_default()));
        }
        out
    }

    pub fn value(&self, i: usize) -> f32 {
        self.value[i]
    }

    /// How much it is like one interest.
    pub fn near(&self, i: usize, interest: &Interest) -> f32 {
        self.index.like(i, &interest.centre)
    }

    /// How far it is from everything watched, for those well liked.
    pub fn different(&self, i: usize) -> Option<f32> {
        let show = self.index.show(i);
        let good = show.rating.is_some_and(|r| r >= 7.5) && show.fame >= 25;
        (good && self.about[i] < 0.7 && self.facts[i] < 1.).then(|| {
            let model = self.model[i].unwrap_or(self.guess[i]);
            standing(show) + 0.5 * model + f32::from(show.fame) / 100. - 0.4 * self.about[i].max(0.)
        })
    }

    fn found(&self, at: usize, value: f32, from: Vec<Origin>) -> Found {
        let show = self.index.show(at);
        let features = self.index.features();
        let mut says: Vec<(f32, &Liked)> = self
            .liked
            .iter()
            .map(|l| {
                let about = (self.index.like(at, &l.vector) - 0.15).max(0.);
                let facts = (features.alike(at, l.at) - 0.1).max(0.);
                (l.weight.min(2.) * (about + 0.7 * facts), l)
            })
            .filter(|(s, _)| *s > 0.03)
            .collect();
        says.sort_by(|a, b| b.0.total_cmp(&a.0));
        let total: f32 = says.iter().map(|(s, _)| s).sum();
        let speak = says.iter().filter(|(s, _)| *s > total / 100.).count();
        let mut used: Vec<&str> = Vec::new();
        let because = says
            .iter()
            .filter(|(_, l)| !self.name(l).is_empty())
            .take(3)
            .map(|(_, l)| {
                let shared = shared(show, self.index.show(l.at), &used);
                used.extend(shared);
                (l.history, shared.map(str::to_owned))
            })
            .collect();
        let mut missing = Vec::new();
        let mut lacks = |is: bool, what: &str| {
            if is {
                missing.push(what.to_owned());
            }
        };
        lacks(
            self.modelled && self.model[at].is_none(),
            "the model does not know it",
        );
        lacks(!self.index.has_vector(at), "no description to compare");
        lacks(show.told != Told::Researched, "not researched");
        lacks(show.creators.is_empty(), "makers unknown");
        lacks(show.rating.is_none(), "no rating");
        Found {
            at,
            value,
            because,
            speak,
            detail: Detail {
                from,
                parts: self.parts(at).map(|(n, v)| (n.to_owned(), v)).into(),
                missing,
            },
        }
    }

    fn name(&self, liked: &Liked) -> &str {
        match self.history[liked.history].name.as_str() {
            // What another device sent has no name of its own here.
            "" => &self.index.show(liked.at).name,
            name => name,
        }
    }

    /// The name of a title of the history.
    pub fn name_of(&self, history: usize) -> String {
        let liked = self.liked.iter().find(|l| l.history == history);
        liked.map_or(String::new(), |l| self.name(l).to_owned())
    }
}

/// A trait two series share that is well enough known to be said. A few
/// subjects can be read off a synopsis; all else takes research.
fn shared(a: &Show, b: &Show, used: &[&str]) -> Option<&'static str> {
    a.traits.iter().find_map(|term| {
        let term = &traits::TERMS[traits::find(term)?];
        let plain = traits::plain(term.id);
        let sure = a.told == Told::Researched && b.told == Told::Researched;
        let both = b.traits.iter().any(|t| t == term.id);
        (both && (plain || sure) && !used.contains(&term.said)).then_some(term.said)
    })
}

/// Draw liked series together where they are about the same. A history of a
/// few stays as it is: each is an interest of its own.
fn interests(liked: &[Liked]) -> Vec<Interest> {
    let mut order: Vec<&Liked> = liked
        .iter()
        .filter(|l| l.vector.iter().any(|v| *v != 0.))
        .collect();
    order.sort_by(|a, b| {
        b.weight
            .total_cmp(&a.weight)
            .then(a.history.cmp(&b.history))
    });
    let nearest = |centres: &[Vec<f32>], v: &[f32]| {
        let all = centres.iter().map(|c| dot(c, v)).enumerate();
        all.max_by(|a, b| a.1.total_cmp(&b.1))
    };
    let mut centres: Vec<Vec<f32>> = Vec::new();
    for l in &order {
        match nearest(&centres, &l.vector) {
            Some((_, near)) if near >= CLOSE || centres.len() == INTERESTS => {}
            _ => centres.push(l.vector.clone()),
        }
    }
    let mut members: Vec<Vec<&Liked>> = Vec::new();
    for _ in 0..4 {
        members = vec![Vec::new(); centres.len()];
        for l in &order {
            if let Some((c, _)) = nearest(&centres, &l.vector) {
                members[c].push(l);
            }
        }
        for (centre, members) in centres.iter_mut().zip(&members) {
            if members.is_empty() {
                continue;
            }
            let mut sum = vec![0f32; centre.len()];
            for l in members {
                sum.iter_mut()
                    .zip(&l.vector)
                    .for_each(|(s, v)| *s += l.weight * v);
            }
            *centre = unit(sum);
        }
    }
    let mut found: Vec<Interest> = centres
        .into_iter()
        .zip(members)
        .filter(|(_, m)| !m.is_empty())
        .map(|(centre, mut members)| {
            members.sort_by(|a, b| {
                let telling = |l: &Liked| l.weight * dot(&centre, &l.vector);
                telling(b).total_cmp(&telling(a))
            });
            Interest {
                weight: members.iter().map(|l| l.weight).sum(),
                members: members.iter().map(|l| l.history).collect(),
                centre,
            }
        })
        .collect();
    found.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    found
}
