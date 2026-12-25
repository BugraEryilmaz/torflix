//! What a history is about, as a few interests, and what is usual in it.

use super::*;

/// How alike two series of one interest are at least.
const CLOSE: f32 = 0.22;
/// Interests a history is drawn together into, at most.
const INTERESTS: usize = 8;

/// Several titles of the history that are about the same.
pub(super) struct Theme {
    pub centre: Vec<f32>,
    pub weight: f32,
}

/// How much a series is what a viewer watches by its language, its time and
/// its form: 0 for the most usual, less for what is not. A short history
/// says little of what is usual, and then what most people watch counts.
pub(super) struct Habit<'a> {
    index: &'a Index,
    /// Per language and per form, by its number.
    languages: Vec<f32>,
    forms: Vec<f32>,
    /// The year from which on nearly all of it is.
    from: f32,
}

impl<'a> Habit<'a> {
    pub fn of(index: &'a Index, liked: &[usize]) -> Self {
        /// Titles that what most people watch counts for.
        const USUAL: f32 = 3.;
        const OLD: f32 = 1995.;
        let shares = |kinds: &Kinds| {
            let mut shares: Vec<f32> = kinds.usual.iter().map(|v| USUAL * v).collect();
            for at in liked {
                shares[usize::from(kinds.of[*at])] += 1.;
            }
            let most = shares.iter().copied().fold(1e-6, f32::max);
            let faint = |v: &mut f32| *v = (*v / most).ln().clamp(-3., 0.);
            shares.iter_mut().for_each(faint);
            shares
        };
        let mut years: Vec<f32> = liked
            .iter()
            .filter_map(|at| Some(index.show(*at).year()? as f32))
            .collect();
        years.extend([OLD; 2]);
        years.sort_by(f32::total_cmp);
        Self {
            languages: shares(&index.languages),
            forms: shares(&index.forms),
            index,
            from: years[years.len() / 10],
        }
    }

    pub fn fits(&self, at: usize) -> f32 {
        let index = self.index;
        let language = self.languages[usize::from(index.languages.of[at])];
        let form = self.forms[usize::from(index.forms.of[at])];
        let year = index.show(at).year().map_or(self.from, |y| y as f32);
        let old = ((self.from - year) / 10.).clamp(0., 3.);
        language + 0.5 * form - old
    }
}

/// Draw liked series together where they are about the same. A history of a
/// few stays as it is: each is an interest of its own.
pub(super) fn themes(liked: &[Liked]) -> Vec<Theme> {
    let mut order: Vec<&Liked> = liked
        .iter()
        .filter(|l| l.vector.iter().any(|v| *v != 0.))
        .collect();
    order.sort_by(|a, b| b.weight.total_cmp(&a.weight).then(a.at.cmp(&b.at)));
    let nearest = |centres: &[Vec<f32>], v: &[f32]| {
        let all = centres.iter().map(|c| dot(c, v)).enumerate();
        all.max_by(|a, b| a.1.total_cmp(&b.1))
    };
    let mut centres: Vec<Vec<f32>> = Vec::new();
    for l in &order {
        match nearest(&centres, &l.vector) {
            Some((_, near)) if near >= CLOSE || centres.len() == INTERESTS => {}
            _ => centres.push(l.vector.clone()),
        }
    }
    let mut members: Vec<Vec<&Liked>> = Vec::new();
    for _ in 0..4 {
        members = vec![Vec::new(); centres.len()];
        for l in &order {
            if let Some((c, _)) = nearest(&centres, &l.vector) {
                members[c].push(l);
            }
        }
        for (centre, members) in centres.iter_mut().zip(&members) {
            if members.is_empty() {
                continue;
            }
            let mut sum = vec![0f32; centre.len()];
            for l in members {
                sum.iter_mut()
                    .zip(&l.vector)
                    .for_each(|(s, v)| *s += l.weight * v);
            }
            *centre = unit(sum);
        }
    }
    let some = centres.into_iter().zip(members);
    some.filter(|(_, m)| !m.is_empty())
        .map(|(centre, members)| Theme {
            weight: members.iter().map(|l| l.weight).sum(),
            centre,
        })
        .collect()
}
