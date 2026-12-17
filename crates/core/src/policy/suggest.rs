//! Recommendations, built on the device from a profile's own history: what
//! it finished, liked and follows, and the genres it chose. Related titles
//! of a few recent seeds lead, genre overlap and popularity follow. Titles
//! the profile dismissed, finished or already likes are left out, a few
//! seeds never fill the whole shelf, and every suggestion says why.

use std::collections::{HashMap, HashSet};

use crate::catalog::TitleKind;

/// A TMDB title: its kind and number.
pub type Key = (TitleKind, u64);

/// At most this many seeds are asked for related titles.
pub const SEEDS_MAX: usize = 6;

const DAY_MS: f64 = 86_400_000.;

/// Why a title seeds suggestions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeedKind {
    /// The profile marked it a favorite.
    Favorite,
    /// The profile finished the movie, or an episode of the series.
    Finished,
    /// The profile follows the series.
    Following,
}

impl SeedKind {
    fn weight(self) -> f64 {
        match self {
            Self::Favorite => 1.5,
            Self::Finished => 1.0,
            Self::Following => 0.8,
        }
    }

    fn reason(self, name: &str) -> String {
        match self {
            Self::Favorite => format!("Because you like {name}"),
            Self::Finished => format!("Because you finished {name}"),
            Self::Following => format!("Because you follow {name}"),
        }
    }

    /// The same in the few words that fit under a poster.
    fn short(self, name: &str) -> String {
        format!("Like {name}")
    }
}

/// A title of the profile's own that suggestions start from.
#[derive(Clone, Debug, PartialEq)]
pub struct Seed {
    pub key: Key,
    pub name: String,
    pub genres: Vec<String>,
    pub kind: SeedKind,
    /// When it was finished, liked or followed.
    pub at_ms: i64,
}

/// A title that could be suggested.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub key: Key,
    pub genres: Vec<String>,
    /// Seeds that listed it as related, with its place in their lists,
    /// best first from 0.
    pub related: Vec<(Key, usize)>,
    /// Its place in the popular list, if listed.
    pub popular: Option<usize>,
}

/// What the profile likes and what it should not be shown again.
#[derive(Clone, Debug, Default)]
pub struct Taste {
    pub seeds: Vec<Seed>,
    /// Genres the profile chose.
    pub genres: Vec<String>,
    /// Dismissed, finished or favorite titles.
    pub exclude: HashSet<Key>,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub key: Key,
    pub reason: String,
    /// The reason in the few words that fit under a poster.
    pub short: String,
    pub score: f64,
}

/// Choose the seeds: favorites, then finished titles, then follows, most
/// recent first within each, one per title, at most [`SEEDS_MAX`].
pub fn seeds(mut all: Vec<Seed>) -> Vec<Seed> {
    let order = |k: SeedKind| match k {
        SeedKind::Favorite => 0,
        SeedKind::Finished => 1,
        SeedKind::Following => 2,
    };
    all.sort_by(|a, b| {
        order(a.kind)
            .cmp(&order(b.kind))
            .then(b.at_ms.cmp(&a.at_ms))
            .then(a.key.1.cmp(&b.key.1))
    });
    let mut seen = HashSet::new();
    all.retain(|s| seen.insert(s.key));
    all.truncate(SEEDS_MAX);
    all
}

impl Taste {
    /// A seed's weight: its kind, halving every 60 days, never below a fifth.
    fn weight(&self, seed: &Seed) -> f64 {
        let age = (self.now_ms - seed.at_ms).max(0) as f64 / DAY_MS;
        seed.kind.weight() * 0.5f64.powf(age / 60.).max(0.2)
    }

    /// How much each genre is liked.
    fn genre_weights(&self) -> HashMap<&str, f64> {
        let mut weights: HashMap<&str, f64> = HashMap::new();
        for genre in &self.genres {
            *weights.entry(genre).or_default() += 1.;
        }
        for seed in &self.seeds {
            let w = self.weight(seed) * 0.5;
            for genre in &seed.genres {
                *weights.entry(genre).or_default() += w;
            }
        }
        weights
    }
}

/// Rank `candidates` for `taste`, best first, at most `limit`.
pub fn recommend(candidates: &[Candidate], taste: &Taste, limit: usize) -> Vec<Suggestion> {
    let seeds: HashMap<Key, &Seed> = taste.seeds.iter().map(|s| (s.key, s)).collect();
    let genres = taste.genre_weights();
    let total: f64 = genres.values().sum();
    let mut scored: Vec<(Suggestion, Option<Key>, Option<String>)> = Vec::new();
    let mut seen = HashSet::new();
    for candidate in candidates {
        if taste.exclude.contains(&candidate.key)
            || seeds.contains_key(&candidate.key)
            || !seen.insert(candidate.key)
        {
            continue;
        }
        // The seed that contributes most explains the suggestion.
        let mut best: Option<(f64, &Seed)> = None;
        let mut related = 0.;
        for (key, rank) in &candidate.related {
            let Some(seed) = seeds.get(key) else {
                continue;
            };
            let part = taste.weight(seed) / (1. + *rank as f64 / 5.);
            related += part;
            if best.is_none_or(|(b, s)| part > b || (part == b && seed.at_ms > s.at_ms)) {
                best = Some((part, seed));
            }
        }
        let liked: f64 = candidate
            .genres
            .iter()
            .filter_map(|g| genres.get(g.as_str()))
            .sum();
        let genre = if total > 0. {
            (liked / total * 2.).min(1.)
        } else {
            0.
        };
        let popular = candidate
            .popular
            .map_or(0., |r| 0.3 / (1. + r as f64 / 10.));
        let score = related + 0.8 * genre + popular;
        if score <= 0. {
            continue;
        }
        // The first chosen genre it has, for a popular title's reason.
        let chosen = taste
            .genres
            .iter()
            .find(|g| candidate.genres.contains(g))
            .cloned();
        let reason = match (best, &chosen) {
            (Some((_, seed)), _) => seed.kind.reason(&seed.name),
            (None, Some(genre)) => format!("Popular in {genre}"),
            (None, None) if candidate.popular.is_some() => "Popular now".into(),
            (None, None) => "Matches genres you watch".into(),
        };
        let short = match best {
            Some((_, seed)) => seed.kind.short(&seed.name),
            None if chosen.is_none() && candidate.popular.is_none() => "Your genres".into(),
            None => reason.clone(),
        };
        scored.push((
            Suggestion {
                key: candidate.key,
                reason,
                short,
                score,
            },
            best.map(|(_, s)| s.key),
            candidate.genres.first().cloned(),
        ));
    }
    // Pick greedily, each pick making others from the same seed or with the
    // same main genre a little less likely, so a few seeds or one genre
    // never fill the shelf.
    let mut by_seed: HashMap<Key, u32> = HashMap::new();
    let mut by_genre: HashMap<String, u32> = HashMap::new();
    let mut chosen = Vec::new();
    while chosen.len() < limit && !scored.is_empty() {
        let adjusted = |(s, seed, genre): &(Suggestion, Option<Key>, Option<String>)| {
            let a = seed.map_or(0, |k| by_seed.get(&k).copied().unwrap_or(0));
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
        let (suggestion, seed, genre) = scored.swap_remove(index);
        if let Some(seed) = seed {
            *by_seed.entry(seed).or_default() += 1;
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

    const NOW: i64 = 1_800_000_000_000;

    fn movie(id: u64) -> Key {
        (TitleKind::Movie, id)
    }

    fn seed(id: u64, name: &str, kind: SeedKind, days_ago: i64, genres: &[&str]) -> Seed {
        Seed {
            key: movie(id),
            name: name.into(),
            genres: genres.iter().map(|g| (*g).into()).collect(),
            kind,
            at_ms: NOW - days_ago * 86_400_000,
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
            related: related.iter().map(|(s, r)| (movie(*s), *r)).collect(),
            popular,
        }
    }

    #[test]
    fn related_titles_of_recent_seeds_lead_with_a_reason() {
        let taste = Taste {
            seeds: vec![
                seed(1, "Night Train", SeedKind::Finished, 2, &["Thriller"]),
                seed(2, "Coastline", SeedKind::Finished, 400, &["Drama"]),
            ],
            now_ms: NOW,
            ..Default::default()
        };
        let candidates = [
            candidate(10, &["Drama"], &[(2, 0)], None),
            candidate(11, &["Thriller"], &[(1, 0)], None),
            candidate(12, &["Comedy"], &[], Some(0)),
        ];
        let picked = recommend(&candidates, &taste, 10);
        let keys: Vec<u64> = picked.iter().map(|s| s.key.1).collect();
        assert_eq!(keys, [11, 10, 12], "a recent seed outweighs an old one");
        assert_eq!(picked[0].reason, "Because you finished Night Train");
        assert_eq!(picked[0].short, "Like Night Train");
        assert_eq!(picked[2].short, "Popular now");
        assert_eq!(picked[2].reason, "Popular now");
    }

    #[test]
    fn dismissed_finished_and_seed_titles_are_left_out() {
        let mut taste = Taste {
            seeds: vec![seed(1, "Night Train", SeedKind::Favorite, 1, &["Drama"])],
            now_ms: NOW,
            ..Default::default()
        };
        taste.exclude.insert(movie(10));
        let candidates = [
            candidate(10, &["Drama"], &[(1, 0)], Some(0)),
            candidate(1, &["Drama"], &[], Some(1)),
            candidate(11, &["Drama"], &[(1, 3)], None),
            candidate(11, &["Drama"], &[(1, 3)], None),
        ];
        let picked = recommend(&candidates, &taste, 10);
        assert_eq!(picked.len(), 1, "{picked:?}");
        assert_eq!(picked[0].key, movie(11));
        assert_eq!(picked[0].reason, "Because you like Night Train");
    }

    #[test]
    fn a_new_profile_gets_popular_titles_in_its_genres() {
        let taste = Taste {
            genres: vec!["Horror".into(), "Comedy".into()],
            now_ms: NOW,
            ..Default::default()
        };
        let candidates = [
            candidate(1, &["Drama"], &[], Some(0)),
            candidate(2, &["Comedy", "Romance"], &[], Some(5)),
            candidate(3, &["Western"], &[], Some(1)),
        ];
        let picked = recommend(&candidates, &taste, 10);
        assert_eq!(picked[0].key, movie(2));
        assert_eq!(picked[0].reason, "Popular in Comedy");
        assert_eq!(picked.len(), 3, "other popular titles still follow");
    }

    #[test]
    fn one_seed_does_not_fill_the_shelf() {
        let taste = Taste {
            seeds: vec![
                seed(1, "A", SeedKind::Finished, 1, &[]),
                seed(2, "B", SeedKind::Finished, 1, &[]),
            ],
            now_ms: NOW,
            ..Default::default()
        };
        let mut candidates: Vec<Candidate> = (0..6)
            .map(|i| candidate(100 + i, &["Drama"], &[(1, i as usize)], None))
            .collect();
        candidates.push(candidate(200, &["Western"], &[(2, 4)], None));
        let picked = recommend(&candidates, &taste, 4);
        assert!(
            picked.iter().any(|s| s.key == movie(200)),
            "the second seed gets a place: {picked:?}"
        );
        // Deterministic.
        assert_eq!(picked, recommend(&candidates, &taste, 4));
    }

    #[test]
    fn seeds_prefer_favorites_then_recent_finishes() {
        let picked = seeds(vec![
            seed(1, "Old", SeedKind::Finished, 100, &[]),
            seed(2, "Recent", SeedKind::Finished, 1, &[]),
            seed(3, "Liked", SeedKind::Favorite, 300, &[]),
            seed(2, "Recent", SeedKind::Following, 0, &[]),
            seed(4, "F1", SeedKind::Following, 0, &[]),
            seed(5, "F2", SeedKind::Following, 0, &[]),
            seed(6, "F3", SeedKind::Following, 0, &[]),
            seed(7, "F4", SeedKind::Following, 0, &[]),
        ]);
        let ids: Vec<u64> = picked.iter().map(|s| s.key.1).collect();
        assert_eq!(ids, [3, 2, 1, 4, 5, 6]);
    }
}
