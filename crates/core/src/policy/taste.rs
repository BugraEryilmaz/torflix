//! What a profile's whole history says of its taste: every movie and series
//! it watched, here or elsewhere, how it rated them, and what it gave up on.
//! Suggestions are made from all of it together, never from a few titles.

use super::suggest::Key;
use crate::catalog::TitleKind;

const DAY_MS: i64 = 86_400_000;
/// A movie left part way through for this long was given up on.
const MOVIE_LEFT_MS: i64 = 30 * DAY_MS;
/// A series left after its first episodes for this long was given up on.
const SERIES_LEFT_MS: i64 = 60 * DAY_MS;
/// A series still watched at its third episode was not given up on: it was
/// watched for a while.
pub const SERIES_TRIED: u32 = 3;
/// Less of a movie than this was a look, not a try.
const LOOKED: f32 = 0.05;

/// The lowest and the highest rating.
pub const RATINGS: std::ops::RangeInclusive<u8> = 1..=10;

/// One title of a profile's history, with everything known of how it was
/// received.
#[derive(Clone, Debug, PartialEq)]
pub struct Watched {
    pub key: Key,
    pub name: String,
    pub year: Option<i32>,
    /// From 1 to 10. A series without a rating of its own has the mean of
    /// its episodes'.
    pub rating: Option<f32>,
    /// What the viewer thinks of it in a word, where they gave no number.
    pub opinion: Option<Opinion>,
    pub favorite: bool,
    /// Suggested once, and turned down.
    pub dismissed: bool,
    pub following: bool,
    /// The movie was watched to its end.
    pub finished: bool,
    /// Episodes watched, for a series.
    pub episodes: u32,
    /// How much of a movie was watched, from 0 to 1.
    pub part: f32,
    /// Nothing that has aired is left to watch.
    pub caught_up: bool,
    /// The viewer said that they stopped.
    pub stopped: bool,
    /// Episodes there were to watch, where that is known.
    pub aired: Option<u32>,
    /// A later day than the first on which it was watched, and one on which
    /// it was watched once more after it had been seen.
    pub returned: bool,
    pub again: bool,
    /// When it was last watched, rated or marked.
    pub last_ms: Option<i64>,
}

/// How a title counts when taste is worked out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// Watched, with a rating from 1 to 10 if there is one.
    Watched(Option<f32>),
    /// Given up on, or turned down unseen: it speaks against titles like it
    /// and never for them.
    Against,
}

/// What someone thinks of a title in a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Opinion {
    Disliked,
    Neutral,
    Liked,
    Loved,
}

impl Opinion {
    pub const ALL: [Self; 4] = [Self::Loved, Self::Liked, Self::Neutral, Self::Disliked];

    /// The rating it counts as, which is never shown or saved as one.
    pub fn rating(self) -> f32 {
        match self {
            Self::Disliked => 3.,
            Self::Neutral => 6.,
            Self::Liked => 8.,
            Self::Loved => 9.5,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Disliked => "Disliked",
            Self::Neutral => "Neutral",
            Self::Liked => "Liked",
            Self::Loved => "Loved",
        }
    }

    /// As it is saved, from 1 up.
    pub fn value(self) -> u32 {
        self as u32 + 1
    }

    pub fn of(value: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.value() == value)
    }
}

impl Watched {
    pub fn new(key: Key, name: &str, year: Option<i32>) -> Self {
        Self {
            key,
            name: name.to_owned(),
            year,
            rating: None,
            opinion: None,
            favorite: false,
            dismissed: false,
            following: false,
            finished: false,
            episodes: 0,
            part: 0.,
            caught_up: false,
            stopped: false,
            aired: None,
            returned: false,
            again: false,
            last_ms: None,
        }
    }

    /// Whether any of it was watched, beyond a look.
    pub fn seen(&self) -> bool {
        self.finished || self.episodes > 0 || self.part >= LOOKED
    }

    /// Given up on: said so, or left early and long ago.
    pub fn abandoned(&self, now_ms: i64) -> bool {
        if self.stopped {
            return true;
        }
        let left = now_ms - self.last_ms.unwrap_or(now_ms);
        match self.key.0 {
            TitleKind::Movie => !self.finished && self.part >= LOOKED && left > MOVIE_LEFT_MS,
            TitleKind::Series => {
                self.seen()
                    && self.episodes < SERIES_TRIED
                    && !self.following
                    && !self.caught_up
                    && left > SERIES_LEFT_MS
            }
        }
    }

    /// Whether the viewer said anything of it themselves. Leaving after a
    /// pilot can have many reasons; saying so has one.
    pub fn told(&self) -> bool {
        self.rating.is_some()
            || self.opinion.is_some()
            || self.favorite
            || self.stopped
            || self.dismissed
    }

    /// How it counts, or `None` when it says nothing yet: a movie part way
    /// through is not judged before it is finished or left.
    pub fn verdict(&self, now_ms: i64) -> Option<Verdict> {
        // What the viewer says themselves comes before what they did.
        if let Some(rating) = self.rating {
            return Some(Verdict::Watched(Some(rating)));
        }
        if let Some(opinion) = self.opinion {
            return Some(Verdict::Watched(Some(opinion.rating())));
        }
        if self.favorite {
            return Some(Verdict::Watched(Some(9.)));
        }
        if self.abandoned(now_ms) || (self.dismissed && !self.seen()) {
            return Some(Verdict::Against);
        }
        (self.finished || self.episodes > 0 || self.following).then_some(Verdict::Watched(None))
    }

    /// How much having watched it says, from a look at a pilot to a series
    /// seen to its end. What the viewer says themselves says it all, and no
    /// number of episodes says more than that.
    pub fn depth(&self) -> f32 {
        if self.rating.is_some()
            || self.opinion.is_some()
            || self.favorite
            || self.key.0 == TitleKind::Movie
        {
            return 1.;
        }
        let begun: f32 = match self.episodes {
            0 if self.finished => 1.,
            0 | 1 => 0.35,
            2 => 0.55,
            _ => 0.75,
        };
        // A short series half seen says as much as many episodes of a long
        // one. Someone who waits for the next episode has seen all there is.
        let part = match self.aired {
            Some(aired) if aired > 0 => self.episodes as f32 / aired as f32,
            _ => 0.,
        };
        let far = if part >= 0.5 && self.episodes > 1 || self.caught_up {
            0.15
        } else {
            0.
        };
        let back = if self.returned { 0.1 } else { 0. };
        let again = if self.again { 0.2 } else { 0. };
        let following = if self.following { 0.1 } else { 0. };
        (begun + far + back + again + following).min(1.)
    }

    /// Days since it was last watched, for what the viewer is into lately.
    pub fn age_days(&self, now_ms: i64) -> Option<f32> {
        self.last_ms
            .map(|at| ((now_ms - at).max(0) as f64 / DAY_MS as f64) as f32)
    }
}

/// A title rated this far below the viewer's usual, in steps of 2 of 10,
/// counts only against titles like it.
pub const DISLIKED: f32 = -0.75;
/// Watching fades from what someone is into lately over this many days.
const LATELY_DAYS: f32 = 120.;

/// One title as the scorers count it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Part {
    pub verdict: Option<Verdict>,
    pub age_days: Option<f32>,
}

/// How a title counts next to the others of its history.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Says {
    /// 1 if it speaks for titles like it, 0 if not.
    pub watched: f32,
    /// How far its rating is from the viewer's usual, from -2 to 2.
    pub away: f32,
    /// From 1 for one watched today down to 0.
    pub lately: f32,
}

/// How each title of a history counts. A rating means what it does for this
/// viewer: an 8 is little from someone who gives many, and much from someone
/// who gives few.
pub fn weigh(parts: &[Part]) -> Vec<Says> {
    let rating = |p: &Part| match p.verdict {
        Some(Verdict::Watched(rating)) => rating,
        _ => None,
    };
    let rated: Vec<f32> = parts.iter().filter_map(rating).collect();
    // Someone with few ratings is taken to usually give a 7.
    let usual = (rated.iter().sum::<f32>() + 35.) / (rated.len() as f32 + 5.);
    parts
        .iter()
        .map(|part| {
            let away = match part.verdict {
                None => return Says::default(),
                Some(Verdict::Against) => DISLIKED,
                Some(Verdict::Watched(None)) => 0.,
                // However many are disliked, one more is never a liking.
                Some(Verdict::Watched(Some(r))) if r <= Opinion::Disliked.rating() => {
                    ((r - usual) / 2.).clamp(-2., DISLIKED)
                }
                Some(Verdict::Watched(Some(r))) => ((r - usual) / 2.).clamp(-2., 2.),
            };
            if away <= DISLIKED {
                return Says {
                    away,
                    ..Says::default()
                };
            }
            Says {
                watched: 1.,
                away,
                lately: part
                    .age_days
                    .map_or(0., |d| (-d.max(0.) / LATELY_DAYS).exp()),
            }
        })
        .collect()
}

/// What a rating means, in a word.
pub fn rating_name(rating: u8) -> &'static str {
    match rating {
        10 => "Masterpiece",
        9 => "Excellent",
        8 => "Very good",
        7 => "Good",
        6 => "Fine",
        5 => "Mixed",
        4 => "Weak",
        3 => "Poor",
        2 => "Bad",
        _ => "Terrible",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000 * DAY_MS;

    fn title(kind: TitleKind) -> Watched {
        let mut title = Watched::new((kind, 1), "Title", None);
        title.last_ms = Some(NOW - 90 * DAY_MS);
        title
    }

    #[test]
    fn a_series_left_after_its_first_episodes_was_given_up_on() {
        let mut show = title(TitleKind::Series);
        show.episodes = 2;
        assert!(show.abandoned(NOW));
        assert_eq!(show.verdict(NOW), Some(Verdict::Against));
        // Not while the viewer may just be busy, waits for more, or follows
        // it.
        let mut lately = show.clone();
        lately.last_ms = Some(NOW - 10 * DAY_MS);
        assert_eq!(lately.verdict(NOW), Some(Verdict::Watched(None)));
        let mut waiting = show.clone();
        waiting.caught_up = true;
        assert!(!waiting.abandoned(NOW));
        let mut followed = show.clone();
        followed.following = true;
        assert!(!followed.abandoned(NOW));
        // One watched for longer was liked for a while.
        show.episodes = 3;
        assert!(!show.abandoned(NOW));
        show.stopped = true;
        assert!(show.abandoned(NOW));
    }

    #[test]
    fn a_movie_part_way_through_is_not_judged_until_it_is_left() {
        let mut film = title(TitleKind::Movie);
        film.part = 0.4;
        assert_eq!(film.verdict(NOW), Some(Verdict::Against));
        film.last_ms = Some(NOW - DAY_MS);
        assert_eq!(film.verdict(NOW), None);
        film.finished = true;
        assert_eq!(film.verdict(NOW), Some(Verdict::Watched(None)));
        // A look at the first minutes is not a try.
        let mut look = title(TitleKind::Movie);
        look.part = 0.01;
        assert_eq!(look.verdict(NOW), None);
    }

    #[test]
    fn a_rating_counts_by_what_the_viewer_usually_gives() {
        let rated = |r| Part {
            verdict: Some(Verdict::Watched(Some(r))),
            age_days: None,
        };
        let harsh: Vec<Part> = [4., 4., 5., 4., 5., 4., 5., 8.].map(rated).into();
        let kind: Vec<Part> = [9., 9., 10., 9., 10., 9., 10., 8.].map(rated).into();
        let (harsh, kind) = (weigh(&harsh)[7], weigh(&kind)[7]);
        assert!(harsh.away > 1. && kind.away < 0., "{harsh:?} {kind:?}");
        // One far below the usual only speaks against.
        let low = weigh(&[rated(9.), rated(9.), rated(3.)])[2];
        assert_eq!((low.watched, low.lately), (0., 0.));
        assert!(low.away < DISLIKED);
        // Nothing but dislikes does not make them the usual.
        let all = weigh(&[rated(Opinion::Disliked.rating()); 12]);
        assert!(all.iter().all(|s| s.watched == 0. && s.away <= DISLIKED));
        let mut against = rated(1.);
        against.verdict = Some(Verdict::Against);
        against.age_days = Some(0.);
        let says = weigh(&[against])[0];
        assert_eq!((says.watched, says.away, says.lately), (0., DISLIKED, 0.));
    }

    #[test]
    fn what_the_viewer_says_comes_first() {
        let mut show = title(TitleKind::Series);
        show.stopped = true;
        show.rating = Some(8.);
        assert_eq!(show.verdict(NOW), Some(Verdict::Watched(Some(8.))));
        show.rating = None;
        show.favorite = true;
        assert_eq!(show.verdict(NOW), Some(Verdict::Watched(Some(9.))));
        let mut unseen = Watched::new((TitleKind::Movie, 2), "Other", None);
        unseen.dismissed = true;
        assert_eq!(unseen.verdict(NOW), Some(Verdict::Against));
    }
}
