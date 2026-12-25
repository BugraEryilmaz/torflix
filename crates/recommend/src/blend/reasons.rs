//! Why a series is suggested: the titles of the history that speak for it, and
//! what it has in common with them.

use super::*;

/// Reasons kept of each suggestion, for a shelf to choose from.
const REASONS: usize = 8;

impl Blend<'_> {
    /// What it has in common with a title of the history of that name, if it is
    /// like it.
    pub fn related(&self, i: usize, name: &str) -> Option<Because> {
        let own = |past: &Past| self.name(past) == name && self.likeness(i, past) >= 0.9;
        let past = self.past.iter().position(own)?;
        self.said(i, past, 1.)
    }

    /// The same as [`Self::because`] where a card may say it by itself, if it
    /// has something to say. On a shelf that is named after the title it is
    /// enough that it is so.
    fn said(&self, at: usize, past: usize, strength: f32) -> Option<Because> {
        let own = self.kinds_of(&self.past[past]);
        let mut because = self.because(at, past, strength);
        if !kinds::is_worth_saying(own, kinds_of(self.index.show(at))) {
            because.kind = None;
        }
        (because.kind.is_some() || because.shared.is_some()).then_some(because)
    }

    /// Something certain that a series shares with a title that was liked, the
    /// one liked most first.
    pub fn in_common(&self, i: usize) -> Option<(&'static str, String)> {
        let liked = self.past.iter().filter(|p| p.weight > 0.);
        let mut some: Vec<(f32, &str, &Past)> = liked
            .filter_map(|past| {
                let what = self.shared(i, past.at?).next()?;
                Some((past.weight * past.fresh, what, past))
            })
            .collect();
        some.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (_, _, past) = some.first()?;
        Some((self.shared(i, past.at?).next()?, self.name(past)))
    }

    pub(super) fn tell(&self, at: usize) -> Found {
        let show = self.index.show(at);
        let (steps, sure) = (self.kin.row(at), self.kin.sure(at));
        let linear = self.linear.get(&at);
        let mut kin: Option<(f32, String)> = None;
        let mut because: Vec<Because> = self
            .past
            .iter()
            .enumerate()
            .filter(|(_, past)| past.weight > 0.)
            .filter_map(|(i, past)| {
                let (step, sure) = (*steps.get(i)?, *sure.get(i)?);
                let linear = linear.map_or(0., |l| l[i]);
                // The two are alike by what they are, or people who like the
                // one like the other.
                let fans = step >= ALIKE / 2. && linear >= 0.4;
                // It takes a while to compare all of them, and those that are
                // of one finer kind may well be alike all the same.
                let finer = || kinds::common(self.kinds_of(past), kinds_of(show));
                let own = match step >= ALIKE / 2. || finer().telling > 0 {
                    true => self.likeness(at, past),
                    false => 0.,
                };
                // Of two that say as much the later one is what they watch.
                let strength = past.weight.clamp(0.5, 2.).sqrt()
                    * (0.6 + 0.4 * past.fresh)
                    * ((step - ALIKE / 2.).max(0.) * sure * sure + 0.5 * linear + 0.5 * own);
                // Who says that two are alike says in what.
                let alike = (own >= 1.).then(|| self.said(at, i, strength));
                let alike = alike.flatten();
                if own >= 1. && alike.is_none() {
                    let what = self.because(at, i, strength).kind;
                    let more = what.filter(|_| kin.as_ref().is_none_or(|(s, _)| strength > *s));
                    kin = more.map(|what| (strength, what)).or(kin.take());
                }
                alike.or_else(|| {
                    fans.then(|| Because {
                        name: self.name(past),
                        strength,
                        tie: Tie::Audience,
                        shared: None,
                        kind: None,
                    })
                })
            })
            .filter(|b| !b.name.is_empty())
            .collect();
        because.sort_by(|a, b| {
            b.strength
                .total_cmp(&a.strength)
                .then_with(|| a.name.cmp(&b.name))
        });
        if let Some(before) = self.next.get(&at) {
            // That says it all.
            let name = self.history[*before].name.clone();
            because.retain(|b| b.name != name);
            let most = because.first().map_or(1., |b| b.strength);
            because.insert(
                0,
                Because {
                    shared: Some(crate::shelves::goes_on(&name)),
                    name,
                    strength: 2. * most,
                    tie: Tie::Alike,
                    kind: None,
                },
            );
        }
        because.truncate(REASONS);
        let mut missing = Vec::new();
        let mut lacks = |is: bool, what: &str| {
            if is {
                missing.push(what.to_owned());
            }
        };
        lacks(
            self.modelled && self.model[at].is_none(),
            "the model does not know it",
        );
        lacks(!self.index.has_vector(at), "no description to compare");
        lacks(show.told != Told::Researched, "not researched");
        lacks(show.creators.is_empty(), "makers unknown");
        lacks(show.rating.is_none(), "no rating");
        Found {
            at,
            value: self.value[at],
            because,
            kin: kin.map(|(_, what)| what),
            note: None,
            detail: Detail {
                from: self.found.get(&at).cloned().unwrap_or_default(),
                parts: self
                    .parts(at)
                    .into_iter()
                    .chain([("poor", self.poor(at) * self.spread.0)])
                    .map(|(n, v)| (n.to_owned(), v))
                    .collect(),
                missing,
            },
        }
    }

    /// Being like a title of the history, by the place of that among those
    /// that say something, with what the two have in common.
    pub fn because(&self, at: usize, past: usize, strength: f32) -> Because {
        let (show, past) = (self.index.show(at), &self.past[past]);
        let own = past.at.map(|own| self.index.show(own));
        // Of a documentary or a contest those are as often who presents it.
        let maker = own.filter(|own| is_told(own) && is_told(show));
        let maker = maker.is_some_and(|own| own.creators.iter().any(|n| show.creators.contains(n)));
        let name = self.name(past);
        // Of what kind both are says it better, where that is known, and what a
        // word means in a comedy it does not mean elsewhere.
        let finer = kinds::common(self.kinds_of(past), kinds_of(show)).known;
        let comic = |show: &Show| show.genres.iter().any(|g| g == "Comedy");
        let both: Vec<&str> = match (past.at, own) {
            (Some(at_own), Some(own)) if !finer && comic(own) == comic(show) => {
                self.shared(at, at_own).take(2).collect()
            }
            _ => Vec::new(),
        };
        let shared = match both.is_empty() {
            true => maker.then(|| format!("From a maker of {name}")),
            false => Some(format!("The {} of {name}", both.join(" and "))),
        };
        let film = || {
            kinds::said_or(self.kinds_of(past), kinds_of(show), || {
                let by_genre = kind(self.films.get(&past.history)?.genres, &show.genres);
                by_genre.filter(|kind| is_a_kind(kind))
            })
        };
        Because {
            name,
            strength,
            tie: Tie::Alike,
            shared,
            kind: own.map_or_else(film, |own| kind_of(own, show)),
        }
    }

    /// The traits two series share that are certain of both.
    fn shared(&self, a: usize, b: usize) -> impl Iterator<Item = &'static str> {
        self.index.show(a).traits.iter().filter_map(move |term| {
            let term = &traits::TERMS[traits::find(term)?];
            let both = self.index.is_about(a, term.id) && self.index.is_about(b, term.id);
            let says = !crate::subjects::VARIED.contains(&term.id);
            (both && says).then_some(term.said)
        })
    }

    /// The name of a title of the history.
    pub(super) fn name(&self, past: &Past) -> String {
        match (self.history[past.history].name.as_str(), past.at) {
            // What another device sent has no name of its own here.
            ("", Some(at)) => self.index.show(at).name.clone(),
            (name, _) => name.to_owned(),
        }
    }
}
