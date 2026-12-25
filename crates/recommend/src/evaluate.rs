//! How well suggestions do, measured on the shelves the app shows.
//!
//! People kept out of training are replayed: their history is cut, shelves
//! are made from the part before the cut, and what they went on to like is
//! looked for on them. See docs/recommendations.md.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Opinion, SERIES_TRIED, Watched};

use crate::Index;
use crate::blend::Origin;
use crate::leaning::{KNOWN, telling};
use crate::shelves::{Choice, Shelf};
use crate::story::{self, Progress, Turn};
use crate::subjects::KINDS;

pub const DAY_MS: i64 = 86_400_000;
/// A rating from which on a title was liked, and up to which it was not.
const LIKED: u8 = 7;
const NOT_LIKED: u8 = 5;

fn kind(letter: &str) -> TitleKind {
    match letter {
        "m" => TitleKind::Movie,
        _ => TitleKind::Series,
    }
}

/// One person's dated events, as `tools/recommender/histories.py` writes
/// them. A time of 0 is not known.
#[derive(Clone, Debug, Deserialize)]
pub struct Events {
    pub u: u64,
    pub split: String,
    /// Kind, TMDB number, season * 10,000 + episode, and when.
    plays: Vec<(String, u64, u32, i64)>,
    /// Kind, TMDB number, episode or -1, rating, and when.
    ratings: Vec<(String, u64, i64, u8, i64)>,
}

/// A title as far as the evaluator needs it.
#[derive(Clone, Debug, Deserialize)]
pub struct Title {
    kind: String,
    tmdb: u64,
    pub name: String,
    pub year: i32,
    pub genres: Vec<String>,
    /// People of the training data who watched it.
    pub people: f64,
    /// Of a film: what stands in for what TMDB's visitors rate it, and how
    /// many do.
    #[serde(default)]
    pub rating: Option<(f32, u32)>,
}

impl Title {
    pub fn key(&self) -> Key {
        (kind(&self.kind), self.tmdb)
    }
}

/// What stands in for one of TMDB's lists.
#[derive(Clone, Debug, Deserialize)]
pub struct List {
    of: Option<(String, u64)>,
    listed: Vec<(String, u64)>,
}

impl List {
    pub fn of(&self) -> Option<Key> {
        self.of.as_ref().map(|(k, id)| (kind(k), *id))
    }

    pub fn listed(&self) -> impl Iterator<Item = Key> + '_ {
        self.listed.iter().map(|(k, id)| (kind(k), *id))
    }
}

/// What is known of one title at some moment.
#[derive(Clone, Debug, Default)]
struct Seen {
    episodes: HashSet<u32>,
    played: Option<i64>,
    first: Option<i64>,
    rating: Option<(u8, i64)>,
    parts: Vec<u8>,
}

impl Seen {
    fn rating(&self) -> Option<f32> {
        match (self.rating, self.parts.len()) {
            (Some((r, _)), _) => Some(r.into()),
            (None, 0) => None,
            (None, n) => Some(self.parts.iter().map(|r| f32::from(*r)).sum::<f32>() / n as f32),
        }
    }

    fn liked(&self, kind: TitleKind) -> bool {
        match self.rating() {
            Some(rating) => rating.round() >= f32::from(LIKED),
            None => kind == TitleKind::Movie || self.episodes.len() as u32 >= SERIES_TRIED,
        }
    }

    fn disliked(&self) -> bool {
        self.rating()
            .is_some_and(|r| r.round() <= f32::from(NOT_LIKED))
    }

    fn watched(&self, key: Key, title: Option<&Title>) -> Watched {
        let name = title.map_or("", |t| t.name.as_str());
        let year = title.map(|t| t.year).filter(|y| *y > 0);
        let mut watched = Watched::new(key, name, year);
        watched.rating = self.rating();
        watched.finished = key.0 == TitleKind::Movie && self.played.is_some();
        if key.0 == TitleKind::Series {
            watched.episodes = self.episodes.len() as u32;
        }
        watched.last_ms = self.played.or(self.rating.map(|(_, at)| at));
        watched
    }
}

/// One thing asked of the suggestions: shelves for this history, now.
#[derive(Clone, Debug)]
pub struct Case {
    pub person: u64,
    pub history: Vec<Watched>,
    pub now_ms: i64,
    /// What the person went on to like, and to rate low.
    pub liked: Vec<Key>,
    pub disliked: Vec<Key>,
}

impl Events {
    /// Everything known at `cut`. An event without a time counts as old.
    fn known(&self, cut: i64) -> BTreeMap<(bool, u64), Seen> {
        let mut titles: BTreeMap<(bool, u64), Seen> = BTreeMap::new();
        for (k, id, episode, at) in &self.plays {
            if *at > cut {
                continue;
            }
            let seen = titles.entry((k == "s", *id)).or_default();
            seen.episodes.insert(*episode);
            seen.played = seen.played.max(Some(*at));
            seen.first = Some(seen.first.map_or(*at, |f| f.min(*at)));
        }
        for (k, id, episode, rating, at) in &self.ratings {
            if *at > cut || !(1..=10).contains(rating) {
                continue;
            }
            let seen = titles.entry((k == "s", *id)).or_default();
            seen.first = Some(seen.first.map_or(*at, |f| f.min(*at)));
            match episode {
                0.. => seen.parts.push(*rating),
                _ if seen.rating.is_none_or(|(_, last)| last <= *at) => {
                    seen.rating = Some((*rating, *at))
                }
                _ => {}
            }
        }
        titles
    }

    fn key((series, id): (bool, u64)) -> Key {
        match series {
            true => (TitleKind::Series, id),
            false => (TitleKind::Movie, id),
        }
    }

    /// The history before `cut`, and what of the `days` after it began then.
    pub fn at(&self, cut: i64, days: i64, titles: &HashMap<Key, &Title>) -> Option<Case> {
        let before = self.known(cut);
        let after = self.known(cut + days * DAY_MS);
        let fresh = |what: &dyn Fn(Key, &Seen) -> bool| -> Vec<Key> {
            let new = after.iter().filter(|(k, _)| !before.contains_key(k));
            new.map(|(k, seen)| (Self::key(*k), seen))
                .filter(|(k, seen)| what(*k, seen))
                .map(|(k, _)| k)
                .collect()
        };
        let case = Case {
            person: self.u,
            history: before
                .iter()
                .map(|(k, seen)| seen.watched(Self::key(*k), titles.get(&Self::key(*k)).copied()))
                .collect(),
            now_ms: cut,
            liked: fresh(&|k, seen| seen.liked(k.0)),
            disliked: fresh(&|_, seen| seen.disliked()),
        };
        (!case.history.is_empty() && !case.liked.is_empty()).then_some(case)
    }

    /// A made-up short history: `known` of the series judged, chosen by
    /// chance. All else this person did is hidden, and is what is looked for.
    pub fn short(
        &self,
        known: usize,
        dice: &mut Dice,
        titles: &HashMap<Key, &Title>,
    ) -> Option<Case> {
        let all = self.known(i64::MAX);
        let mut judged: Vec<(Key, &Seen)> = all
            .iter()
            .filter(|((series, _), seen)| {
                *series && (seen.liked(TitleKind::Series) || seen.disliked())
            })
            .map(|(k, seen)| (Self::key(*k), seen))
            .collect();
        if judged.len() < known + 3 {
            return None;
        }
        dice.shuffle(&mut judged);
        let (told, hidden) = judged.split_at(known);
        let now = all.values().filter_map(|s| s.played).max().unwrap_or(0);
        Some(self.case(told, hidden, now, titles))
    }

    /// The whole history without one in five of the series liked, or of the
    /// films, chosen by chance: for telling whether favorites are found again.
    pub fn without_some(
        &self,
        kind: TitleKind,
        dice: &mut Dice,
        titles: &HashMap<Key, &Title>,
    ) -> Option<Case> {
        let all = self.known(i64::MAX);
        let (mut liked, mut rest): (Vec<_>, Vec<_>) = all
            .iter()
            .map(|(k, seen)| (Self::key(*k), seen))
            .partition(|(k, seen)| k.0 == kind && seen.liked(k.0));
        if liked.len() < 5 {
            return None;
        }
        dice.shuffle(&mut liked);
        let hidden = liked.split_off(liked.len() - liked.len().div_ceil(5));
        rest.extend(liked);
        let now = all.values().filter_map(|s| s.played).max().unwrap_or(0);
        Some(self.case(&rest, &hidden, now, titles))
    }

    fn case(
        &self,
        told: &[(Key, &Seen)],
        hidden: &[(Key, &Seen)],
        now_ms: i64,
        titles: &HashMap<Key, &Title>,
    ) -> Case {
        let of = |what: &dyn Fn(Key, &Seen) -> bool| -> Vec<Key> {
            let some = hidden.iter().filter(|(k, seen)| what(*k, seen));
            some.map(|(k, _)| *k).collect()
        };
        Case {
            person: self.u,
            history: told
                .iter()
                .map(|(k, seen)| seen.watched(*k, titles.get(k).copied()))
                .collect(),
            now_ms,
            liked: of(&|k, seen| seen.liked(k.0)),
            disliked: of(&|_, seen| seen.disliked()),
        }
    }
}

/// Random numbers that are the same every time (SplitMix64).
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64, person: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ person.wrapping_mul(0xd6e8_feb8_6659_fd93))
    }

    pub fn roll(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.roll() % n.max(1) as u64) as usize
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

/// How one list did for one case, for the titles of one kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Score {
    /// How many titles were looked for, and how many of them could have been
    /// suggested at all.
    pub wanted: usize,
    pub pooled: usize,
    pub recall: [f64; 3],
    pub ndcg: f64,
    /// Titles rated low later among the first 20.
    pub disliked: usize,
}

/// The depths recall is measured at.
pub const DEPTHS: [usize; 3] = [10, 20, 50];

/// Score a list for the wanted titles. `pool` says what could have been on
/// it, before it was ranked and cut.
pub fn score(list: &[Key], pool: &HashSet<Key>, liked: &[Key], disliked: &[Key]) -> Score {
    let wanted: HashSet<Key> = liked.iter().copied().collect();
    let hits = |depth: usize| {
        list.iter()
            .take(depth)
            .filter(|k| wanted.contains(k))
            .count()
    };
    let gain = |place: usize| 1. / (place as f64 + 2.).log2();
    let best: f64 = (0..wanted.len().min(20)).map(gain).sum();
    let got: f64 = list
        .iter()
        .take(20)
        .enumerate()
        .filter(|(_, k)| wanted.contains(k))
        .map(|(place, _)| gain(place))
        .sum();
    let share = |n: usize| n as f64 / wanted.len().max(1) as f64;
    Score {
        wanted: wanted.len(),
        pooled: wanted.iter().filter(|k| pool.contains(k)).count(),
        recall: DEPTHS.map(|d| share(hits(d))),
        ndcg: if best > 0. { got / best } else { 0. },
        disliked: list
            .iter()
            .take(20)
            .filter(|k| disliked.contains(k))
            .count(),
    }
}

/// Cards of a shelf that are seen without going along it.
pub const SEEN: usize = 12;
/// A series rated lower is not one to put before somebody unasked, nor is one
/// that nobody rated and hardly anybody looks at.
const DOUBTFUL: f32 = 6.5;
const LOOKED_AT: u8 = 85;

/// What is on Home for whoever only looks: the first cards of every shelf.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// How many of the wanted titles are there, of all.
    pub found: f64,
    /// Per shelf, how many of its first cards are wanted ones, of all.
    pub shelves: Vec<(&'static str, f64)>,
    /// Series that are rated low, or that nothing is known in favour of.
    pub doubtful: f64,
    /// Series in a language that is not in the history.
    pub foreign: f64,
    /// Cards that name the title of the history named most often.
    pub named: f64,
    /// How much of what the history is, by genre, the cards are as well.
    pub balance: f64,
}

/// Look at the first cards of the shelves made for a history.
pub fn look(made: &[Shelf], history: &[Watched], wanted: &[Key], index: &Index) -> Look {
    let wanted: HashSet<Key> = wanted.iter().copied().collect();
    let first = |shelf: &'_ Shelf| shelf.choices.len().min(SEEN);
    let cards: Vec<_> = made.iter().flat_map(|s| &s.choices[..first(s)]).collect();
    let share = |n: usize, of: usize| n as f64 / of.max(1) as f64;
    let show = |key: Key| index.find(key).map(|at| index.show(at));
    let series: Vec<_> = cards.iter().filter_map(|c| show(c.key)).collect();
    let had: Vec<_> = history.iter().filter_map(|t| show(t.key)).collect();
    let spoken: HashSet<&str> = had.iter().map(|s| s.language.as_str()).collect();
    let genres = |of: &[&crate::Show]| -> HashMap<String, f64> {
        let mut shares: HashMap<String, f64> = HashMap::new();
        for show in of {
            for genre in &show.genres {
                *shares.entry(genre.clone()).or_default() += share(1, show.genres.len());
            }
        }
        let all: f64 = shares.values().sum();
        shares.values_mut().for_each(|s| *s /= all.max(1.));
        shares
    };
    let (own, shown) = (genres(&had), genres(&series));
    let mut named: HashMap<&str, usize> = HashMap::new();
    for name in cards.iter().flat_map(|c| c.why.named()) {
        *named.entry(name).or_default() += 1;
    }
    let doubtful = |s: &&&crate::Show| {
        s.rating
            .map_or(s.fame < LOOKED_AT, |rating| rating < DOUBTFUL)
    };
    Look {
        found: share(
            cards.iter().filter(|c| wanted.contains(&c.key)).count(),
            wanted.len(),
        ),
        shelves: made
            .iter()
            .map(|shelf| {
                let cards = &shelf.choices[..first(shelf)];
                let hits = cards.iter().filter(|c| wanted.contains(&c.key)).count();
                (shelf.id, share(hits, cards.len()))
            })
            .collect(),
        doubtful: share(series.iter().filter(doubtful).count(), series.len()),
        foreign: share(
            series
                .iter()
                .filter(|s| !spoken.contains(s.language.as_str()))
                .count(),
            series.len(),
        ),
        named: share(named.into_values().max().unwrap_or(0), cards.len()),
        balance: own
            .iter()
            .map(|(genre, share)| share.min(shown.get(genre).copied().unwrap_or(0.)))
            .sum(),
    }
}

/// What must not be on Home however well it does otherwise, counted over the
/// first cards of a shelf.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Faults {
    pub cards: usize,
    /// Later parts of a story the viewer has yet to begin or go on with.
    pub later: usize,
    /// Cards beside another part of their story, or another of their line.
    pub twice: usize,
    /// Rated under [`BAD`].
    pub bad: usize,
    /// Series that are not like each series the shelf is named after.
    pub unlike: usize,
    /// Of a kind the viewer dislikes: see [`minded`].
    pub minded: usize,
    /// More than once on this Home.
    pub again: usize,
    /// Watched already, and listed a second time under the same name.
    pub relisted: usize,
    /// Among the first [`SEEN`] of the first shelf: such that nothing of the
    /// history speaks for in particular, for whoever liked enough.
    pub bare: usize,
    /// The names of those with a fault, and which.
    pub names: BTreeMap<(&'static str, String), usize>,
}

const BAD: f32 = 6.;

impl Faults {
    pub fn add(&mut self, other: &Self) {
        self.cards += other.cards;
        self.later += other.later;
        self.twice += other.twice;
        self.bad += other.bad;
        self.unlike += other.unlike;
        self.minded += other.minded;
        self.again += other.again;
        self.relisted += other.relisted;
        self.bare += other.bare;
        for (one, times) in &other.names {
            *self.names.entry(one.clone()).or_default() += times;
        }
    }
}

/// The kinds a viewer dislikes: genres, and what titles are about, of which
/// two or more were thought bad and none good. It is a plainer rule than the
/// one the shelves are made by, so that it can find that one wrong.
fn minded<'a>(history: &[Watched], kinds: impl Fn(Key) -> Vec<&'a str>) -> HashSet<&'a str> {
    let mut had: HashMap<&str, (usize, usize)> = HashMap::new();
    for title in history {
        let bad = title.opinion == Some(Opinion::Disliked) || title.rating.is_some_and(|r| r <= 4.);
        let good = matches!(title.opinion, Some(Opinion::Liked | Opinion::Loved))
            || title.favorite
            || title.rating.is_some_and(|r| r >= 6.5);
        for kind in kinds(title.key) {
            let had = had.entry(kind).or_default();
            had.0 += usize::from(bad);
            had.1 += usize::from(good);
        }
    }
    let mut out = had
        .into_iter()
        .filter(|(_, (bad, good))| *bad >= 2 && *good == 0);
    out.by_ref().map(|(kind, _)| kind).collect()
}

/// Count the faults of each shelf. The index tells of series and `films` of
/// films, whatever the shelves were made from.
pub fn faults(
    made: &[Shelf],
    history: &[Watched],
    index: &Index,
    films: &HashMap<Key, Vec<String>>,
    rating: impl Fn(Key) -> Option<f32>,
) -> Vec<(&'static str, Faults)> {
    let progress = Progress::of(history, Some(index));
    let kinds = |key: Key| -> Vec<&str> {
        let at = index.find(key);
        let genres = match at {
            Some(at) => Some(&index.show(at).genres),
            None => films.get(&key),
        };
        let about = at.map_or_else(
            || crate::subjects::of(key).to_vec(),
            |at| index.subjects(at),
        );
        let about = about.into_iter().filter(|s| KINDS.contains(s));
        telling(genres.map_or(&[], |g| &g[..]))
            .chain(about)
            .collect()
    };
    let dislikes = minded(history, kinds);
    let mut seen: HashSet<Key> = HashSet::new();
    let of_shelf = |shelf: &Shelf| {
        let cards = &shelf.choices[..shelf.choices.len().min(SEEN)];
        let title = shelf.title.as_deref().unwrap_or_default();
        let title = title.strip_prefix("More Like ").unwrap_or_default();
        let after = |name: &str| {
            title == name
                || title.starts_with(&format!("{name} and "))
                || title.ends_with(&format!(" and {name}"))
        };
        let after = history.iter().filter(|t| after(&t.name));
        // By name, as two series can go by one.
        let mut leads: HashMap<&str, Vec<usize>> = HashMap::new();
        for title in after {
            let at = index.find(title.key).into_iter();
            at.for_each(|at| leads.entry(&title.name).or_default().push(at));
        }
        let mut names = BTreeMap::new();
        let mut count = |what: &'static str, such: &dyn Fn(&Choice) -> bool| {
            let some = cards.iter().filter(|c| such(c));
            some.map(|c| *names.entry((what, c.name.clone())).or_default() += 1)
                .count()
        };
        let faults = Faults {
            cards: cards.len(),
            later: count("later part", &|c| {
                progress.next(c.key, &c.name, c.year) != Turn::Now
            }),
            twice: count("two of one", &|c| {
                let name = story::Named::of(&c.name);
                let mut others = cards.iter().filter(|o| o.key != c.key);
                others.any(|o| {
                    story::is_shared(c.key, o.key) || name.same_line(&story::Named::of(&o.name))
                })
            }),
            bad: count("poor", &|c| rating(c.key).is_some_and(|r| r < BAD)),
            unlike: match leads.is_empty() || title.is_empty() {
                true => 0,
                false => count("unlike", &|c| {
                    let at = index.find(c.key);
                    let is_like = |at| move |own: &usize| index.alike(at, *own) >= 1.;
                    at.is_some_and(|at| leads.values().any(|own| !own.iter().any(is_like(at))))
                }),
            },
            minded: match dislikes.is_empty() {
                true => 0,
                false => count("disliked", &|c| {
                    kinds(c.key).iter().any(|kind| dislikes.contains(kind))
                }),
            },
            again: count("twice", &|c| seen.contains(&c.key)),
            relisted: count("watched already", &|c| {
                let show = index.find(c.key).map(|at| index.show(at));
                let told = show.is_some_and(crate::likeness::is_told);
                let same = |t: &Watched| t.key.0 == c.key.0 && t.key != c.key && t.name == c.name;
                c.key.0 == TitleKind::Series && !told && history.iter().any(same)
            }),
            bare: match shelf.id == crate::shelves::FOR_YOU && history.len() >= KNOWN {
                true => count("nothing speaks for it", &|c| {
                    let stray = c
                        .why
                        .detail
                        .as_ref()
                        .is_some_and(|d| d.from.contains(&Origin::Stray));
                    c.why.names.is_empty() && !stray
                }),
                false => 0,
            },
            names: BTreeMap::new(),
        };
        seen.extend(cards.iter().map(|c| c.key));
        (shelf.id, Faults { names, ..faults })
    };
    made.iter().map(of_shelf).collect()
}

/// A mean over people with the range 95 of 100 redraws of them fall in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Mean {
    pub mean: f64,
    pub low: f64,
    pub high: f64,
    pub people: usize,
}

/// The mean of each person's mean, so that one asked about more often does
/// not count for more.
pub fn mean(values: &[(u64, f64)]) -> Mean {
    let mut by: BTreeMap<u64, (f64, f64)> = BTreeMap::new();
    for (person, value) in values {
        let sum = by.entry(*person).or_default();
        *sum = (sum.0 + value, sum.1 + 1.);
    }
    let each: Vec<f64> = by.values().map(|(sum, n)| sum / n).collect();
    if each.is_empty() {
        return Mean::default();
    }
    let n = each.len() as f64;
    let mut dice = Dice::new(1, 1);
    let mut draws: Vec<f64> = (0..1000)
        .map(|_| {
            (0..each.len())
                .map(|_| each[dice.below(each.len())])
                .sum::<f64>()
                / n
        })
        .collect();
    draws.sort_by(f64::total_cmp);
    Mean {
        mean: each.iter().sum::<f64>() / n,
        low: draws[25],
        high: draws[974],
        people: each.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> Events {
        serde_json::from_str(
            r#"{"u":7,"split":"test",
                "plays":[["s",1,10001,100],["s",1,10002,200],["s",1,10003,300],
                         ["s",2,10001,500],["s",2,10002,600],["s",2,10003,700],["m",9,0,250]],
                "ratings":[["s",1,-1,8,400],["s",1,10001,3,350],["s",3,-1,2,650],["m",9,-1,9,900]]}"#,
        )
        .unwrap()
    }

    const DAY: i64 = DAY_MS;

    #[test]
    fn nothing_from_after_the_cut_is_in_the_history() {
        let case = person().at(300, 1, &HashMap::new()).unwrap();
        let keys: Vec<Key> = case.history.iter().map(|t| t.key).collect();
        assert_eq!(keys, [(TitleKind::Movie, 9), (TitleKind::Series, 1)]);
        let show = &case.history[1];
        assert_eq!((show.episodes, show.rating), (3, None), "rated later");
        assert_eq!(case.history[0].rating, None);
        assert_eq!(case.liked, [(TitleKind::Series, 2)]);
        assert_eq!(case.disliked, [(TitleKind::Series, 3)]);
        assert!(person().at(300 - 10 * DAY, 1, &HashMap::new()).is_none());
    }

    #[test]
    fn a_hidden_series_leaves_no_trace() {
        let mut person = person();
        for id in 20..30 {
            person.ratings.push(("s".into(), id, -1, 9, 100));
            person.ratings.push(("s".into(), id, 10_001, 9, 100));
        }
        for seed in 0..20 {
            let mut dice = Dice::new(seed, 7);
            for case in [
                person.short(3, &mut dice, &HashMap::new()).unwrap(),
                person
                    .without_some(TitleKind::Series, &mut dice, &HashMap::new())
                    .unwrap(),
            ] {
                let told: HashSet<Key> = case.history.iter().map(|t| t.key).collect();
                assert!(
                    case.liked
                        .iter()
                        .chain(&case.disliked)
                        .all(|k| !told.contains(k))
                );
                assert!(!case.liked.is_empty());
            }
        }
        // The same seed asks the same.
        let ask = || {
            person
                .short(3, &mut Dice::new(4, 7), &HashMap::new())
                .unwrap()
        };
        assert_eq!(ask().liked, ask().liked);
        assert!(
            person
                .short(12, &mut Dice::new(4, 7), &HashMap::new())
                .is_none()
        );
    }

    #[test]
    fn a_list_is_scored_by_what_it_finds_and_how_high() {
        let show = |id| (TitleKind::Series, id);
        let list: Vec<Key> = (1..=30).map(show).collect();
        let pool = list.iter().copied().collect();
        let first = score(&list, &pool, &[show(1)], &[show(2), show(25)]);
        assert_eq!((first.ndcg, first.recall), (1., [1., 1., 1.]));
        assert_eq!(first.disliked, 1);
        let late = score(&list, &pool, &[show(15), show(99)], &[]);
        assert_eq!((late.wanted, late.pooled), (2, 1));
        assert_eq!(late.recall, [0., 0.5, 0.5]);
        assert!(late.ndcg > 0. && late.ndcg < 0.2);
    }

    #[test]
    fn a_look_at_home_sees_the_first_of_every_shelf() {
        use crate::shelves::{Choice, FOR_YOU, LESSER_KNOWN, Why};
        use crate::{IndexAbout, Show};
        let show = |id, language: &str, genre: &str, rating, fame| Show {
            tmdb: Some(id),
            language: language.into(),
            genres: vec![genre.into()],
            rating,
            fame,
            ..Show::default()
        };
        let shows = [
            show(1, "en", "Crime", Some(8.), 99),
            show(2, "en", "Crime", Some(8.), 99),
            show(3, "en", "Comedy", Some(5.), 99),
            show(4, "ko", "Crime", None, 20),
        ];
        let packed = Index::pack(IndexAbout::default(), &shows, &vec![Vec::new(); 4]).unwrap();
        let index = Index::read(&packed).unwrap();
        let key = |id| (TitleKind::Series, id);
        let card = |id, name: &str| Choice {
            key: key(id),
            name: String::new(),
            year: None,
            why: Why {
                names: vec![name.into()],
                ..Why::default()
            },
        };
        let shelf = |id, choices| Shelf {
            id,
            title: None,
            choices,
        };
        let far = (100..).map(|id| card(id, "Other"));
        let made = [
            shelf(FOR_YOU, vec![card(2, "One"), card(3, "One")]),
            shelf(
                LESSER_KNOWN,
                std::iter::once(card(4, "One"))
                    .chain(far.take(SEEN - 1))
                    .chain([card(5, "One")])
                    .collect(),
            ),
        ];
        let history = [Watched::new(key(1), "One", None)];
        let seen = look(&made, &history, &[key(2), key(5)], &index);
        assert_eq!(seen.found, 0.5, "the last card is out of sight");
        assert_eq!(seen.shelves, [(FOR_YOU, 0.5), (LESSER_KNOWN, 0.)]);
        assert_eq!((seen.doubtful, seen.foreign), (2. / 3., 1. / 3.));
        assert_eq!(seen.named, 11. / 14.);
        assert_eq!(seen.balance, 2. / 3.);
        assert_eq!(look(&[], &[], &[], &index), Look::default());
    }

    #[test]
    fn a_person_counts_once_however_often_they_are_asked() {
        let of = mean(&[(1, 1.), (1, 1.), (1, 1.), (2, 0.)]);
        assert_eq!((of.mean, of.people), (0.5, 2));
        assert!(of.low <= of.mean && of.mean <= of.high);
        assert_eq!(mean(&[]).people, 0);
    }
}
