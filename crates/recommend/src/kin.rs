//! How much series are like each title of a history, next to how much others
//! are. Some titles are a little like everything: a plain measure would name
//! them on every card and gather unlike things around them. Here likeness is
//! counted in steps from what is usual for each title of the history, so it
//! says what is special about the two.

use std::collections::HashMap;

use crate::blend::side_by_side;
use crate::index::Index;
use crate::model::{Small, dot};

/// How much each way of telling likeness counts: by what the descriptions
/// say, by facts, and by who watches them, where a model knows both.
const BY: [f32; 3] = [1., 0.8, 1.2];
/// From how much on each says by itself that two titles are alike: a step
/// from what is usual can still be next to nothing. Of who watches them only
/// steps can be told, so there it is one of those.
const ENOUGH: [f32; 3] = [0.35, 0.3, 2.5];
/// The same for facts where they are all there is to go by, as of a film.
const FACTS_ALONE: f32 = 0.5;
/// From how many steps on two titles are alike, and clearly so.
pub(crate) const ALIKE: f32 = 0.8;
pub(crate) const CLEARLY: f32 = 1.2;

/// A title of the history that says something of the taste.
#[derive(Clone, Debug, Default)]
pub(crate) struct Past {
    /// Its place in the history.
    pub history: usize,
    /// How much it was liked, or below zero disliked.
    pub weight: f32,
    /// How much of the taste it still is, from 1 for one watched today.
    pub fresh: f32,
    /// How much it is of what was watched in these months.
    pub lately: f32,
    /// Its place in the index, if it has one.
    pub at: Option<usize>,
    /// What it is about, who it is watched by, and its facts, as far as each
    /// is known.
    pub vector: Small,
    pub audience: Vec<f32>,
    pub facts: Vec<(u32, f32)>,
}

pub(crate) struct Kin {
    rows: HashMap<usize, usize>,
    width: usize,
    steps: Vec<f32>,
    /// How sure it is that there is a likeness at all, up to 1.
    sure: Vec<f32>,
}

impl Kin {
    /// Compare the series at `places` with the history.
    pub fn of(
        index: &Index,
        places: &[usize],
        past: &[Past],
        audience: impl Fn(usize) -> Option<Vec<f32>> + Sync,
    ) -> Self {
        let width = past.len();
        let mut sum = vec![0f32; places.len() * width];
        let mut by = vec![0f32; places.len() * width];
        let mut sure = vec![0f32; places.len() * width];
        let features = index.features();
        let crowds = side_by_side(places.len(), |r| audience(places[r]));
        // Per title of the history: what each way adds, by how much, and how
        // sure it is, for each place.
        let column = |c: usize| {
            let title = &past[c];
            let mut own = vec![(0f32, 0f32, 0f32); places.len()];
            let about = |r: usize| {
                let known = !title.vector.is_empty() && index.has_vector(places[r]);
                known.then(|| index.like(places[r], &title.vector))
            };
            let facts = |r: usize| match title.at {
                Some(at) => Some(features.alike(places[r], at)),
                None => {
                    (!title.facts.is_empty()).then(|| features.alike_told(places[r], &title.facts))
                }
            };
            let crowd = |r: usize| {
                let own = crowds[r].as_ref().filter(|_| !title.audience.is_empty())?;
                Some(dot(own, &title.audience))
            };
            let ways: [&dyn Fn(usize) -> Option<f32>; 3] = [&about, &facts, &crowd];
            for ((way, weight), enough) in ways.into_iter().zip(BY).zip(ENOUGH) {
                let values: Vec<Option<f32>> = (0..places.len())
                    // A title says nothing of how usual it is to be like it.
                    .map(|r| way(r).filter(|_| title.at != Some(places[r])))
                    .collect();
                let enough = match title.at {
                    None if enough == ENOUGH[1] => FACTS_ALONE,
                    _ => enough,
                };
                let some = || values.iter().flatten();
                let n = some().count() as f32;
                if n < 2. {
                    continue;
                }
                let mean = some().sum::<f32>() / n;
                let spread = (some().map(|v| (v - mean).powi(2)).sum::<f32>() / n).sqrt();
                for (r, value) in values.iter().enumerate() {
                    if let Some(value) = value {
                        let step = ((value - mean) / spread.max(0.02)).clamp(-2., 5.);
                        let (sum, by, sure) = &mut own[r];
                        *sum += weight * step;
                        *by += weight;
                        let own = if enough < 1. { *value } else { step };
                        *sure = sure.max((own / enough).min(1.));
                    }
                }
            }
            own
        };
        for (c, own) in side_by_side(width, column).into_iter().enumerate() {
            for (r, (step, weight, certain)) in own.into_iter().enumerate() {
                let at = r * width + c;
                (sum[at], by[at], sure[at]) = (step, weight, certain);
            }
        }
        for (sum, by) in sum.iter_mut().zip(&by) {
            *sum /= by.max(BY[1]);
        }
        Self {
            rows: places.iter().enumerate().map(|(r, at)| (*at, r)).collect(),
            width,
            steps: sum,
            sure,
        }
    }

    fn of_row<'a>(&self, all: &'a [f32], at: usize) -> &'a [f32] {
        match self.rows.get(&at) {
            Some(r) => &all[r * self.width..(r + 1) * self.width],
            None => &[],
        }
    }

    /// How a series compares with each title of the history, in their order.
    pub fn row(&self, at: usize) -> &[f32] {
        self.of_row(&self.steps, at)
    }

    /// How sure each of these is.
    pub fn sure(&self, at: usize) -> &[f32] {
        self.of_row(&self.sure, at)
    }
}

/// Titles of a history that belong together.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Places among the titles that say something, the most telling first.
    pub(crate) members: Vec<usize>,
    /// How much of the taste it is, all of them 1 together.
    pub share: f32,
}

impl Group {
    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }
}

/// How alike the titles of a group are on average, at least.
const TOGETHER: f32 = 0.8;

/// Put the liked series of a history together where each is like the others,
/// the nearest first, until nothing left is near enough. What is like
/// nothing else stays by itself.
pub(crate) fn groups(past: &[Past], kin: &Kin, line: impl Fn(usize) -> String) -> Vec<Group> {
    let mut each: Vec<Vec<usize>> = (0..past.len())
        .filter(|i| past[*i].weight > 0. && past[*i].at.is_some_and(|at| !kin.row(at).is_empty()))
        .map(|i| vec![i])
        .collect();
    let like = |a: usize, b: usize| {
        let of = |a: usize, b: usize| past[a].at.map_or(0., |at| kin.row(at)[b]);
        (of(a, b) + of(b, a)) / 2.
    };
    // Sums over all pairs of two groups, which add up as groups are joined.
    let n = each.len();
    let mut sums: Vec<Vec<f32>> = (0..n)
        .map(|a| (0..n).map(|b| like(each[a][0], each[b][0])).collect())
        .collect();
    loop {
        let mut best: Option<(f32, usize, usize)> = None;
        for a in 0..each.len() {
            for b in 0..a {
                let near = sums[a][b] / (each[a].len() * each[b].len()) as f32;
                if near >= TOGETHER && best.is_none_or(|(most, ..)| near > most) {
                    best = Some((near, a, b));
                }
            }
        }
        let Some((_, a, b)) = best else { break };
        // `a` comes after `b`, so taking it out leaves `b` where it is. The
        // last one takes its place, in every list alike.
        let (gone, mut own) = (each.swap_remove(a), sums.swap_remove(a));
        own.swap_remove(a);
        for (c, row) in sums.iter_mut().enumerate() {
            row.swap_remove(a);
            row[b] += own[c];
        }
        for (sum, own) in sums[b].iter_mut().zip(&own) {
            *sum += own;
        }
        each[b].extend(gone);
    }
    let now = |m: &usize| past[*m].weight * past[*m].fresh;
    let weight = |members: &[usize]| members.iter().map(now).sum::<f32>();
    let all: f32 = each.iter().map(|m| weight(m)).sum();
    let mut found: Vec<Group> = each
        .into_iter()
        .map(|mut members| {
            let telling = |m: usize| {
                let others = members.iter().filter(|o| **o != m);
                let near: f32 = others.map(|o| like(m, *o)).sum();
                near / members.len() as f32 + past[m].weight.min(2.) * past[m].fresh
            };
            let mut order: Vec<(f32, usize)> = members.iter().map(|m| (telling(*m), *m)).collect();
            order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            // The second is the one most like the first of all, but not a
            // part of the same line, which would say nothing more.
            if order.len() > 2 {
                let first = order[0].1;
                let near = |(t, m): &(f32, usize)| {
                    let same = line(*m) == line(first);
                    like(first, *m) + 0.5 * t - if same { 9. } else { 0. }
                };
                order[1..].sort_by(|a, b| near(b).total_cmp(&near(a)).then(a.1.cmp(&b.1)));
            }
            members = order.into_iter().map(|(_, m)| m).collect();
            Group {
                share: weight(&members) / all.max(1e-6),
                members,
            }
        })
        .collect();
    found.sort_by(|a, b| b.share.total_cmp(&a.share).then(a.members.cmp(&b.members)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IndexAbout, Show};

    /// Series by what they are about, on three sides.
    fn index(of: &[[f32; 3]]) -> Index {
        let show = |i: usize| Show {
            tmdb: Some(i as u64 + 1),
            name: format!("Show {i}"),
            ..Show::default()
        };
        let shows: Vec<Show> = (0..of.len()).map(show).collect();
        let vectors: Vec<Vec<f32>> = of.iter().map(|v| v.to_vec()).collect();
        let about = IndexAbout {
            dims: 3,
            ..IndexAbout::default()
        };
        Index::read(&Index::pack(about, &shows, &vectors).unwrap()).unwrap()
    }

    fn past(index: &Index, at: usize) -> Past {
        Past {
            history: at,
            weight: 1.,
            fresh: 1.,
            at: Some(at),
            vector: Small::of(&index.vector(at)),
            ..Past::default()
        }
    }

    #[test]
    fn a_title_a_little_like_everything_is_no_ones_likeness() {
        // The first is near the middle of all, the second to one side.
        let mut all = vec![[1., 1., 1.], [9., 1., 0.]];
        all.extend([[8., 0., 1.], [9., 0., 0.]]);
        all.extend((0..20).map(|i| [1., (i % 5) as f32, (i % 7) as f32]));
        let index = index(&all);
        let past = [past(&index, 0), past(&index, 1)];
        let places: Vec<usize> = (0..all.len()).collect();
        let kin = Kin::of(&index, &places, &past, |_| None);
        for near in [2, 3] {
            let row = kin.row(near);
            assert!(row[1] > ALIKE && row[1] > row[0] + 1., "{row:?}");
        }
        assert!(kin.row(99).is_empty());
    }

    #[test]
    fn liked_titles_come_together_by_what_they_have_in_common() {
        let mut all = vec![[9., 0., 0.], [8., 1., 0.], [9., 0., 1.]];
        all.extend([[0., 9., 0.], [0., 8., 1.], [1., 9., 0.]]);
        all.extend([[0., 0., 9.]]);
        all.extend((0..30).map(|i| [(i % 3) as f32, (i % 5) as f32, (i % 7) as f32]));
        let index = index(&all);
        let mut history: Vec<Past> = (0..7).map(|at| past(&index, at)).collect();
        history[3].weight = 2.;
        let places: Vec<usize> = (0..all.len()).collect();
        let kin = Kin::of(&index, &places, &history, |_| None);
        let found = groups(&history, &kin, |m| format!("line {m}"));
        let sorted = |g: &Group| {
            let mut members = g.members.clone();
            members.sort_unstable();
            members
        };
        let members: Vec<_> = found.iter().map(sorted).collect();
        assert_eq!(members, [vec![3, 4, 5], vec![0, 1, 2], vec![6]]);
        assert_eq!(found[0].members[0], 3, "the one liked most leads");
        // What was watched years ago is less of the taste.
        history[3..6].iter_mut().for_each(|p| p.fresh = 0.4);
        let old = groups(&history, &kin, |m| format!("line {m}"));
        assert_eq!(sorted(&old[0]), [0, 1, 2]);
        assert!((found.iter().map(|g| g.share).sum::<f32>() - 1.).abs() < 1e-5);
    }
}
