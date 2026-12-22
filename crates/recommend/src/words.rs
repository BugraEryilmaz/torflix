//! Text as numbers: cut into words and word parts the way BERT's uncased
//! models do, then the mean of a fixed vector for each part. The training
//! scripts do the same in `tools/recommender/content.py`.

use std::collections::HashMap;

use unicode_normalization::UnicodeNormalization;
use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};

/// The longest word cut into parts, and the most parts of a text used.
const LONGEST: usize = 100;
const MOST: usize = 512;

fn joins(c: char) -> bool {
    matches!(
        c.general_category_group(),
        GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number
    )
}

/// Lower case without accents, cut at spaces, and at every sign.
fn split(text: &str) -> Vec<Vec<char>> {
    let mut words: Vec<Vec<char>> = Vec::new();
    let mut open = false;
    let bare = text
        .to_lowercase()
        .nfd()
        .filter(|c| c.general_category() != GeneralCategory::NonspacingMark)
        .collect::<Vec<char>>();
    for c in bare {
        if c.is_whitespace() || c.is_control() {
            open = false;
        } else if joins(c) {
            match words.last_mut().filter(|_| open) {
                Some(word) => word.push(c),
                None => words.push(vec![c]),
            }
            open = true;
        } else {
            words.push(vec![c]);
            open = false;
        }
    }
    words
}

/// The parts of a text that `places` knows, by number. A word with a piece
/// it does not know is left out whole.
pub fn parts(places: &HashMap<String, u32>, text: &str) -> Vec<u32> {
    let mut found = Vec::new();
    for word in split(text) {
        if word.len() > LONGEST {
            continue;
        }
        let (mut at, mut some) = (0, Vec::new());
        while at < word.len() {
            let part = (at + 1..=word.len()).rev().find_map(|end| {
                let mut piece = String::from(if at > 0 { "##" } else { "" });
                piece.extend(&word[at..end]);
                Some((*places.get(&piece)?, end))
            });
            let Some((part, end)) = part else {
                some.clear();
                break;
            };
            some.push(part);
            at = end;
        }
        found.extend(some);
        if found.len() >= MOST {
            found.truncate(MOST);
            break;
        }
    }
    found
}

/// A name as TMDB, IMDb and Letterboxd would all write it: its letters and
/// digits, lower case and without accents.
pub fn plain_name(name: &str) -> String {
    name.nfkd()
        .filter(|c| joins(*c))
        .collect::<String>()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_as_the_vectors_were_made() {
        let known = [
            "a", "chemist", "##ry", "teacher", ",", "naive", "32", "-", "year", "'", "s", "cafe",
        ];
        let places: HashMap<String, u32> = known
            .iter()
            .enumerate()
            .map(|(i, w)| ((*w).to_owned(), i as u32))
            .collect();
        let of = |text| -> Vec<&str> {
            let ids = parts(&places, text);
            ids.into_iter().map(|i| known[i as usize]).collect()
        };
        assert_eq!(
            of("A Chemistry teacher, naïve"),
            ["a", "chemist", "##ry", "teacher", ",", "naive"]
        );
        assert_eq!(of("32-year café's"), ["32", "-", "year", "cafe", "'", "s"]);
        assert_eq!(of("teacherx a"), ["a"], "an unknown ending drops the word");
        assert!(of("").is_empty());
    }

    #[test]
    fn names_match_however_they_are_accented() {
        assert_eq!(plain_name("Léa Seydoux"), plain_name("Lea SEYDOUX"));
        assert_eq!(plain_name("J.J. Abrams"), "jjabrams");
    }
}
