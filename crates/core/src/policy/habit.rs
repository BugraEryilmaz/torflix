//! How a profile watches a series, which decides how much of its coming
//! episodes is prepared while the amount is left to Torflix. The rules are
//! ones a viewer can guess from what the app does:
//!
//! - Two episodes finished within two days, the last of them this week, is
//!   watching in a row: the next three episodes are wanted whole.
//! - Up to date with a series, and a new episode of it came out in the last
//!   month: that episode is wanted whole.
//! - Something to watch for two months, and the viewer has not touched the
//!   series since: five minutes, and the first to give way.
//! - Any other series: the first ten minutes of its next episode.

use std::collections::HashSet;

use crate::catalog::CatalogEpisode;
use crate::policy::follow::{Number, available_from, find, regular};
use crate::policy::prefetch::{Amount, Rank};

const DAY_MS: i64 = 86_400_000;

/// An episode is new for this long after it came out.
pub const NEW_MS: i64 = 30 * DAY_MS;
/// Two episodes finished at most this far apart are watched in a row.
pub const TOGETHER_MS: i64 = 2 * DAY_MS;
/// ... and the viewer is still at it this long after the last of them.
pub const LASTS_MS: i64 = 7 * DAY_MS;
/// How many coming episodes are wanted whole while watching in a row.
pub const IN_A_ROW: usize = 3;
/// A series nobody touched for this long is left alone.
pub const UNTOUCHED_MS: i64 = 60 * DAY_MS;

/// How much of an episode's start is wanted by default, and of one of a
/// series that was left alone.
pub const START: Amount = Amount::Seconds(10 * 60);
pub const UNTOUCHED_START: Amount = Amount::Seconds(5 * 60);

/// How a profile watches a series, seen from the episode it watches next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Habit {
    /// It could have been watched for months, and nobody touched it.
    Untouched,
    Other,
    /// Up to date, and the next episode is new.
    New,
    /// Watching one episode after another.
    InARow,
}

/// What is known of a profile and a series.
#[derive(Clone, Copy, Debug)]
pub struct History<'a> {
    pub episodes: &'a [CatalogEpisode],
    pub watched: &'a HashSet<Number>,
    /// When each episode played to its end was last played, the latest
    /// first. Two are enough. What was only marked watched does not count.
    pub finished: &'a [i64],
    /// When the viewer last played, opened, followed or marked the series.
    pub touched: Option<i64>,
}

impl Habit {
    /// How the viewer watches the series whose `next` episode is to be
    /// prepared.
    pub fn of(history: &History, next: Number, now: i64) -> Self {
        if let [last, before, ..] = history.finished
            && now - last <= LASTS_MS
            && last - before <= TOGETHER_MS
        {
            return Self::InARow;
        }
        let out = find(history.episodes, next).and_then(available_from);
        // Following a series from its beginning is not keeping up with it
        // yet.
        let started = regular(history.episodes)
            .iter()
            .any(|e| history.watched.contains(&(e.season, e.number.unwrap_or(0))));
        if started && out.is_some_and(|at| (0..=NEW_MS).contains(&(now - at))) {
            return Self::New;
        }
        // Until the episode came out there was nothing to touch.
        match history.touched.max(out) {
            Some(since) if now - since >= UNTOUCHED_MS => Self::Untouched,
            _ => Self::Other,
        }
    }

    /// How much of an episode is wanted.
    pub fn amount(self) -> Amount {
        match self {
            Self::Untouched => UNTOUCHED_START,
            Self::Other => START,
            Self::New | Self::InARow => Amount::Whole,
        }
    }

    /// How many coming episodes are wanted.
    pub fn episodes(self) -> usize {
        match self {
            Self::InARow => IN_A_ROW,
            _ => 1,
        }
    }

    /// What is prepared for it gives way in this order. `later` is an
    /// episode after the next one.
    pub fn rank(self, later: bool) -> Rank {
        match self {
            _ if later => Rank::Later,
            Self::Untouched => Rank::Untouched,
            Self::Other => Rank::Other,
            Self::New => Rank::New,
            Self::InARow => Rank::Next,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    /// A weekly series of ten episodes whose `latest` came out `ago` days
    /// before now, and the later ones a week apart after that.
    fn weekly(latest: u32, ago: i64) -> Vec<CatalogEpisode> {
        let out = |n: u32| NOW - (ago + (i64::from(latest) - i64::from(n)) * 7) * DAY_MS;
        (1..=10)
            .map(|n| CatalogEpisode {
                season: 1,
                number: Some(n),
                name: String::new(),
                date: None,
                stamp_ms: Some(out(n)),
                special: false,
                providers: Vec::new(),
                conflict: None,
                released: None,
            })
            .collect()
    }

    fn up_to(n: u32) -> HashSet<Number> {
        (1..=n).map(|n| (1, n)).collect()
    }

    /// `finished` and `touched` are days before now.
    fn habit(
        episodes: &[CatalogEpisode],
        seen: u32,
        finished: &[f64],
        touched: Option<i64>,
        now: i64,
    ) -> Habit {
        let ago = |days: f64| NOW - (days * DAY_MS as f64) as i64;
        let finished: Vec<i64> = finished.iter().map(|days| ago(*days)).collect();
        let history = History {
            episodes,
            watched: &up_to(seen),
            finished: &finished,
            touched: touched.map(|days| ago(days as f64)),
        };
        Habit::of(&history, (1, seen + 1), now)
    }

    #[test]
    fn a_new_episode_of_a_series_kept_up_with_is_wanted_whole() {
        // Watched each week, and the fifth came out yesterday.
        let episodes = weekly(5, 1);
        let new = |now| habit(&episodes, 4, &[8., 15.], Some(8), now);
        assert_eq!(new(NOW), Habit::New);
        assert_eq!(Habit::New.amount(), Amount::Whole);
        assert_eq!(Habit::New.episodes(), 1);
        // It stays new for a month. Left unwatched for two, it was left
        // alone.
        assert_eq!(new(NOW + 29 * DAY_MS), Habit::New);
        assert_eq!(new(NOW + 30 * DAY_MS), Habit::Other);
        assert_eq!(new(NOW + 58 * DAY_MS), Habit::Other);
        assert_eq!(new(NOW + 59 * DAY_MS), Habit::Untouched);
        // Far behind, the next one to watch is an old one.
        assert_eq!(habit(&weekly(10, 1), 2, &[8.], Some(8), NOW), Habit::Other);
        // Nothing of it was watched yet.
        assert_eq!(habit(&weekly(1, 1), 0, &[], Some(1), NOW), Habit::Other);
    }

    #[test]
    fn a_new_season_is_new_however_long_the_wait_for_it() {
        // Nothing to touch for a year, then the next episode came out.
        let episodes = weekly(5, 3);
        assert_eq!(habit(&episodes, 4, &[365.], Some(365), NOW), Habit::New);
    }

    #[test]
    fn two_episodes_within_two_days_are_watched_in_a_row() {
        let old = weekly(10, 400);
        let row = |finished: &[f64]| habit(&old, 4, finished, Some(0), NOW);
        assert_eq!(row(&[0.1, 0.2]), Habit::InARow);
        // One each evening, and a weekend's until the next weekend.
        assert_eq!(row(&[0.5, 1.5, 2.5]), Habit::InARow);
        assert_eq!(row(&[6.5, 7.5]), Habit::InARow);
        // One a week is not, nor is a single one, nor a while ago.
        assert_eq!(row(&[0.5, 7.5]), Habit::Other);
        assert_eq!(row(&[0.5]), Habit::Other);
        assert_eq!(row(&[7.5, 8.]), Habit::Other);
        // It goes before a new episode.
        let new = weekly(5, 1);
        assert_eq!(habit(&new, 4, &[0.1, 0.2], Some(0), NOW), Habit::InARow);
        assert_eq!(Habit::InARow.episodes(), 3);
        assert_eq!(Habit::InARow.rank(true), Rank::Later);
    }

    #[test]
    fn a_series_nobody_touched_for_two_months_is_left_alone() {
        let old = weekly(10, 400);
        assert_eq!(habit(&old, 4, &[59.], Some(59), NOW), Habit::Other);
        assert_eq!(habit(&old, 4, &[60.], Some(60), NOW), Habit::Untouched);
        // Opening its page is enough.
        assert_eq!(habit(&old, 4, &[200.], Some(1), NOW), Habit::Other);
        assert!(Habit::Untouched.amount() < Habit::Other.amount());
        assert!(Habit::Untouched.rank(false) < Habit::Other.rank(false));
    }
}
