//! Suggestions without a recommendation model, built on the device from a
//! profile's whole history: every title it watched speaks for the titles
//! TMDB lists as related, as much as it was liked and as lately as it was
//! watched, and the ones it turned away from speak against theirs. Genres
//! and popularity follow. Every suggestion names the titles that speak for
//! it, and no single one of them fills the shelf.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::catalog::TitleKind;
use crate::policy::taste::Says;
use crate::settings::Format;

/// A TMDB title: its kind and number.
pub type Key = (TitleKind, u64);

/// What ties a suggestion to the titles of the history that are its reason.
/// A card claims no more than is known.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Tie {
    /// They are alike by what they are.
    #[default]
    Alike,
    /// The model learned that people who like the one watch the other.
    Audience,
    /// TMDB lists the one as related to the other, and does not say why.
    Listed,
}

impl Tie {
    /// As a card says it, before the names.
    pub fn said(self) -> &'static str {
        match self {
            Self::Alike => "Like",
            Self::Audience => "Watched by fans of",
            Self::Listed => "TMDB relates it to",
        }
    }
}

/// Titles of the history given as reasons, to choose from.
const NAMES: usize = 8;
/// Titles from which on a history says enough by itself, and how much being
/// popular or of a genre that is watched then counts for what none of them
/// speaks for.
const ENOUGH: usize = 3;
const ALONE: f64 = 0.3;

/// A title of the profile's history, and how it counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Past {
    pub key: Key,
    pub name: String,
    pub genres: Vec<String>,
    pub says: Says,
}

impl Past {
    /// How much it speaks for the titles related to it: 1 for one given the
    /// usual rating long ago, up to three times that for one watched today,
    /// and less than nothing for one that was disliked.
    /// `tools/recommender/baselines.py` measures it.
    fn weight(&self) -> f64 {
        let Says {
            watched,
            away,
            lately,
        } = self.says;
        f64::from((watched + away) * (1. + 2. * lately))
    }
}

/// A title that could be suggested.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub key: Key,
    pub genres: Vec<String>,
    /// Titles of the history that listed it as related, with its place in
    /// their lists, best first from 0.
    pub related: Vec<(Key, usize)>,
    /// Its place in the popular list, if listed.
    pub popular: Option<usize>,
    /// What it is rated, from 1 to 10, and by how many people.
    pub rating: Option<(f32, u32)>,
    /// How much its being related to the history counts: 1, or less for one
    /// of no genre the viewer watches.
    pub counts: f64,
}

/// How far what people rate a title is from the usual, believed as much as
/// there are of them.
pub fn away((rating, votes): (f32, u32)) -> f64 {
    /// The usual rating, and how many votes it takes to believe another.
    const USUAL: f64 = 6.8;
    const FEW: f64 = 200.;
    let votes = f64::from(votes);
    (f64::from(rating) - USUAL) * votes / (votes + FEW)
}

impl Candidate {
    /// How much what speaks for it counts, by what most people think of it:
    /// 1 for the usual rating and where nobody says.
    fn standing(&self) -> f64 {
        let Some(away) = self.rating.map(away) else {
            return 1.;
        };
        // A poor one is seldom liked; the best do not suit everyone either.
        1. + if away < 0. { 0.35 } else { 0.15 } * away.clamp(-2., 2.)
    }
}

/// What the profile watched and what it should not be shown.
#[derive(Clone, Debug, Default)]
pub struct Taste {
    pub history: Vec<Past>,
    /// Genres the profile chose.
    pub genres: Vec<String>,
    /// Titles it has watched, turned down, likes already or keeps for later.
    pub exclude: HashSet<Key>,
    /// The kinds that are wanted.
    pub format: Format,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub key: Key,
    /// The titles of the history that speak for it most, strongest first,
    /// with how much each does.
    pub because: Vec<(String, f64)>,
    /// Why, for one that no title of the history speaks for.
    pub note: Option<String>,
    pub score: f64,
}

/// How much of what the profile likes each genre is, all of them 1 together.
fn genre_shares(taste: &Taste) -> HashMap<&str, f64> {
    let mut shares: HashMap<&str, f64> = HashMap::new();
    for genre in &taste.genres {
        *shares.entry(genre).or_default() += 1.;
    }
    for past in &taste.history {
        for genre in &past.genres {
            *shares.entry(genre).or_default() += past.weight() * 0.5;
        }
    }
    shares.retain(|_, share| *share > 0.);
    let total: f64 = shares.values().sum();
    shares.values_mut().for_each(|share| *share /= total);
    shares
}

/// Rank `candidates` for `taste`, best first, at most `limit`.
pub fn recommend(candidates: &[Candidate], taste: &Taste, limit: usize) -> Vec<Suggestion> {
    let past: HashMap<Key, &Past> = taste.history.iter().map(|p| (p.key, p)).collect();
    let genres = genre_shares(taste);
    let mut scored: Vec<(Suggestion, Option<Key>, Option<String>)> = Vec::new();
    let mut seen = HashSet::new();
    for candidate in candidates {
        if !taste.format.allows(candidate.key.0)
            || taste.exclude.contains(&candidate.key)
            || past.contains_key(&candidate.key)
            || !seen.insert(candidate.key)
        {
            continue;
        }
        let mut speak: Vec<(f64, &Past)> = candidate
            .related
            .iter()
            .filter_map(|(key, rank)| {
                let past = past.get(key)?;
                Some((past.weight() / (1. + *rank as f64 / 5.), *past))
            })
            .collect();
        let related = speak.iter().map(|(part, _)| part).sum::<f64>();
        let related = related * candidate.standing() * candidate.counts;
        speak.retain(|(part, _)| *part > 0.);
        speak.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.key.1.cmp(&b.1.key.1)));
        let liked: f64 = candidate
            .genres
            .iter()
            .filter_map(|g| genres.get(g.as_str()))
            .sum();
        let popular = candidate
            .popular
            .map_or(0., |r| 0.3 / (1. + r as f64 / 10.) * candidate.standing());
        // Being popular and of a genre that is watched is said of many. Once
        // there are titles to go by, what one of them speaks for comes first.
        let enough = taste.history.len() >= ENOUGH && speak.is_empty();
        let by_kind = if enough { ALONE } else { 1. };
        let score = related + by_kind * (0.8 * (liked * 2.).min(1.) + popular);
        if score <= 0. {
            continue;
        }
        // The first chosen genre it has, for a popular title's reason.
        let chosen = taste
            .genres
            .iter()
            .find(|g| candidate.genres.contains(g))
            .cloned();
        // What another device sent may have no name here.
        let named = speak.iter().filter(|(_, p)| !p.name.is_empty());
        let because: Vec<(String, f64)> = named
            .take(NAMES)
            .map(|(part, p)| (p.name.clone(), *part))
            .collect();
        let note = match (speak.is_empty(), chosen) {
            (false, _) => because
                .is_empty()
                .then(|| "Goes with what you watched".into()),
            (true, Some(genre)) => Some(format!("Popular in {genre}")),
            (true, None) if candidate.popular.is_some() => Some("Popular now".into()),
            (true, None) => Some("Matches genres you watch".into()),
        };
        scored.push((
            Suggestion {
                key: candidate.key,
                because,
                note,
                score,
            },
            speak.first().map(|(_, p)| p.key),
            candidate.genres.first().cloned(),
        ));
    }
    // Pick greedily, each pick making others with the same strongest reason
    // or the same main genre a little less likely, so that no one title or
    // genre ever fills the shelf.
    let mut by_past: HashMap<Key, u32> = HashMap::new();
    let mut by_genre: HashMap<String, u32> = HashMap::new();
    let mut chosen = Vec::new();
    while chosen.len() < limit && !scored.is_empty() {
        let adjusted = |(s, past, genre): &(Suggestion, Option<Key>, Option<String>)| {
            let a = past.map_or(0, |k| by_past.get(&k).copied().unwrap_or(0));
            let b = genre
                .as_ref()
                .map_or(0, |g| by_genre.get(g).copied().unwrap_or(0));
            s.score * 0.7f64.powi(a as i32) * 0.85f64.powi(b as i32)
        };
        let (index, _) = scored
            .iter()
            .enumerate()
            .map(|(i, s)| (i, adjusted(s)))
            .max_by(|(ia, a), (ib, b)| {
                a.total_cmp(b)
                    // Stable across runs: the lower TMDB number wins a tie.
                    .then(scored[*ib].0.key.1.cmp(&scored[*ia].0.key.1))
            })
            .expect("not empty");
        let (suggestion, past, genre) = scored.swap_remove(index);
        if let Some(past) = past {
            *by_past.entry(past).or_default() += 1;
        }
        if let Some(genre) = genre {
            *by_genre.entry(genre).or_default() += 1;
        }
        chosen.push(suggestion);
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movie(id: u64) -> Key {
        (TitleKind::Movie, id)
    }

    fn past(id: u64, name: &str, away: f32, lately: f32, genres: &[&str]) -> Past {
        Past {
            key: movie(id),
            name: name.into(),
            genres: genres.iter().map(|g| (*g).into()).collect(),
            says: Says {
                watched: if away > -0.75 { 1. } else { 0. },
                away,
                lately,
            },
        }
    }

    fn candidate(
        id: u64,
        genres: &[&str],
        related: &[(u64, usize)],
        popular: Option<usize>,
    ) -> Candidate {
        Candidate {
            key: movie(id),
            genres: genres.iter().map(|g| (*g).into()).collect(),
            related: related
                .iter()
                .map(|(id, rank)| (movie(*id), *rank))
                .collect(),
            popular,
            rating: None,
            counts: 1.,
        }
    }

    fn ids(picked: &[Suggestion]) -> Vec<u64> {
        picked.iter().map(|s| s.key.1).collect()
    }

    #[test]
    fn what_many_titles_agree_on_leads() {
        let taste = Taste {
            history: (1..=30)
                .map(|id| past(id, &format!("Film {id}"), 0., 0., &["Drama"]))
                .collect(),
            ..Default::default()
        };
        // One is first on a single list, the other midway down ten.
        let ten: Vec<(u64, usize)> = (1..=10).map(|id| (id, 9)).collect();
        let candidates = [
            candidate(100, &["Drama"], &[(30, 0)], None),
            candidate(101, &["Drama"], &ten, None),
        ];
        let picked = recommend(&candidates, &taste, 10);
        assert_eq!(ids(&picked), [101, 100]);
        let names: Vec<&str> = picked[0].because.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names.len(), NAMES, "of ten");
        assert_eq!(names[..3], ["Film 1", "Film 2", "Film 3"]);
        assert!(picked[0].because.is_sorted_by(|a, b| a.1 >= b.1));
        assert_eq!(picked[0].note, None);
    }

    #[test]
    fn a_title_without_a_name_speaks_and_is_not_named() {
        let taste = Taste {
            history: vec![past(1, "", 0., 1., &[]), past(2, "Named", 0., 0., &[])],
            ..Default::default()
        };
        let candidates = [
            candidate(100, &[], &[(1, 0), (2, 0)], None),
            candidate(101, &[], &[(1, 5)], None),
        ];
        let picked = recommend(&candidates, &taste, 10);
        assert_eq!(picked[0].because.len(), 1);
        assert_eq!(picked[0].because[0].0, "Named");
        assert!(picked[1].because.is_empty() && picked[1].note.is_some());
    }

    #[test]
    fn a_rating_and_a_recent_watch_count_and_a_dislike_counts_against() {
        let taste = Taste {
            history: vec![
                past(1, "Usual", 0., 0., &[]),
                past(2, "Loved", 1.2, 0., &[]),
                past(3, "Today", 0., 1., &[]),
                past(4, "Hated", -1.5, 0., &[]),
            ],
            ..Default::default()
        };
        let candidates = [
            candidate(10, &[], &[(1, 0)], None),
            candidate(20, &[], &[(2, 0)], None),
            candidate(30, &[], &[(3, 0)], None),
            candidate(40, &[], &[(1, 0), (4, 0)], None),
        ];
        let picked = recommend(&candidates, &taste, 10);
        assert_eq!(
            ids(&picked),
            [30, 20, 10],
            "the one a hated title is like drops out"
        );
    }

    #[test]
    fn watched_dismissed_and_repeated_titles_are_never_suggested() {
        let taste = Taste {
            history: vec![past(1, "Night Train", 0., 0., &["Drama"])],
            exclude: HashSet::from([movie(10)]),
            ..Default::default()
        };
        let candidates = [
            candidate(10, &["Drama"], &[(1, 0)], Some(0)),
            candidate(1, &["Drama"], &[], Some(1)),
            candidate(11, &["Drama"], &[(1, 3)], None),
            candidate(11, &["Drama"], &[(1, 3)], None),
        ];
        let picked = recommend(&candidates, &taste, 10);
        assert_eq!(ids(&picked), [11], "{picked:?}");
        assert_eq!(picked[0].because.len(), 1);
        assert_eq!(picked[0].because[0].0, "Night Train");
    }

    #[test]
    fn a_new_profile_gets_popular_titles_in_its_genres() {
        let taste = Taste {
            genres: vec!["Horror".into(), "Comedy".into()],
            ..Default::default()
        };
        let candidates = [
            candidate(1, &["Drama"], &[], Some(0)),
            candidate(2, &["Comedy", "Romance"], &[], Some(5)),
            candidate(3, &["Western"], &[], Some(1)),
        ];
        let picked = recommend(&candidates, &taste, 10);
        assert_eq!(picked[0].key, movie(2));
        assert_eq!(picked[0].note.as_deref(), Some("Popular in Comedy"));
        assert_eq!(picked[1].note.as_deref(), Some("Popular now"));
        assert_eq!(picked.len(), 3, "other popular titles still follow");
    }

    #[test]
    fn one_title_does_not_fill_the_shelf() {
        let taste = Taste {
            history: vec![past(1, "A", 0., 0., &[]), past(2, "B", 0., 0., &[])],
            ..Default::default()
        };
        let mut candidates: Vec<Candidate> = (0..6)
            .map(|i| candidate(100 + i, &["Drama"], &[(1, i as usize)], None))
            .collect();
        candidates.push(candidate(200, &["Western"], &[(2, 4)], None));
        let picked = recommend(&candidates, &taste, 4);
        assert!(
            picked.iter().any(|s| s.key == movie(200)),
            "the second title gets a place: {picked:?}"
        );
        // Deterministic.
        assert_eq!(picked, recommend(&candidates, &taste, 4));
    }
}
