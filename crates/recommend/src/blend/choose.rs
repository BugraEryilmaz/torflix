//! What goes on a shelf, of all that was found: the best of it, not all of one
//! kind, and for some shelves what is like one title or like none.

use std::collections::HashSet;

use super::*;

/// How alike a series and the title a shelf is named after are at least. More
/// is asked than of a card, which says as well what the two have in common.
const VERY: f32 = 1.1;
/// How much less it is where of the two only the one that the shelf is named
/// after is known to be of a finer kind.
const UNSORTED: f32 = 0.2;
/// How much being more like it brings a series forward there.
const ALIKE_FIRST: f32 = 0.8;
/// Titles of an interest its shelf can be named after, the most telling first.
const LEADING: usize = 6;
/// Series that make a shelf worth its two names.
const ENOUGH: usize = 12;
/// A genre may have this much of a shelf, however little of the history.
const USUAL: f32 = 0.25;

impl Blend<'_> {
    /// What a shelf of a group is named after, and how much each of the `free`
    /// series belongs on it. Whoever sees a name there expects something like
    /// it, and of two names something like both: a second one is given only if
    /// the two are alike, and enough is like them both. It is not named after
    /// what is like the names of the shelves in `had`.
    pub fn interest(
        &self,
        group: &Group,
        had: &[Interest],
        free: impl Fn(usize) -> bool,
    ) -> Interest {
        let named = |m: usize| {
            let at = self.past[m].at;
            let mut had = had.iter().flat_map(|one| &one.leads);
            had.any(|lead| {
                *lead == m || at.is_some_and(|at| self.likeness(at, &self.past[*lead]) >= 1.)
            })
        };
        let mut titles: Vec<(usize, String, story::Named)> = Vec::new();
        for m in group.members.iter().filter(|m| !named(**m)) {
            let name = self.name(&self.past[*m]);
            let line = story::Named::of(&name);
            if !name.is_empty() && !titles.iter().any(|(.., other)| other.same_line(&line)) {
                titles.push((*m, name, line));
            }
        }
        titles.truncate(LEADING);
        let open = self.found.keys().copied();
        let mut open: Vec<usize> = open.filter(|i| free(*i)).collect();
        open.sort_unstable();
        // How much each of them is like each title.
        let likes: Vec<Vec<f32>> = side_by_side(open.len(), |n| {
            let show = self.index.show(open[n]);
            let own = (kinds_of(show), &show.genres[..]);
            let of = |m: usize| {
                let lead = &self.past[m];
                let told = lead.at.is_none_or(|at| is_told(self.index.show(at)));
                let name = (self.kinds_of(lead), self.genres_of(lead));
                // Where the finer kinds of only one are known it takes more.
                let sorted = name.0.is_empty() || !own.0.is_empty();
                let kept = belongs(name, own) && (!sorted || kinds::keeps_to(name.0, own.0));
                if told != is_told(show) || !kept {
                    return 0.;
                }
                let alike = self.likeness(open[n], lead) - if sorted { 0. } else { UNSORTED };
                let alike = match kinds::is_first(name.0, own.0) || !sorted {
                    true => alike,
                    false => alike - kinds::ASIDE,
                };
                // Whoever wonders why it is there is told what the two share.
                let told = || {
                    let says = self.because(open[n], m, 1.);
                    says.kind.is_some() || says.shared.is_some()
                };
                match alike >= 1. && told() {
                    true => alike,
                    false => 0.,
                }
            };
            titles.iter().map(|(m, ..)| of(*m)).collect()
        });
        let of = |after: &[usize], alike: &dyn Fn(&[f32]) -> Option<f32>| {
            let near = open.iter().zip(&likes);
            let near = near.filter_map(|(i, likes)| Some((*i, alike(likes)?)));
            Interest {
                names: after.iter().map(|n| titles[*n].1.clone()).collect(),
                leads: after.iter().map(|n| titles[*n].0).collect(),
                near: near.collect(),
            }
        };
        let mut best = Interest::default();
        for (n, (one, ..)) in titles.iter().enumerate() {
            let alone = of(&[n], &|likes| (likes[n] >= VERY).then_some(likes[n]));
            // The first title that fills a shelf leads: it says most.
            if alone.near.len() >= ENOUGH {
                let others = titles.iter().enumerate().filter(|(m, (two, ..))| {
                    let place = self.past[*two].at;
                    *m != n && place.is_some_and(|at| self.likeness(at, &self.past[*one]) >= 1.)
                });
                let pairs = others.map(|(m, _)| {
                    of(&[n, m], &|likes| {
                        let both = likes[n].min(likes[m]);
                        (likes[n] >= VERY && both >= 1.).then_some(both)
                    })
                });
                let pair = pairs.max_by_key(|p| p.near.len());
                return pair.filter(|p| p.near.len() >= ENOUGH).unwrap_or(alone);
            }
            if alone.near.len() > best.near.len() {
                best = alone;
            }
        }
        best
    }

    /// What a series is worth on the shelf of an interest. What is widely
    /// known comes first, so that the shelf is told by what stands there.
    pub fn of_interest(&self, i: usize, group: &Group, alike: f32) -> f32 {
        let fame = f32::from(self.index.show(i).fame) / 50. - 1.;
        0.5 * self.near(i, group) + ALIKE_FIRST * alike.min(2.) + self.beside(i) + 0.5 * fame
    }

    /// How alike two series are, to keep a shelf from being all the same.
    fn alike(&self, a: usize, b: usize) -> f32 {
        let facts = self.index.features().alike(a, b);
        match self.index.has_vector(a) && self.index.has_vector(b) {
            true => 0.6 * self.index.near(a, b) + 0.4 * facts,
            false => facts,
        }
    }

    /// The best of the candidates by `value`, counted in steps, each a step
    /// down for being like one already taken or of the same `line`, and on a
    /// `mixed` shelf for being of a genre that already has its share.
    pub fn choose(
        &self,
        count: usize,
        mixed: bool,
        value: impl Fn(usize) -> Option<f32>,
        line: impl Fn(&Show) -> String,
    ) -> Vec<Found> {
        struct Open<'s> {
            at: usize,
            value: f32,
            alike: f32,
            same: f32,
            /// How many of those taken it was compared with.
            compared: usize,
            /// The genres that tell something of it, and its finer kinds, by
            /// their place among those of all.
            genres: Vec<usize>,
            line: String,
            people: HashSet<&'s str>,
        }
        let some = self.found.keys().filter_map(|i| Some((*i, value(*i)?)));
        let mut pool: Vec<(usize, f32)> = some.collect();
        pool.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        pool.truncate(4 * count);
        // What each is, and how much of the taste that is.
        let mut genres: Vec<(&str, f32)> = Vec::new();
        let leaning = &self.genres.leaning;
        let open = |(at, value): (usize, f32)| {
            let show = self.index.show(at);
            let people = show.creators.iter().chain(show.cast.iter().take(3));
            Open {
                at,
                value,
                alike: 0.,
                same: 0.,
                compared: 0,
                genres: match mixed {
                    true => {
                        let finer = kinds_of(show).iter();
                        let finer = finer.map(|k| (kinds::name(*k), leaning.share_of(*k)));
                        let of = telling(&show.genres).map(|g| (g, leaning.share(g)));
                        of.chain(finer)
                            .map(|one| {
                                let known = genres.iter().position(|g| g.0 == one.0);
                                known.unwrap_or_else(|| {
                                    genres.push(one);
                                    genres.len() - 1
                                })
                            })
                            .collect()
                    }
                    false => Vec::new(),
                },
                line: line(show),
                people: people.map(String::as_str).collect(),
            }
        };
        let mut pool: Vec<Open> = pool.into_iter().map(open).collect();
        let share = |(_, share): &(&str, f32)| USUAL.max(1.3 * share);
        let mut of_genre: Vec<(f32, f32)> = genres.iter().map(|g| (0., share(g))).collect();
        let mut out: Vec<Open> = Vec::new();
        while out.len() < count && !pool.is_empty() {
            let n = out.len() as f32;
            // A shelf is seen from its beginning, so shares hold there too.
            let more = |taken: f32, share: f32| ((taken + 1.) / (n + 3.) - share).max(0.);
            let more_of = of_genre.iter().map(|(taken, share)| more(*taken, *share));
            let more_of: Vec<f32> = more_of.collect();
            let worth = |p: &Open| {
                let genre = p.genres.iter().map(|g| more_of[*g]).fold(0., f32::max);
                p.value
                    - self.weights.alike * p.alike / self.spread.0
                    - p.same
                    - self.weights.mixed * genre
            };
            // Likeness to those taken only ever counts against one, so it is
            // enough to know it of the one that would be next.
            let mut all: Vec<f32> = pool.iter().map(worth).collect();
            let best = loop {
                let best =
                    (0..pool.len()).max_by(|a, b| all[*a].total_cmp(&all[*b]).then(b.cmp(a)));
                let best = best.expect("the pool is not empty");
                let next = &mut pool[best];
                if next.compared == out.len() {
                    break best;
                }
                for one in &out[next.compared..] {
                    next.alike = next.alike.max(self.alike(one.at, next.at));
                    let people = one.people.intersection(&next.people).count().min(2);
                    next.same += match next.line == one.line {
                        true => self.weights.line,
                        false => self.weights.people * people as f32,
                    };
                }
                next.compared = out.len();
                all[best] = worth(next);
            };
            let one = pool.remove(best);
            for genre in &one.genres {
                of_genre[*genre].0 += 1.;
            }
            out.push(one);
        }
        side_by_side(out.len(), |n| self.tell(out[n].at))
    }

    /// The same shelf with those nobody rated on no more than about every
    /// fourth place: they may be fine, and nobody knows.
    pub fn mostly_rated(&self, some: Vec<Found>) -> Vec<Found> {
        let (mut out, mut bare) = (Vec::new(), 0);
        for one in some {
            let unrated = self.index.show(one.at).rating.is_none();
            if unrated && 4 * bare > out.len() {
                continue;
            }
            bare += usize::from(unrated);
            out.push(one);
        }
        out
    }

    /// Well-liked series of another kind than those of the history, and not
    /// of one that was disliked.
    pub fn different(&self, i: usize) -> Option<f32> {
        let show = self.index.show(i);
        let good = show.rating.is_some_and(|r| r >= 7.4) && show.fame >= 90;
        let new = self.genres.rare(show).is_some() && !self.is_foreign(i);
        let mut row = self.kin.row(i).iter().zip(&self.past);
        let far = row.all(|(step, past)| match past.weight > 0. {
            true => *step < 2. * CLEARLY,
            false => *step < ALIKE,
        });
        // Of all that is good and of another kind, what is still nearest to
        // what this viewer goes for: not the same few for everybody.
        (good && new && far).then(|| {
            standing(show)
                + 1.5 * self.value(i).clamp(-MOST, MOST)
                + self.weights.close * self.close(i)
                + self.weights.usual * self.habit[i]
                + self.weights.own * self.own(i)
                + f32::from(show.fame) / 100.
        })
    }
}
