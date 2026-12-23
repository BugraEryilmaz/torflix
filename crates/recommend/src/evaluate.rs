//! How well suggestions do, measured on the shelves the app shows.
//!
//! People kept out of training are replayed: their history is cut, shelves
//! are made from the part before the cut, and what they went on to like is
//! looked for on them. See docs/recommendations.md.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{SERIES_TRIED, Watched};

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

    /// The whole history without one in five of the series liked, chosen by
    /// chance: for telling whether favorites are found again.
    pub fn without_some(&self, dice: &mut Dice, titles: &HashMap<Key, &Title>) -> Option<Case> {
        let all = self.known(i64::MAX);
        let (mut liked, mut rest): (Vec<_>, Vec<_>) = all
            .iter()
            .map(|(k, seen)| (Self::key(*k), seen))
            .partition(|(k, seen)| k.0 == TitleKind::Series && seen.liked(k.0));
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
        let of = |what: &dyn Fn(&Seen) -> bool| -> Vec<Key> {
            let some = hidden.iter().filter(|(_, seen)| what(seen));
            some.map(|(k, _)| *k).collect()
        };
        Case {
            person: self.u,
            history: told
                .iter()
                .map(|(k, seen)| seen.watched(*k, titles.get(k).copied()))
                .collect(),
            now_ms,
            liked: of(&|seen| seen.liked(TitleKind::Series)),
            disliked: of(&|seen| seen.disliked()),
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
                person.without_some(&mut dice, &HashMap::new()).unwrap(),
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
    fn a_person_counts_once_however_often_they_are_asked() {
        let of = mean(&[(1, 1.), (1, 1.), (1, 1.), (2, 0.)]);
        assert_eq!((of.mean, of.people), (0.5, 2));
        assert!(of.low <= of.mean && of.mean <= of.high);
        assert_eq!(mean(&[]).people, 0);
    }
}
