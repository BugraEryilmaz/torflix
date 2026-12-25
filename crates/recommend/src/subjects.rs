//! What titles are about, in the words the catalog describes series with, as
//! genres do not tell superheroes from other action; and of what genres
//! well-known series are.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;

use crate::story;
use crate::traits::{TERMS, find};

/// Subjects that make a title one of a kind that somebody can have enough
/// of. A coming of age or a satire can be anything.
pub(crate) const KINDS: &[&str] = &[
    "superpowers",
    "vampires-and-monsters",
    "ghosts",
    "serial-killer",
    "war",
    "espionage",
    "heist-and-con",
    "prison",
    "courtroom",
    "sport",
    "music-and-stage",
    "time-travel",
    "dystopia",
    "survival",
    "aliens",
    "space",
    "magic",
    "crime-underworld",
    "detective-work",
    "politics",
    "true-story",
];

/// Those of them that titles which are nothing alike have in common: "The
/// Commish" and "Law & Order: Special Victims Unit" both have detectives, and
/// one war is not the other. A card does not say them of two titles.
pub(crate) const VARIED: [&str; 4] = ["war", "detective-work", "courtroom", "crime-underworld"];

/// What a word stands for, by the titles it says something of: a number is a
/// film's, "tv1437" a series'.
fn by_title(
    text: &str,
    word: impl Fn(&str) -> Option<&'static str>,
) -> HashMap<Key, Vec<&'static str>> {
    let all: BTreeMap<String, Vec<serde_json::Value>> =
        serde_json::from_str(text).expect("the file is valid");
    let mut titles: HashMap<Key, Vec<&'static str>> = HashMap::new();
    for (own, some) in &all {
        let Some(word) = word(own) else { continue };
        for key in some.iter().filter_map(story::key) {
            titles.entry(key).or_default().push(word);
        }
    }
    titles
}

/// Of what subjects a title is, by its TMDB number, as terms of
/// [`crate::traits`]. `tools/recommender/subjects.py` writes the file.
pub fn of(key: Key) -> &'static [&'static str] {
    static TITLES: OnceLock<HashMap<Key, Vec<&'static str>>> = OnceLock::new();
    let titles = TITLES.get_or_init(|| {
        let term = |own: &str| Some(TERMS[find(own)?].id);
        by_title(include_str!("subjects.json"), term)
    });
    titles.get(&key).map_or(&[], |own| &own[..])
}

/// Of what genres a well-known series is, for whoever has no catalog. The
/// same tool writes it.
pub fn genres(key: Key) -> Option<&'static Vec<String>> {
    static SERIES: OnceLock<HashMap<Key, Vec<String>>> = OnceLock::new();
    let series = SERIES.get_or_init(|| {
        let all: BTreeMap<String, Vec<u64>> =
            serde_json::from_str(include_str!("genres.json")).expect("the genres are valid");
        let mut genres: HashMap<Key, Vec<String>> = HashMap::new();
        for (genre, some) in all {
            for id in some {
                let own = genres.entry((TitleKind::Series, id)).or_default();
                own.push(genre.clone());
            }
        }
        genres
    });
    series.get(&key)
}

/// Whether a series is one of those most looked at, for whoever has no catalog
/// to say so: none of them is little known. `tools/recommender/starter.py`
/// writes the file.
pub fn is_famous(key: Key) -> bool {
    static FAMOUS: OnceLock<HashSet<u64>> = OnceLock::new();
    let famous = FAMOUS.get_or_init(|| {
        serde_json::from_str(include_str!("famous.json")).expect("the numbers are valid")
    });
    key.0 == TitleKind::Series && famous.contains(&key.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_told_by_its_subjects_and_genres() {
        let (film, show) = (TitleKind::Movie, TitleKind::Series);
        // The Avengers, Heat, Arrow, and one that nobody wrote down.
        assert!(of((film, 24428)).contains(&"superpowers"));
        assert!(of((film, 949)).contains(&"heist-and-con"));
        assert!(of((show, 1412)).contains(&"superpowers"));
        assert_eq!(of((film, 999_999_999)), &[] as &[&str]);
        let all: BTreeMap<String, Vec<serde_json::Value>> =
            serde_json::from_str(include_str!("subjects.json")).unwrap();
        for term in all.keys().map(String::as_str).chain(KINDS.iter().copied()) {
            assert!(find(term).is_some(), "{term}");
        }
    }
}
