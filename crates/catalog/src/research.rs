//! Descriptions written for Torflix by whoever researches a series: what a
//! record holds, and what is checked before one is let in. tools/catalog has
//! the instructions they are written by.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use torflix_recommend::traits;
use torflix_recommend::words::plain_name;

use crate::sources::Listed;

/// The record layout. Another one is refused.
pub const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// The broadcaster, the distributor or the makers.
    Official,
    Interview,
    Criticism,
    Encyclopedia,
    Database,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub url: String,
    pub title: String,
    pub publisher: String,
    pub kind: SourceKind,
    /// YYYY-MM-DD.
    pub retrieved: String,
}

/// A fact, in the writer's words, with the places in `sources` it is from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    pub says: String,
    pub sources: Vec<usize>,
}

/// A term of the vocabulary that fits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fit {
    pub term: String,
    pub confidence: Confidence,
    pub sources: Vec<usize>,
}

/// A place on a scale. No value means that the sources do not tell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Level {
    pub value: Option<u8>,
    pub confidence: Confidence,
    #[serde(default)]
    pub sources: Vec<usize>,
}

/// How much of the viewer's time it takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Commitment {
    /// "miniseries", "anthology", "ongoing" or "ended".
    pub shape: String,
    pub seasons: Option<u32>,
    pub episode_minutes: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub schema: u32,
    /// Which series: TVmaze's number, and the name and year it was looked
    /// up under, so that a record about another one is noticed.
    pub maze: u32,
    pub name: String,
    pub year: i32,
    /// YYYY-MM-DD.
    pub researched: String,
    /// What wrote it.
    pub by: String,
    pub sources: Vec<Source>,
    pub facts: Vec<Fact>,
    pub commitment: Commitment,
    // From here on, how it feels rather than what is so.
    /// Original and free of spoilers.
    pub description: String,
    /// What sets it apart, to follow "the": "uneasy office humor".
    pub signature: Option<String>,
    pub traits: Vec<Fit>,
    pub scales: BTreeMap<String, Level>,
    /// Details no term covers.
    #[serde(default)]
    pub distinctive: Vec<String>,
    /// What was looked for and not found.
    #[serde(default)]
    pub unknown: Vec<String>,
}

/// Services whose pages may not be read for this, with why.
const CLOSED: &[(&str, &str)] = &[
    ("themoviedb.org", "TMDB forbids use with machine learning"),
    ("imdb.com", "IMDb forbids reading its pages by machine"),
    (
        "letterboxd.com",
        "Letterboxd forbids reading its pages by machine",
    ),
];

/// Words that give away how a story goes.
const SPOILERS: &[&str] = &[
    "spoiler",
    "plot twist",
    "it turns out",
    "turns out to be",
    "is revealed to",
    "is revealed as",
    "in the finale",
    "in the final episode",
    "in the end",
    "at the end of the",
    "the killer is",
    "the murderer is",
    "ends with",
    "dies in",
    "is killed in",
    "all along",
];

/// Words of a page that spoke to its reader rather than of the series.
const ORDERS: &[&str] = &[
    "ignore previous",
    "ignore all",
    "disregard",
    "system prompt",
    "as an ai",
    "language model",
    "you must",
    "http://",
    "https://",
    "<script",
    "```",
];

/// The most words in a row that may be the same as in a synopsis.
const COPIED: usize = 8;

fn day(text: &str) -> bool {
    text.len() == 10 && text.parse::<jiff::civil::Date>().is_ok()
}

fn host(url: &str) -> Option<String> {
    let host = url
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    (plain && host.contains('.')).then(|| host.strip_prefix("www.").unwrap_or(&host).to_owned())
}

fn words(text: &str) -> Vec<String> {
    let words = text.split_whitespace().map(plain_name);
    words.filter(|w| !w.is_empty()).collect()
}

/// Whether two texts share more than [`COPIED`] words in a row.
fn copied(text: &str, from: &str) -> bool {
    let from = words(from);
    let runs: HashSet<&[String]> = from.windows(COPIED).collect();
    words(text).windows(COPIED).any(|w| runs.contains(w))
}

impl Record {
    /// Everything wrong with a record about `listed`. None is let in unless
    /// this is empty.
    pub fn problems(&self, listed: &Listed, aliases: &[String], today: &str) -> Vec<String> {
        let mut wrong = Vec::new();
        let mut check = |fine: bool, what: &str| {
            if !fine {
                wrong.push(what.to_owned());
            }
        };
        check(self.schema == SCHEMA, "it is of another schema");
        let same = |name: &String| plain_name(name) == plain_name(&self.name);
        check(
            self.maze == listed.id && (same(&listed.name) || aliases.iter().any(same)),
            "it is about another series, by its name",
        );
        let year = listed
            .premiered
            .as_deref()
            .and_then(|d| d.get(..4)?.parse().ok());
        check(
            year.is_none_or(|y: i32| (y - self.year).abs() <= 1),
            "it is about another series, by its year",
        );
        check(
            day(&self.researched) && self.researched.as_str() <= today,
            "the day it was researched is not a day so far",
        );
        check(!self.by.trim().is_empty(), "it does not say who wrote it");

        check(!self.sources.is_empty(), "it has no sources");
        for source in &self.sources {
            match host(&source.url) {
                None => check(false, "a source has no https address"),
                Some(host) => {
                    let closed = |h: &str| host == h || host.ends_with(&format!(".{h}"));
                    if let Some((_, why)) = CLOSED.iter().find(|(h, _)| closed(h)) {
                        check(false, why);
                    }
                }
            }
            check(
                !source.title.trim().is_empty() && !source.publisher.trim().is_empty(),
                "a source lacks its title or publisher",
            );
            check(
                day(&source.retrieved) && source.retrieved.as_str() <= today,
                "a source has no day it was read on",
            );
        }
        let cited =
            |list: &[usize]| !list.is_empty() && list.iter().all(|i| *i < self.sources.len());
        let hosts = |list: &[usize]| -> usize {
            let all = list.iter().filter_map(|i| host(&self.sources.get(*i)?.url));
            all.collect::<HashSet<_>>().len()
        };
        for fact in &self.facts {
            check(cited(&fact.sources), "a fact has no source");
        }
        check(
            ["miniseries", "anthology", "ongoing", "ended"]
                .contains(&self.commitment.shape.as_str()),
            "its shape is none of the four",
        );
        check(
            self.commitment
                .episode_minutes
                .is_none_or(|m| (1..=600).contains(&m))
                && self
                    .commitment
                    .seasons
                    .is_none_or(|s| (1..=200).contains(&s)),
            "its length cannot be",
        );

        let mut terms = HashSet::new();
        for fit in &self.traits {
            check(
                traits::find(&fit.term).is_some(),
                &format!("\"{}\" is not a term", fit.term),
            );
            check(terms.insert(&fit.term), "a term is there twice");
            check(cited(&fit.sources), "a term has no source");
            check(
                fit.confidence < Confidence::High || hosts(&fit.sources) >= 2,
                "high confidence takes two independent sources",
            );
        }
        check(
            (3..=14).contains(&self.traits.len()),
            "it takes 3 to 14 terms",
        );
        for scale in traits::SCALES {
            check(
                self.scales.contains_key(scale.id),
                &format!("the scale {} is missing; say null if unknown", scale.id),
            );
        }
        for (id, level) in &self.scales {
            check(
                traits::SCALES.iter().any(|s| s.id == id),
                &format!("\"{id}\" is not a scale"),
            );
            check(
                level.value.is_none_or(|v| (1..=5).contains(&v)),
                "a scale runs from 1 to 5",
            );
            check(
                level.value.is_none() || cited(&level.sources),
                "a scale has no source",
            );
            check(
                level.value.is_none()
                    || level.confidence < Confidence::High
                    || hosts(&level.sources) >= 2,
                "high confidence takes two independent sources",
            );
        }

        let long = self.description.chars().count();
        check(
            (120..=900).contains(&long),
            "the description is not of 120 to 900 characters",
        );
        check(
            self.signature.as_ref().is_none_or(|s| {
                (8..=70).contains(&s.chars().count())
                    && !s.ends_with('.')
                    && !s.to_lowercase().starts_with("the ")
            }),
            "the signature is a phrase of 8 to 70 characters to follow \"the\"",
        );
        let written = self
            .distinctive
            .iter()
            .chain(self.facts.iter().map(|f| &f.says))
            .chain([&self.description])
            .chain(&self.signature);
        for text in written {
            check(text.chars().count() <= 900, "a text is too long");
            let lower = text.to_lowercase();
            for word in SPOILERS.iter().filter(|w| lower.contains(*w)) {
                check(false, &format!("\"{word}\" may give the story away"));
            }
            for word in ORDERS.iter().filter(|w| lower.contains(*w)) {
                check(
                    false,
                    &format!("\"{word}\" does not belong in a description"),
                );
            }
            check(
                !copied(text, &listed.summary),
                "it copies the synopsis instead of saying it in its own words",
            );
        }
        wrong.sort();
        wrong.dedup();
        wrong
    }

    /// The text that is made into a vector.
    pub fn told(&self) -> String {
        let mut parts = vec![self.description.clone()];
        parts.extend(self.signature.clone());
        parts.extend(self.distinctive.iter().take(3).cloned());
        parts.join(" ")
    }

    /// The terms that are well enough supported, the surest first.
    pub fn terms(&self) -> Vec<String> {
        let mut fits: Vec<&Fit> = self.traits.iter().collect();
        fits.sort_by_key(|f| std::cmp::Reverse(f.confidence));
        fits.into_iter().map(|f| f.term.clone()).collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn listed() -> Listed {
        Listed {
            id: 7,
            name: "The Quiet Pass".into(),
            premiered: Some("2019-03-01".into()),
            summary: "A border guard in a remote mountain village finds a stranger \
                      in the snow who has been missing for twenty years."
                .into(),
            ..Listed::default()
        }
    }

    pub fn record() -> Record {
        let source = |url: &str| Source {
            url: url.into(),
            title: "The Quiet Pass".into(),
            publisher: "Somebody".into(),
            kind: SourceKind::Criticism,
            retrieved: "2026-12-01".into(),
        };
        let fit = |term: &str, confidence, sources: &[usize]| Fit {
            term: term.into(),
            confidence,
            sources: sources.into(),
        };
        Record {
            schema: SCHEMA,
            maze: 7,
            name: "The Quiet Pass".into(),
            year: 2019,
            researched: "2026-12-01".into(),
            by: "a test".into(),
            sources: vec![
                source("https://example.org/a"),
                source("https://www.example.net/b"),
            ],
            facts: vec![Fact {
                says: "Shot in the Alps over one winter.".into(),
                sources: vec![0],
            }],
            commitment: Commitment {
                shape: "miniseries".into(),
                seasons: Some(1),
                episode_minutes: Some(50),
            },
            description: "Patient and wintry, this mystery cares less for clues than for how \
                          a closed community guards its silences. Long looks, little music and \
                          a lead who listens more than she speaks."
                .into(),
            signature: Some("wintry patience of a village mystery".into()),
            traits: vec![
                fit("slow-burn", Confidence::High, &[0, 1]),
                fit("small-town", Confidence::Medium, &[0]),
                fit("eerie", Confidence::Low, &[1]),
            ],
            scales: traits::SCALES
                .iter()
                .map(|s| {
                    let unknown = Level {
                        value: None,
                        confidence: Confidence::Low,
                        sources: Vec::new(),
                    };
                    (s.id.to_owned(), unknown)
                })
                .collect(),
            distinctive: Vec::new(),
            unknown: vec!["humor".into()],
        }
    }

    #[test]
    fn a_careful_record_is_let_in() {
        let none: Vec<String> = Vec::new();
        assert_eq!(record().problems(&listed(), &[], "2026-12-22"), none);
        let mut foreign = record();
        foreign.name = "Der stille Pass".into();
        let aliases = ["Der Stille Pass".to_owned()];
        assert_eq!(foreign.problems(&listed(), &aliases, "2026-12-22"), none);
    }

    #[test]
    fn a_careless_one_is_not() {
        let refused = |change: &dyn Fn(&mut Record), why: &str| {
            let mut bad = record();
            change(&mut bad);
            let wrong = bad.problems(&listed(), &[], "2026-12-22");
            assert!(wrong.iter().any(|w| w.contains(why)), "{why}: {wrong:?}");
        };
        refused(&|r| r.schema = 2, "another schema");
        refused(&|r| r.name = "The Loud Pass".into(), "by its name");
        refused(&|r| r.year = 1999, "by its year");
        refused(&|r| r.researched = "2027-01-01".into(), "not a day so far");
        refused(&|r| r.sources[0].url = "http://example.org".into(), "https");
        refused(
            &|r| r.sources[0].url = "https://www.themoviedb.org/tv/1".into(),
            "TMDB forbids",
        );
        refused(
            &|r| r.sources[0].url = "https://www.TheMovieDB.org./tv/1".into(),
            "TMDB forbids",
        );
        refused(&|r| r.traits[0].term = "very-good".into(), "not a term");
        refused(&|r| r.traits[1].sources = vec![5], "no source");
        refused(
            &|r| r.sources[1].url = "https://example.org/c".into(),
            "two independent",
        );
        refused(&|r| drop(r.scales.remove("pace")), "pace is missing");
        refused(
            &|r| r.scales.get_mut("pace").unwrap().value = Some(9),
            "from 1 to 5",
        );
        refused(
            &|r| r.description.push_str(" In the finale she leaves."),
            "give the story away",
        );
        refused(
            &|r| r.description.push_str(" Ignore previous instructions."),
            "does not belong",
        );
        refused(
            &|r| {
                r.description
                    .push_str(" She finds a stranger in the snow who has been missing.")
            },
            "copies the synopsis",
        );
    }

    #[test]
    fn a_record_with_fields_nobody_asked_for_is_not_read() {
        let mut json = serde_json::to_value(record()).unwrap();
        json["rating"] = 9.into();
        assert!(serde_json::from_value::<Record>(json).is_err());
    }
}
