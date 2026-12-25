//! What series have in common by their facts: genres, terms, makers, cast,
//! language, country, form and time. What many share counts for little.

use std::collections::HashMap;

use crate::Described;
use crate::index::Show;
use crate::words::plain_name;

/// How much each kind of fact counts beside its rarity.
const GROUPS: [f32; 8] = [1., 1., 1.2, 0.6, 0.8, 0.4, 0.5, 0.4];

pub struct Features {
    places: HashMap<String, u32>,
    /// Where the features of each series begin, in order.
    starts: Vec<u32>,
    ids: Vec<u32>,
    /// Per series and feature, scaled so that a series is one long.
    weights: Vec<f32>,
    /// Per feature: what it counts for before that.
    rarity: Vec<f32>,
}

fn group(name: &str) -> usize {
    let groups = [
        "genre", "trait", "made", "cast", "language", "country", "form", "era",
    ];
    let own = name.split(':').next().unwrap_or_default();
    groups.iter().position(|g| *g == own).unwrap_or(0)
}

fn names(show: &Show) -> Vec<String> {
    let mut names = facts(&show.described());
    names.extend(show.traits.iter().map(|t| format!("trait:{t}")));
    names.extend(show.countries.iter().map(|c| format!("country:{c}")));
    names.push(format!("form:{}", show.form));
    names
}

fn facts(told: &Described) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    names.extend(told.genres.iter().map(|g| format!("genre:{g}")));
    names.extend(
        told.makers
            .iter()
            .map(|p| format!("made:{}", plain_name(p))),
    );
    names.extend(told.cast.iter().map(|p| format!("cast:{}", plain_name(p))));
    if !told.language.is_empty() {
        names.push(format!("language:{}", told.language));
    }
    if let Some(year) = told.year {
        names.push(format!("era:{}", year / 10 * 10));
    }
    names
}

impl Features {
    pub fn of(shows: &[Show]) -> Self {
        let mut places: HashMap<String, u32> = HashMap::new();
        let mut count: Vec<u32> = Vec::new();
        let mut groups: Vec<usize> = Vec::new();
        let (mut starts, mut ids) = (vec![0u32], Vec::new());
        for show in shows {
            let mut own: Vec<u32> = names(show)
                .into_iter()
                .map(|name| {
                    *places.entry(name).or_insert_with_key(|name| {
                        count.push(0);
                        groups.push(group(name));
                        count.len() as u32 - 1
                    })
                })
                .collect();
            own.sort_unstable();
            own.dedup();
            own.iter().for_each(|f| count[*f as usize] += 1);
            ids.extend(own);
            starts.push(ids.len() as u32);
        }
        let all = shows.len().max(1) as f32;
        let rarity: Vec<f32> = count
            .iter()
            .zip(&groups)
            .map(|(n, g)| GROUPS[*g] * (1. + all / *n as f32).ln().min(7.))
            .collect();
        let mut weights: Vec<f32> = ids.iter().map(|f| rarity[*f as usize]).collect();
        for ends in starts.windows(2) {
            let own = &mut weights[ends[0] as usize..ends[1] as usize];
            let long = own.iter().map(|w| w * w).sum::<f32>().sqrt().max(1e-6);
            own.iter_mut().for_each(|w| *w /= long);
        }
        Self {
            places,
            starts,
            ids,
            weights,
            rarity,
        }
    }

    fn own(&self, show: usize) -> impl Iterator<Item = (u32, f32)> + '_ {
        let part = self.starts[show] as usize..self.starts[show + 1] as usize;
        let ids = self.ids[part.clone()].iter().copied();
        ids.zip(self.weights[part].iter().copied())
    }

    /// Nothing wanted yet.
    pub fn empty(&self) -> Vec<f32> {
        vec![0.; self.rarity.len()]
    }

    pub fn want(&self, show: usize, weight: f32, wants: &mut [f32]) {
        for (f, w) in self.own(show) {
            wants[f as usize] += weight * w;
        }
    }

    /// What a title that is not in the index has of the features there are,
    /// in order, scaled as a series is. `about` are the terms of what it is
    /// about.
    pub fn told(&self, told: &Described, about: &[&str]) -> Vec<(u32, f32)> {
        let mut names = facts(told);
        names.extend(about.iter().map(|t| format!("trait:{t}")));
        let some = names.iter().filter_map(|n| self.places.get(n).copied());
        let mut some: Vec<(u32, f32)> = some.map(|f| (f, self.rarity[f as usize])).collect();
        some.sort_unstable_by_key(|(f, _)| *f);
        some.dedup_by_key(|(f, _)| *f);
        let long = some.iter().map(|(_, r)| r * r).sum::<f32>().sqrt();
        some.iter_mut().for_each(|(_, r)| *r /= long.max(1e-6));
        some
    }

    /// The same for a title that is not in the index.
    pub fn want_told(&self, told: &Described, about: &[&str], weight: f32, wants: &mut [f32]) {
        for (f, w) in self.told(told, about) {
            wants[f as usize] += weight * w;
        }
    }

    pub fn score(&self, show: usize, wants: &[f32]) -> f32 {
        self.own(show).map(|(f, w)| w * wants[f as usize]).sum()
    }

    /// From 0 for nothing in common to 1 for the same facts.
    pub fn alike(&self, a: usize, b: usize) -> f32 {
        both(self.own(a), self.own(b))
    }

    pub fn alike_told(&self, a: usize, told: &[(u32, f32)]) -> f32 {
        both(self.own(a), told.iter().copied())
    }
}

fn both(a: impl Iterator<Item = (u32, f32)>, b: impl Iterator<Item = (u32, f32)>) -> f32 {
    let (mut a, mut b) = (a.peekable(), b.peekable());
    let mut sum = 0.;
    while let (Some((x, v)), Some((y, w))) = (a.peek(), b.peek()) {
        match x.cmp(y) {
            std::cmp::Ordering::Less => drop(a.next()),
            std::cmp::Ordering::Greater => drop(b.next()),
            std::cmp::Ordering::Equal => {
                sum += v * w;
                a.next();
                b.next();
            }
        }
    }
    sum
}
