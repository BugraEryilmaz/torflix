//! Getting to know a viewer in a few minutes: which series to ask about
//! next. What is asked first is well known and varied. What follows depends
//! on the answers: someone who loved Dark may have loved its time travel, its
//! plotting or its mood, so series that have only one of them are asked about.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde::Deserialize;
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::Opinion;

/// A series to ask about. `tools/recommender/starter.py` writes them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Starter {
    pub tmdb: u64,
    pub imdb: Option<u32>,
    pub name: String,
    pub year: i32,
    /// Helps to recognise it.
    pub about: String,
    pub genres: Vec<String>,
    pub language: String,
    fame: u8,
    terms: Vec<String>,
}

impl Starter {
    pub fn key(&self) -> Key {
        (TitleKind::Series, self.tmdb)
    }

    /// What it is about and how it feels, in terms chosen by hand.
    pub fn terms(&self) -> &[String] {
        &self.terms
    }

    fn traits(&self) -> Vec<String> {
        let mut all = self.terms.clone();
        all.extend(self.genres.iter().map(|g| format!("genre:{g}")));
        all.push(format!("language:{}", self.language));
        all.push(format!("era:{}", self.year.div_euclid(10)));
        all
    }
}

static STARTERS: LazyLock<Vec<Starter>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("starter.json")).expect("the starters are valid")
});

pub fn starters() -> &'static [Starter] {
    &STARTERS
}

/// Answers after which suggestions have enough to go by.
pub const ENOUGH: usize = 25;

/// How surely one answer tells what it was about a series.
const NOISE: f64 = 0.6;
/// How much more a question is worth that takes a strong answer apart.
const APART: f64 = 1.5;
/// Answers looked back at for what is still unclear.
const LATEST: usize = 5;

/// What is known of a viewer so far: which traits their answers speak for,
/// and how sure that is.
struct Belief {
    /// Row by row, how unsure each trait is and how it hangs together with
    /// each other.
    unsure: Vec<Vec<f64>>,
}

impl Belief {
    fn new(traits: usize) -> Self {
        let row = |i| (0..traits).map(|j| if i == j { 1. } else { 0. }).collect();
        Self {
            unsure: (0..traits).map(row).collect(),
        }
    }

    fn times(&self, x: &[(usize, f64)]) -> Vec<f64> {
        let row = |row: &Vec<f64>| x.iter().map(|(i, v)| row[*i] * v).sum();
        self.unsure.iter().map(row).collect()
    }

    /// How much is still unclear of the traits in `x` together.
    fn unclear(&self, x: &[(usize, f64)]) -> f64 {
        let times = self.times(x);
        x.iter().map(|(i, v)| v * times[*i]).sum()
    }

    fn learn(&mut self, x: &[(usize, f64)]) {
        let times = self.times(x);
        let by = NOISE + x.iter().map(|(i, v)| v * times[*i]).sum::<f64>();
        for (row, a) in self.unsure.iter_mut().zip(&times) {
            for (cell, b) in row.iter_mut().zip(&times) {
                *cell -= a * b / by;
            }
        }
    }
}

/// The series to ask about next. `answered` are the viewer's judgments, the
/// oldest first, of these series or others; `apart` are not asked about, as
/// they are not seen or were passed over.
pub fn next(deck: &[Starter], answered: &[(Key, Opinion)], apart: &HashSet<Key>) -> Option<usize> {
    let mut places: HashMap<String, usize> = HashMap::new();
    let traits: Vec<Vec<(usize, f64)>> = deck
        .iter()
        .map(|s| {
            let own = s.traits();
            let by = 1. / (own.len() as f64).sqrt();
            own.into_iter()
                .map(|t| {
                    let next = places.len();
                    (*places.entry(t).or_insert(next), by)
                })
                .collect()
        })
        .collect();
    let at: HashMap<Key, usize> = deck.iter().enumerate().map(|(i, s)| (s.key(), i)).collect();
    let mut belief = Belief::new(places.len());
    let mut strong: Vec<usize> = Vec::new();
    let mut done: HashSet<usize> = apart.iter().filter_map(|k| at.get(k).copied()).collect();
    for (key, opinion) in answered {
        let Some(i) = at.get(key) else { continue };
        belief.learn(&traits[*i]);
        done.insert(*i);
        if matches!(opinion, Opinion::Loved | Opinion::Disliked) {
            strong.push(*i);
        }
    }
    // How likely the viewer has seen it: better the better known it is, and
    // the more they saw of its language.
    let passed = |i: usize| {
        let same = |j: &usize| deck[*j].language == deck[i].language;
        let unseen = apart.iter().filter_map(|k| at.get(k)).filter(|j| same(j));
        let seen = answered
            .iter()
            .filter_map(|(k, _)| at.get(k))
            .filter(|j| same(j));
        let (unseen, seen) = (unseen.count() as f64, seen.count() as f64);
        (seen + 2.) / (seen + unseen + 2.)
    };
    let worth = |i: usize| {
        let known = f64::from(deck[i].fame) / 100.;
        let first = (1. + belief.unclear(&traits[i]) / NOISE).ln();
        // What a series shares with one that was loved or disliked is worth
        // asking about while it is unclear which part of that one it was.
        // One that shares all of it, or nothing, tells nothing of that.
        let apart = strong.iter().rev().take(LATEST).map(|s| {
            let own: HashSet<usize> = traits[*s].iter().map(|(t, _)| *t).collect();
            let both: Vec<_> = traits[i]
                .iter()
                .filter(|(t, _)| own.contains(t))
                .copied()
                .collect();
            belief.unclear(&both)
        });
        known * passed(i) * (first + APART * apart.fold(0., f64::max))
    };
    (0..deck.len())
        .filter(|i| !done.contains(i))
        .map(|i| (i, worth(i)))
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits;

    fn named(name: &str) -> usize {
        starters().iter().position(|s| s.name == name).unwrap()
    }

    #[test]
    fn the_starters_are_varied_and_use_known_terms() {
        let all = starters();
        let keys: HashSet<Key> = all.iter().map(Starter::key).collect();
        assert_eq!(keys.len(), all.len(), "each once");
        assert!(all.len() >= 100);
        for starter in all {
            for term in &starter.terms {
                assert!(traits::find(term).is_some(), "{}: {term}", starter.name);
            }
        }
        let languages: HashSet<&str> = all.iter().map(|s| s.language.as_str()).collect();
        let decades: HashSet<i32> = all.iter().map(|s| s.year / 10).collect();
        assert!(languages.len() >= 8 && decades.len() >= 5);
    }

    #[test]
    fn the_first_questions_differ_from_one_another() {
        let deck = starters();
        let mut answered = Vec::new();
        for _ in 0..12 {
            let i = next(deck, &answered, &HashSet::new()).unwrap();
            assert!(!answered.iter().any(|(k, _)| *k == deck[i].key()));
            answered.push((deck[i].key(), Opinion::Neutral));
        }
        let at = |key: &Key| deck.iter().find(|s| s.key() == *key).unwrap();
        let genres: HashSet<&str> = answered
            .iter()
            .flat_map(|(k, _)| at(k).genres.iter().map(String::as_str))
            .collect();
        assert!(genres.len() >= 8, "{genres:?}");
        let decades: HashSet<i32> = answered.iter().map(|(k, _)| at(k).year / 10).collect();
        assert!(decades.len() >= 3, "{decades:?}");
    }

    #[test]
    fn a_loved_series_is_taken_apart() {
        let deck = starters();
        let dark = named("Dark");
        let loved = [(deck[dark].key(), Opinion::Loved)];
        let own: HashSet<&String> = deck[dark].terms.iter().collect();
        let shares = |i: usize| deck[i].terms.iter().filter(|t| own.contains(t)).count();
        let mut apart = HashSet::new();
        let mut asked = Vec::new();
        for _ in 0..4 {
            let i = next(deck, &loved, &apart).unwrap();
            apart.insert(deck[i].key());
            asked.push(i);
        }
        // Each has something of it and none has all of it.
        let telling = asked
            .iter()
            .filter(|i| (1..own.len()).contains(&shares(**i)));
        let names: Vec<&str> = asked.iter().map(|i| deck[*i].name.as_str()).collect();
        assert!(telling.count() >= 3, "{names:?}");
        let parts: HashSet<&String> = asked
            .iter()
            .flat_map(|i| deck[*i].terms.iter().filter(|t| own.contains(t)))
            .collect();
        assert!(parts.len() >= 2, "different parts of it: {parts:?}");
    }

    #[test]
    fn languages_the_viewer_never_saw_are_left_alone_after_a_while() {
        let deck = starters();
        let mut apart = HashSet::new();
        let mut answered = Vec::new();
        let mut foreign = 0;
        for _ in 0..30 {
            let i = next(deck, &answered, &apart).unwrap();
            if deck[i].language == "en" {
                answered.push((deck[i].key(), Opinion::Liked));
            } else {
                foreign += 1;
                apart.insert(deck[i].key());
            }
        }
        assert!((1..=12).contains(&foreign), "{foreign}");
        let all: HashSet<Key> = deck.iter().map(Starter::key).collect();
        assert_eq!(next(deck, &[], &all), None);
    }
}
