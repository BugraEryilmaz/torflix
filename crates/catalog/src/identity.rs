//! Which TMDB number a series has. Torflix opens series by it, so a wrong
//! one would open another series: where the numbers disagree, none is used.

use std::collections::HashMap;

use serde::Serialize;

use crate::sources::{Link, Listed};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Identity {
    /// The number, and the Wikidata item that says so.
    Found { tmdb: u64, item: String },
    /// Wikidata does not have it. The app can still find it by its IMDb
    /// number.
    Unknown,
    /// The numbers point to several series.
    Unclear(String),
}

/// The identity of every series, in the order given.
pub fn resolve(shows: &[&Listed], links: &[Link]) -> Vec<Identity> {
    let mut by_maze: HashMap<u32, Vec<&Link>> = HashMap::new();
    let mut by_imdb: HashMap<u32, Vec<&Link>> = HashMap::new();
    let mut by_tvdb: HashMap<u32, Vec<&Link>> = HashMap::new();
    for link in links {
        for (to, number) in [
            (&mut by_maze, link.maze),
            (&mut by_imdb, link.imdb),
            (&mut by_tvdb, link.tvdb),
        ] {
            if let Some(number) = number {
                to.entry(number).or_default().push(link);
            }
        }
    }
    // Each kind of number says one thing, several, or nothing.
    let says = |from: &HashMap<u32, Vec<&Link>>, number: Option<u32>| -> Vec<(u64, String)> {
        let links = number.and_then(|n| from.get(&n)).into_iter().flatten();
        let mut all: Vec<(u64, String)> = links.map(|l| (l.tmdb, l.item.clone())).collect();
        all.sort();
        all.dedup_by_key(|(tmdb, _)| *tmdb);
        all
    };
    let mut found: Vec<Identity> = shows
        .iter()
        .map(|show| {
            let told = [
                says(&by_maze, Some(show.id)),
                says(&by_imdb, show.imdb),
                says(&by_tvdb, show.tvdb),
            ];
            let mut one: Vec<&(u64, String)> = told
                .iter()
                .filter(|t| t.len() == 1)
                .map(|t| &t[0])
                .collect();
            one.sort();
            // Two that agree outweigh a third: one wrong number is a slip.
            if let Some(pair) = one.windows(2).find(|p| p[0].0 == p[1].0) {
                one = vec![pair[0]];
            }
            one.dedup_by_key(|(tmdb, _)| *tmdb);
            match one[..] {
                [(tmdb, item)] => Identity::Found {
                    tmdb: *tmdb,
                    item: item.clone(),
                },
                [] if told.iter().all(Vec::is_empty) => Identity::Unknown,
                [] => Identity::Unclear("one of its numbers stands for several series".into()),
                _ => Identity::Unclear("its numbers stand for different series".into()),
            }
        })
        .collect();
    // Two series with one number: it belongs to the one Wikidata names by
    // TVmaze's own number, if that is one.
    let mut owners: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, identity) in found.iter().enumerate() {
        if let Identity::Found { tmdb, .. } = identity {
            owners.entry(*tmdb).or_default().push(i);
        }
    }
    for (tmdb, owners) in owners.iter().filter(|(_, o)| o.len() > 1) {
        let named = |i: &&usize| {
            let own = says(&by_maze, Some(shows[**i].id));
            own.iter().any(|(t, _)| t == tmdb)
        };
        let named: Vec<usize> = owners.iter().filter(named).copied().collect();
        for i in owners {
            if named.len() != 1 || named[0] != *i {
                found[*i] = Identity::Unclear("another series has the same number".into());
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(id: u32, imdb: Option<u32>, tvdb: Option<u32>) -> Listed {
        Listed {
            id,
            imdb,
            tvdb,
            ..Listed::default()
        }
    }

    fn link(tmdb: u64, maze: Option<u32>, imdb: Option<u32>, tvdb: Option<u32>) -> Link {
        Link {
            item: format!("Q{tmdb}"),
            tmdb,
            maze,
            imdb,
            tvdb,
        }
    }

    #[test]
    fn numbers_are_used_only_where_they_agree() {
        let shows = [
            show(1, Some(11), None),
            show(2, Some(12), Some(22)),
            show(3, Some(13), Some(23)),
            show(4, None, None),
            show(5, Some(15), None),
            show(6, Some(16), Some(26)),
        ];
        let links = [
            link(100, Some(1), Some(11), None),
            link(200, None, Some(12), Some(22)),
            // The original by IMDb's number, the remake by TheTVDB's.
            link(300, None, Some(13), None),
            link(301, None, None, Some(23)),
            link(500, None, Some(15), None),
            link(501, None, Some(15), None),
            // Two of its numbers agree, and the third is of its sequel.
            link(600, Some(6), Some(16), None),
            link(601, None, None, Some(26)),
        ];
        let shows: Vec<&Listed> = shows.iter().collect();
        let found = resolve(&shows, &links);
        assert!(matches!(found[0], Identity::Found { tmdb: 100, .. }));
        assert!(matches!(found[1], Identity::Found { tmdb: 200, .. }));
        assert!(matches!(found[2], Identity::Unclear(_)));
        assert_eq!(found[3], Identity::Unknown);
        assert!(matches!(found[4], Identity::Unclear(_)));
        assert!(matches!(found[5], Identity::Found { tmdb: 600, .. }));
    }

    #[test]
    fn one_number_never_opens_two_series() {
        let shows = [
            show(1, Some(11), None),
            show(2, Some(12), None),
            show(3, Some(13), None),
            show(4, Some(14), None),
        ];
        let links = [
            link(100, Some(1), Some(11), None),
            link(100, None, Some(12), None),
            link(200, None, Some(13), None),
            link(200, None, Some(14), None),
        ];
        let shows: Vec<&Listed> = shows.iter().collect();
        let found = resolve(&shows, &links);
        assert!(matches!(found[0], Identity::Found { tmdb: 100, .. }));
        for other in &found[1..] {
            assert!(matches!(other, Identity::Unclear(_)), "{found:?}");
        }
    }
}
