//! What a profile says of titles.

use std::collections::{HashMap, HashSet};

use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::Number;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Opinion, RATINGS, SERIES_TRIED};
use torflix_store::{Mark, What};

/// Why a suggestion is turned down. Only a dislike counts against titles
/// like it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TurnDown {
    NotNow,
    Seen,
    Hide,
    Dislike,
}

/// Days a title is not suggested for after "Not now".
pub const NOT_NOW_DAYS: u32 = 30;

impl TurnDown {
    /// The mark it leaves.
    pub fn mark(self, kind: TitleKind) -> (What, u32) {
        match (self, kind) {
            (Self::NotNow, _) => (What::Later, NOT_NOW_DAYS),
            // Nobody counted the episodes: enough not to be a first try.
            (Self::Seen, TitleKind::Series) => (What::Seen, SERIES_TRIED),
            (Self::Seen, TitleKind::Movie) => (What::Seen, 1),
            (Self::Hide, _) => (What::Hidden, 1),
            (Self::Dislike, _) => (What::Opinion, Opinion::Disliked.value()),
        }
    }

    pub fn done(self, name: &str) -> String {
        match self {
            Self::NotNow => format!("“{name}” will not be suggested for {NOT_NOW_DAYS} days"),
            Self::Seen => format!("Marked “{name}” as seen"),
            Self::Hide => format!("Hid “{name}”"),
            Self::Dislike => format!("Fewer suggestions like “{name}”"),
        }
    }
}

/// The active profile's marks, for the pages to show.
#[derive(Default)]
pub struct Marks {
    pub ratings: HashMap<(Key, Option<Number>), u8>,
    /// What was said in a word of titles, rated or not.
    pub opinions: HashMap<Key, Opinion>,
    pub seen: HashSet<Key>,
    /// Stopped, and not watched again since.
    pub stopped: HashSet<Key>,
    /// Not to be suggested again.
    pub hidden: HashSet<Key>,
}

impl Marks {
    pub fn of(marks: Vec<Mark>, stopped: HashSet<Key>) -> Self {
        let mut all = Self {
            stopped,
            ..Self::default()
        };
        for mark in marks.into_iter().filter(|m| m.value > 0) {
            match mark.what {
                What::Rating => {
                    let rating = mark.value.min(u32::from(*RATINGS.end())) as u8;
                    all.ratings.insert((mark.key, mark.episode), rating);
                }
                What::Seen => {
                    all.seen.insert(mark.key);
                }
                What::Opinion => {
                    if let Some(opinion) = Opinion::of(mark.value) {
                        all.opinions.insert(mark.key, opinion);
                    }
                }
                What::Hidden => {
                    all.hidden.insert(mark.key);
                }
                What::Stopped | What::Later | What::Follow | What::Watchlist | What::Favorite => {}
            }
        }
        all
    }

    pub fn rating(&self, title: Key, episode: Option<Number>) -> Option<u8> {
        self.ratings.get(&(title, episode)).copied()
    }
}
