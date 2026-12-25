//! Shelves from a history: what to suggest, in which order, and why.

use std::collections::{HashMap, HashSet};

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::{self, Key};
use torflix_core::policy::taste::{Part, Says, Watched};
use torflix_core::settings::{Format, GENRES};

use crate::index::Index;
use crate::leaning::Leaning;
use crate::likeness::{self, Film};
use crate::model::{Described, Entry, Model, Person, dot, unit};
use crate::story::{Progress, Turn, other_cut};
use crate::{kinds, shelves, subjects};

/// The best of a kind looked at for one shelf.
const POOL: usize = 300;
/// How much being like a title already on the shelf counts against one. A
/// score of 1 is about the step from the 20th best to the 100th.
const ALIKE: f32 = 1.;
/// Releases of a kind that are enough to tell what they have in common.
const ENOUGH: usize = 10;
/// Titles of the history given as reasons, for a shelf to choose from.
const REASONS: usize = 8;
/// How much two titles are watched by the same people at least for one to be
/// a reason for the other: Heat and The Departed are at 0.5, Heat and
/// Paddington at 0.3.
const TOGETHER: f32 = 0.35;
/// How much a title must speak for another, next to the one that does most,
/// for its fans to be named.
const FANS: f32 = 0.4;
/// How much what the first people to see a release rate it counts for it.
const RATED: f32 = 0.3;
/// Steps from the usual rating under which a title is thought bad, and is on
/// no shelf: 6 by many.
pub(crate) const BAD: f32 = -0.8;
/// How much being thought poor by most people counts against a title.
const POOR: f32 = 2.2;
/// How much being of no genre of the history counts against a title.
const FOREIGN: f32 = 1.;
/// How much being of the finer kinds of what was liked counts for one.
const FINER: f32 = 0.2;
/// How much being more like a title that was disliked than like any that was
/// liked counts against one.
const DISLIKE: f32 = 4.;
/// How alike a film and the one a shelf is named after are at least, and how
/// much being more like it brings one forward there.
const VERY: f32 = 1.1;
const ALIKE_FIRST: f32 = 0.8;
/// Titles such a shelf can be named after, films that fill one, and as many as
/// there must be.
const LEADING: usize = 8;
const A_SHELF: usize = 12;
const A_FEW: usize = 8;
/// Steps up for being the next part of a story whose last part was liked:
/// nothing suits whoever liked "The Godfather" better than the second.
const NEXT: f32 = 0.6;
/// Lesser-known: watched by fewer people than this many titles of its kind.
const WELL_KNOWN_FILMS: usize = 5000;
const WELL_KNOWN_SERIES: usize = 400;
/// People who rated a title from which on it is not little known, however few
/// of those the model learned from did.
pub(crate) const MANY_VOTES: u32 = 1500;
/// How much being watched by more people counts against one there. Measured
/// on people kept out of training: it costs nothing for films, whose shelf
/// it fills with rarer ones, and something for series.
const FAME_FILMS: f32 = 0.5;
const FAME_SERIES: f32 = 0.2;

/// A title of the history that speaks for a suggestion, with how much next to
/// the one that does most, from 0 to 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Reason {
    pub key: Key,
    pub name: String,
    pub share: f32,
    /// The two are alike by what they are. Else it is people who like the one
    /// that watch the other, which is not the same.
    pub alike: bool,
    /// Of what kind both are, if they are alike: "Crime drama".
    pub kind: Option<String>,
    /// What both are about, if that is known: "time travel".
    pub about: Option<&'static str>,
    /// The story of that one goes on with this.
    pub next: bool,
}

/// A suggestion with why it is made.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub key: Key,
    pub name: String,
    pub year: Option<i32>,
    /// Higher is better, among picks of one kind and shelf.
    pub score: f32,
    /// The titles that speak for it most, the strongest first.
    pub because: Vec<Reason>,
}

/// A title that came out lately, for the model to judge by what it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub key: Key,
    pub name: String,
    pub told: Described,
}

/// What there is to tell titles by beside the model.
#[derive(Clone, Copy, Default)]
pub struct Known<'a> {
    pub index: Option<&'a Index>,
    /// Of what genres films are.
    pub films: Option<&'a HashMap<Key, Vec<String>>>,
    pub told: Option<&'a HashMap<Key, Described>>,
    /// What most people rate titles, and how many did.
    pub ratings: Option<&'a HashMap<Key, (f32, u32)>>,
    /// The genres of the history.
    pub leaning: Option<&'a Leaning>,
}

/// A title as far as that tells it.
struct Told<'a> {
    film: Film<'a>,
    /// Its place in the index.
    at: Option<usize>,
}

impl<'a> Known<'a> {
    fn tell(&self, key: Key, name: &str, year: Option<i32>) -> Told<'a> {
        Told {
            film: Film::new(key, name, self.genres(key).unwrap_or_default(), year),
            at: self.index.and_then(|index| index.find(key)),
        }
    }

    /// How far what most people rate a title is from the usual.
    fn rated(&self, key: Key) -> Option<f32> {
        let rating = self.ratings?.get(&key)?;
        Some(suggest::away(*rating) as f32)
    }

    /// How many people rated it, if that is known.
    fn votes(&self, key: Key) -> Option<u32> {
        Some(self.ratings?.get(&key)?.1)
    }

    /// The catalog comes last: it does not mean the same by a genre as those
    /// who give films theirs, and films are what is told here beside it.
    fn genres(&self, key: Key) -> Option<&'a [String]> {
        let show = || Some(&self.index?.show(self.index?.find(key)?).genres);
        let film = || self.films?.get(&key);
        let told = || Some(&self.told?.get(&key)?.genres);
        let known = film().or_else(told).or_else(|| subjects::genres(key));
        known.or_else(show).map(|g| &g[..])
    }
}

/// A history the model has read, ready to be asked about.
pub struct Reading<'a> {
    now_ms: i64,
    model: &'a Model,
    history: Vec<&'a Watched>,
    entries: Vec<Entry>,
    person: Person,
    scores: Vec<f32>,
    progress: Progress<'a>,
    beside: Known<'a>,
    /// The history as far as that tells it.
    told: Vec<Told<'a>>,
    /// The kinds that are wanted.
    format: Format,
    /// What the movies have in common, and the series.
    usual: &'a [Vec<f32>; 2],
    /// What sets each entry apart from that.
    directions: Vec<Vec<f32>>,
}

impl Model {
    /// Read a profile's whole history. `describe` tells what a title is that
    /// the model does not know; `genres` are those a new profile chose,
    /// which stand in for a history until there is one.
    pub fn read_history<'a>(
        &'a self,
        history: &'a [Watched],
        genres: &[String],
        now_ms: i64,
        describe: impl Fn(Key) -> Option<Described>,
    ) -> Reading<'a> {
        let mut kept = Vec::new();
        let mut entries = Vec::new();
        for title in history {
            let Some(verdict) = title.verdict(now_ms) else {
                continue;
            };
            let known = self
                .find(title.key)
                .or_else(|| self.find_name(title.key.0, &title.name, Some(title.year?)));
            let content = match known {
                Some(_) => None,
                None => describe(title.key)
                    .map(|told| self.content(title.key.0, &told))
                    .filter(|c| !c.is_empty()),
            };
            if known.is_none() && content.is_none() {
                continue;
            }
            kept.push(title);
            entries.push(Entry {
                known,
                content,
                part: Part {
                    verdict: Some(verdict),
                    age_days: title.age_days(now_ms),
                },
            });
        }
        let person = self.person(&entries);
        let usual = self.usual();
        // Of whoever liked nothing yet nothing is known but what they chose.
        let scores = match person.says.iter().any(|s| s.watched > 0.) {
            true => self.scores(&entries, &person),
            false => self.well_known(genres, usual),
        };
        let directions = entries
            .iter()
            .zip(&kept)
            .map(|(entry, title)| match (entry.known, &entry.content) {
                (Some(i), _) => apart(self.direction(i), &usual[side(self.key(i).0)]),
                (None, Some(content)) => {
                    apart(self.told_direction(content), &usual[side(title.key.0)])
                }
                (None, None) => Vec::new(),
            })
            .collect();
        Reading {
            now_ms,
            usual,
            directions,
            progress: Progress::of(history, None),
            beside: Known::default(),
            told: kept
                .iter()
                .map(|t| Known::default().tell(t.key, &t.name, t.year))
                .collect(),
            model: self,
            history: kept,
            entries,
            person,
            scores,
            format: Format::Mixed,
        }
    }
}

/// Of the titles of a kind, the part taken to be of a genre: they are told by
/// what the network makes of them, as the model does not name genres.
const OF_GENRE: f32 = 0.08;

impl Model {
    /// What most people watch, of the genres somebody chose if there are any.
    fn well_known(&self, genres: &[String], usual: &[Vec<f32>; 2]) -> Vec<f32> {
        let mut scores: Vec<f32> = (0..self.len()).map(|i| self.people(i).ln_1p()).collect();
        if genres.is_empty() {
            return scores;
        }
        for kind in [TitleKind::Movie, TitleKind::Series] {
            let direction = |genre: &str| {
                let told = Described {
                    genres: vec![genre.to_owned()],
                    ..Described::default()
                };
                self.told_direction(&self.content(kind, &told))
            };
            // What sets a genre apart from the others.
            let all = mean(GENRES.iter().map(|g| direction(g)));
            let wanted: Vec<Vec<f32>> = genres.iter().map(|g| apart(direction(g), &all)).collect();
            let mut kin = vec![f32::NEG_INFINITY; self.len()];
            for wanted in &wanted {
                let places = self.places_of(kind);
                let own = |i| dot(&apart(self.direction(i), &usual[side(kind)]), wanted);
                let like: Vec<f32> = places.clone().map(own).collect();
                let mut order = like.clone();
                order.sort_by(|a, b| b.total_cmp(a));
                let least = order.get((order.len() as f32 * OF_GENRE) as usize);
                let least = least.copied().unwrap_or(f32::NEG_INFINITY);
                for (i, like) in places.zip(like) {
                    kin[i] = kin[i].max(like - least);
                }
            }
            for i in self.places_of(kind) {
                if kin[i] < 0. {
                    scores[i] -= 20.;
                }
            }
        }
        scores
    }
}

impl<'a> Reading<'a> {
    /// Suggest only what is wanted from here on.
    pub fn only(mut self, format: Format) -> Self {
        self.format = format;
        self
    }

    /// Tell titles by more than the model does.
    pub fn knowing(mut self, beside: Known<'a>) -> Self {
        self.progress.index = beside.index;
        if beside.index.is_none() {
            let series = self.model.places_of(TitleKind::Series);
            let known = |i| Some((self.model.key(i), self.model.name(i), self.model.year(i)?));
            self.progress.know(series.filter_map(known));
        }
        self.beside = beside;
        let tell = |t: &&'a Watched| beside.tell(t.key, &t.name, t.year);
        self.told = self.history.iter().map(tell).collect();
        self
    }

    /// How many titles of the history were read.
    pub fn titles(&self) -> usize {
        self.history.len()
    }

    /// The titles of each kind that most people watched.
    pub(crate) fn watched_by_many(&self, count: usize) -> HashSet<Key> {
        let mut all = self.model.best_known(TitleKind::Movie, count);
        all.extend(self.model.best_known(TitleKind::Series, count));
        all
    }

    /// How many of them were liked.
    pub fn liked(&self) -> usize {
        self.person.says.iter().filter(|s| s.watched > 0.).count()
    }

    /// The titles of a kind that the model knows.
    pub(crate) fn titles_of(&self, kind: TitleKind) -> impl Iterator<Item = Key> {
        let places = self.model.places_of(kind);
        places.map(|title| self.model.key(title))
    }

    pub(crate) fn score(&self, title: usize) -> f32 {
        self.scores[title]
    }

    /// What sets a title of the history apart by who watches it, or nothing
    /// if the model does not know that.
    pub(crate) fn direction_of(&self, key: Key) -> Vec<f32> {
        let known = self
            .place(key)
            .filter(|at| self.entries[*at].known.is_some());
        known.map_or(Vec::new(), |at| self.directions[at].clone())
    }

    /// How many of the people the model learned from watched a title of the
    /// history.
    pub(crate) fn watched_by(&self, key: Key) -> f32 {
        let known = self.place(key).and_then(|at| self.entries[at].known);
        known.map_or(0., |title| self.model.people(title))
    }

    /// The best suggestions of both kinds in turn, the kind watched more
    /// more often, none of them in `exclude`.
    pub fn recommended(&self, exclude: &HashSet<Key>, count: usize) -> Vec<Pick> {
        self.shelf(exclude, count, |i| Some(self.scores[i]))
    }

    /// Films that are like a liked one by what they are, those that suit best
    /// first, and which one that is: a shelf of its own. It is not one that is
    /// like any of `had`, which have a shelf already.
    pub(crate) fn like_one(
        &self,
        had: &[Key],
        exclude: &HashSet<Key>,
        count: usize,
    ) -> Option<(Key, String, Vec<Pick>)> {
        let liked = |i: &usize| {
            let own = &self.history[*i];
            // Of what nobody sorted only the genres are known, and those
            // bring a shelf of anything.
            let sorted = !self.told[*i].film.kinds.is_empty();
            own.key.0 == TitleKind::Movie
                && !own.name.is_empty()
                && sorted
                && self.liked_by(*i) > 0.
        };
        let mut leads: Vec<usize> = (0..self.history.len()).filter(liked).collect();
        let now = |i: usize| {
            let age = self.history[i].age_days(self.now_ms);
            self.liked_by(i) * crate::blend::fresh(age)
        };
        leads.sort_by(|a, b| now(*b).total_cmp(&now(*a)).then(a.cmp(b)));
        let had: Vec<usize> = had.iter().filter_map(|key| self.place(*key)).collect();
        leads.retain(|i| {
            let mut had = had.iter();
            !had.any(|other| {
                let together = dot(&self.directions[*i], &self.directions[*other]);
                let (a, b) = (&self.told[*i].film, &self.told[*other].film);
                i == other || likeness::films(together, a, b) >= 1.
            })
        });
        let mut best: Option<(usize, Vec<(usize, f32)>)> = None;
        for lead in leads.into_iter().take(LEADING) {
            let found = self.those_like(lead, exclude);
            if best
                .as_ref()
                .is_none_or(|(_, most)| found.len() > most.len())
            {
                best = Some((lead, found));
            }
            // The first that fills a shelf leads: it says most.
            if best.as_ref().is_some_and(|(_, most)| most.len() >= A_SHELF) {
                break;
            }
        }
        let (lead, mut found) = best.filter(|(_, found)| found.len() >= A_FEW)?;
        found.truncate(count);
        let of = &self.told[lead].film;
        let lead = &self.history[lead];
        let picks = found.into_iter().map(|(title, _)| {
            let mut pick = self.pick(title);
            // Each is there for being like that one, and says so first.
            let own = pick
                .because
                .iter()
                .position(|reason| reason.key == lead.key);
            let mut own = match own {
                Some(own) => pick.because.remove(own),
                None => Reason {
                    key: lead.key,
                    name: lead.name.clone(),
                    share: 0.,
                    alike: true,
                    kind: None,
                    about: None,
                    next: false,
                },
            };
            own.share = 2.;
            if !own.next {
                let to = self.beside.tell(pick.key, &pick.name, pick.year);
                own.alike = true;
                own.kind = likeness::kind_of_films(of, &to.film);
            }
            pick.because.insert(0, own);
            pick
        });
        Some((lead.key, lead.name.clone(), picks.collect()))
    }

    /// The films clearly like one of the history, the best for a shelf of them
    /// first.
    fn those_like(&self, lead: usize, exclude: &HashSet<Key>) -> Vec<(usize, f32)> {
        let watched: HashSet<usize> = self.entries.iter().filter_map(|e| e.known).collect();
        let of = &self.told[lead].film;
        let like = |title: usize| -> Option<(usize, f32)> {
            let key = self.model.key(title);
            if watched.contains(&title) || exclude.contains(&key) {
                return None;
            }
            // There are thousands, and few are of its kinds.
            if !kinds::belongs(of.kinds, kinds::of(key)) {
                return None;
            }
            if self
                .beside
                .rated(key)
                .is_some_and(|away| away < shelves::POOR)
            {
                return None;
            }
            let to = self
                .beside
                .tell(key, self.model.name(title), self.model.year(title));
            let (own, other) = ((of.kinds, of.genres), (to.film.kinds, to.film.genres));
            if !likeness::belongs(own, other) || !kinds::keeps_to(own.0, other.0) {
                return None;
            }
            let together = dot(&self.directions[lead], &self.own(title));
            let alike = self.likeness(lead, &to, together);
            let alike = match kinds::is_first(of.kinds, to.film.kinds) {
                true => alike,
                false => alike - kinds::ASIDE,
            };
            let kind = likeness::kind_of_films(of, &to.film).is_some();
            (alike >= VERY && kind).then_some((title, alike))
        };
        let films = self.model.places_of(TitleKind::Movie);
        let mut found: Vec<(usize, f32)> = films.filter_map(like).collect();
        // By how well each suits the viewer, among themselves.
        found.sort_by(|a, b| {
            self.scores[b.0]
                .total_cmp(&self.scores[a.0])
                .then(a.0.cmp(&b.0))
        });
        let all = found.len().max(1) as f32;
        let places = found.into_iter().enumerate();
        let worth = places.map(|(place, (title, alike))| {
            (title, 1. - place as f32 / all + ALIKE_FIRST * alike.min(2.))
        });
        self.in_order(worth.collect(), |i| like(i).map(|(_, alike)| alike))
    }

    /// The parts that come next of stories they liked, the best first.
    pub(crate) fn next_parts(&self, exclude: &HashSet<Key>) -> Vec<Pick> {
        let next = self.progress.next_parts().filter(|key| {
            let bad = self.beside.rated(*key).is_some_and(|away| away < BAD);
            self.format.allows(key.0) && !exclude.contains(key) && !bad
        });
        let next = next.filter_map(|key| self.model.find(key));
        // Some parts need another title besides the one they go on from.
        let next = next.filter(|title| {
            let (key, name) = (self.model.key(*title), self.model.name(*title));
            let now = self.progress.next(key, name, self.model.year(*title)) == Turn::Now;
            now && self.goes_on_from(key).is_some()
        });
        let mut next: Vec<usize> = next.collect();
        next.sort_by(|a, b| self.scores[*b].total_cmp(&self.scores[*a]).then(a.cmp(b)));
        next.dedup();
        next.into_iter().map(|title| self.pick(title)).collect()
    }

    /// Suggestions few people have watched.
    pub fn lesser_known(&self, exclude: &HashSet<Key>, count: usize) -> Vec<Pick> {
        let limit = |kind: TitleKind, place: usize| {
            let mut all: Vec<f32> = self
                .model
                .places_of(kind)
                .map(|i| self.model.people(i))
                .collect();
            all.sort_by(|a, b| b.total_cmp(a));
            all.get(place).copied().unwrap_or(0.)
        };
        let films = limit(TitleKind::Movie, WELL_KNOWN_FILMS);
        let series = limit(TitleKind::Series, WELL_KNOWN_SERIES);
        self.shelf(exclude, count, |i| {
            let (known, fame) = match self.model.key(i).0 {
                TitleKind::Movie => (films, FAME_FILMS),
                TitleKind::Series => (series, FAME_SERIES),
            };
            let people = self.model.people(i);
            // Few know it, and those who do like it, as far as that is known.
            let rated = self.beside.rated(self.model.key(i));
            let foreign = || {
                let (key, name) = (self.model.key(i), self.model.name(i));
                self.progress.is_foreign(key, name)
            };
            let votes = self.beside.votes(self.model.key(i));
            let few = people < known && votes.is_none_or(|votes| votes < MANY_VOTES);
            let few = few && !subjects::is_famous(self.model.key(i));
            (few && rated.is_none_or(|away| away >= 0.) && !foreign())
                .then(|| self.scores[i] - fame * people.max(1.).ln())
        })
    }

    fn shelf(
        &self,
        exclude: &HashSet<Key>,
        count: usize,
        value: impl Fn(usize) -> Option<f32>,
    ) -> Vec<Pick> {
        let watched: HashSet<usize> = self.entries.iter().filter_map(|e| e.known).collect();
        let of = |kind: TitleKind| {
            if !self.format.allows(kind) {
                return Vec::new();
            }
            let mut best: Vec<(usize, f32)> = self
                .model
                .places_of(kind)
                .filter(|i| !watched.contains(i) && !exclude.contains(&self.model.key(*i)))
                // Nobody can be told of what has no name.
                .filter(|i| !self.model.name(*i).is_empty())
                .filter_map(|i| Some((i, value(i)?)))
                .collect();
            best.sort_by(|a, b| b.1.total_cmp(&a.1));
            best.truncate(2 * POOL);
            best = self.in_order(best, |i| {
                let free = !watched.contains(&i) && !exclude.contains(&self.model.key(i));
                free.then(|| value(i)).flatten()
            });
            best.truncate(POOL);
            let mut pool: Vec<(usize, f32, Vec<f32>)> = best
                .into_iter()
                .map(|(i, value)| {
                    let own = self.own(i);
                    (i, value - self.against(i, &own), own)
                })
                .collect();
            pool.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            varied(pool, count)
        };
        let turns = self.turns(of(TitleKind::Movie), of(TitleKind::Series), count);
        turns.into_iter().map(|i| self.pick(i)).collect()
    }

    /// Titles without other cuts and without later parts of stories the viewer
    /// has yet to begin or to go on with. The part that comes first takes
    /// their place, if `value` allows it to be there.
    fn in_order(
        &self,
        titles: Vec<(usize, f32)>,
        value: impl Fn(usize) -> Option<f32>,
    ) -> Vec<(usize, f32)> {
        let mut kept: HashMap<usize, f32> = HashMap::new();
        for (title, worth) in titles {
            let (key, name) = (self.model.key(title), self.model.name(title));
            let bad = self.beside.rated(key).is_some_and(|away| away < BAD);
            if bad || key.0 == TitleKind::Movie && other_cut(name) {
                continue;
            }
            // A programme listed twice was watched.
            let genres = self.beside.genres(key).unwrap_or_default();
            if self.progress.is_shown_again(key, name, genres) {
                continue;
            }
            let next = match self.progress.next(key, name, self.model.year(title)) {
                Turn::Now => Some(title),
                // One of the other kind has its place on its own account.
                Turn::After(first) => first
                    .filter(|first| first.0 == key.0)
                    .and_then(|key| self.model.find(key))
                    .filter(|i| value(*i).is_some()),
            };
            if let Some(next) = next {
                let own = kept.entry(next).or_insert(worth);
                *own = own.max(worth);
            }
        }
        let mut kept: Vec<(usize, f32)> = kept.into_iter().collect();
        kept.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        kept
    }

    fn turns<T>(&self, films: Vec<T>, series: Vec<T>, count: usize) -> Vec<T> {
        let shows = self.history.iter().filter(|t| t.key.0 == TitleKind::Series);
        turns(films, series, count, shows.count(), self.history.len())
    }

    fn pick(&self, title: usize) -> Pick {
        Pick {
            key: self.model.key(title),
            name: self.model.name(title).to_owned(),
            year: self.model.year(title),
            score: self.scores[title],
            because: self.reasons(title),
        }
    }

    /// How much each title of the history has the linear model speak for a
    /// title, next to the one that does most.
    pub(crate) fn linear(&self, title: usize) -> Vec<f32> {
        let mut says = self.model.because(&self.entries, &self.person, title);
        let most = says.iter().copied().fold(1e-6, f32::max);
        says.iter_mut().for_each(|s| *s = (*s / most).max(0.));
        says
    }

    /// The place of a title among those of the history that were read.
    pub(crate) fn place(&self, key: Key) -> Option<usize> {
        self.history.iter().position(|t| t.key == key)
    }

    /// Which titles of the history speak for a title: those that are like it,
    /// and those that the model has speak for it most, if people who watch
    /// the one watch the other.
    fn reasons(&self, title: usize) -> Vec<Reason> {
        let linear = self.linear(title);
        let own = self.own(title);
        let to = self.beside.tell(
            self.model.key(title),
            self.model.name(title),
            self.model.year(title),
        );
        let says: Vec<(f32, bool)> = (0..self.history.len())
            .map(|i| {
                let together = dot(&self.directions[i], &own);
                let alike = self.likeness(i, &to, together) >= 1. && self.is_told(i, &to);
                let fans = together >= TOGETHER && linear[i] >= FANS;
                let speaks = (alike || fans).then_some((together + 0.2).max(0.1));
                (
                    speaks.unwrap_or(0.) * self.liked_by(i) * (0.4 + linear[i]),
                    alike,
                )
            })
            .collect();
        self.told_next(self.strongest(&says, &to.film), &to.film)
    }

    /// The same reasons with the part of its story before a title, if that was
    /// liked, first of all.
    fn told_next(&self, mut all: Vec<Reason>, to: &Film) -> Vec<Reason> {
        if let Some(before) = self.goes_on_from(to.key) {
            // That says it all.
            all.retain(|reason| reason.key != self.history[before].key);
            let mut says = vec![(0., false); self.history.len()];
            says[before] = (1., true);
            for mut reason in self.strongest(&says, to) {
                reason.share = 2.;
                reason.next = true;
                all.insert(0, reason);
            }
        }
        all
    }

    /// How much a title of the history was liked, as a reason: whoever
    /// dislikes one title may well like another, but "like" the first is no
    /// way to say so.
    fn liked_by(&self, i: usize) -> f32 {
        let says = &self.person.says[i];
        let liked = (says.watched > 0.).then(|| (1. + says.away).max(0.3));
        liked.unwrap_or(0.)
    }

    /// How alike a title of the history and another one are by what they are,
    /// as [`likeness`] counts it.
    fn likeness(&self, i: usize, to: &Told, together: f32) -> f32 {
        let past = &self.told[i];
        if let (Some(index), Some(a), Some(b)) = (self.beside.index, past.at, to.at) {
            return index.alike(a, b);
        }
        likeness::films(together, &past.film, &to.film)
    }

    /// Whether it can be said in what the two are alike, which is asked of a
    /// card that says they are: they are of one kind, or tell one story.
    fn is_told(&self, i: usize, to: &Told) -> bool {
        let past = &self.told[i];
        let worth = kinds::is_worth_saying(past.film.kinds, to.film.kinds);
        worth && likeness::kind_of_films(&past.film, &to.film).is_some()
            || crate::story::is_shared(past.film.key, to.film.key)
    }

    /// Steps down for being more like a title that was disliked than like any
    /// that was liked, for being of no genre that is watched, and for being
    /// thought poor; and up for being of the finer kinds that are.
    fn against(&self, title: usize, own: &[f32]) -> f32 {
        let to = self.beside.tell(
            self.model.key(title),
            self.model.name(title),
            self.model.year(title),
        );
        let fits = self.beside.leaning.map_or(0.5, |l| l.fits(to.film.genres));
        let foreign = FOREIGN * (1. - 2. * fits).max(0.);
        // What most people think poor is seldom one to begin with.
        let rated = self.beside.rated(to.film.key).unwrap_or(0.);
        let drawn = self.beside.leaning.map_or(0., |l| l.drawn(to.film.kinds));
        let beside = foreign + POOR * (-0.6 - rated).max(0.) - FINER * drawn;
        let next = self.goes_on_from(to.film.key).is_some();
        let beside = beside - if next { NEXT } else { 0. };
        let of = |says: &Says| says.watched + says.away;
        if self.person.says.iter().all(|says| of(says) >= 0.) {
            return beside;
        }
        let (mut good, mut bad) = (0.9f32, 0f32);
        for (i, says) in self.person.says.iter().enumerate() {
            let weight = of(says);
            if weight == 0. {
                continue;
            }
            let alike = self.likeness(i, &to, dot(&self.directions[i], own));
            if weight > 0. {
                good = good.max(alike);
            } else {
                bad = bad.max(alike * weight.abs().min(1.));
            }
        }
        DISLIKE * (bad - good).max(0.) + beside
    }

    /// The liked title of the history whose story goes on with a title, by its
    /// place.
    fn goes_on_from(&self, key: Key) -> Option<usize> {
        let before = self.progress.goes_on_from(key)?;
        self.place(before).filter(|i| self.liked_by(*i) > 0.)
    }

    /// Of how much each title of the history speaks for one, and whether it is
    /// like it, the most telling as reasons. `to` is that one.
    fn strongest(&self, says: &[(f32, bool)], to: &Film) -> Vec<Reason> {
        let mut order: Vec<usize> = (0..says.len()).filter(|i| says[*i].0 > 0.).collect();
        order.sort_by(|a, b| says[*b].0.total_cmp(&says[*a].0));
        // What another device sent has no name here, unless the model knows it.
        let name = |i: usize| match (self.history[i].name.as_str(), self.entries[i].known) {
            ("", Some(known)) => self.model.name(known).to_owned(),
            (name, _) => name.to_owned(),
        };
        let most = order.first().map_or(1., |i| says[*i].0);
        let named = order.iter().map(|i| (*i, name(*i)));
        let named = named.filter(|(_, name)| !name.is_empty());
        named
            .take(REASONS)
            .map(|(i, name)| Reason {
                key: self.history[i].key,
                name,
                share: says[i].0 / most,
                alike: says[i].1,
                kind: match says[i].1 {
                    true => likeness::kind_of_films(&self.told[i].film, to),
                    false => None,
                },
                about: match says[i].1 {
                    true => likeness::both_about(&self.told[i].film, to),
                    false => None,
                },
                next: false,
            })
            .collect()
    }

    /// What sets a title apart from others of its kind, as a direction.
    /// All titles have much in common, which would make any two look alike.
    fn apart(&self, kind: TitleKind, direction: Vec<f32>) -> Vec<f32> {
        apart(direction, &self.usual[side(kind)])
    }

    pub(crate) fn own(&self, title: usize) -> Vec<f32> {
        self.apart(self.model.key(title).0, self.model.direction(title))
    }

    /// How much two titles the model knows are watched by the same people,
    /// from -1 to 1, beside what all of their kind have in common.
    pub fn watched_alike(&self, a: usize, b: usize) -> f32 {
        dot(&self.own(a), &self.own(b))
    }

    /// The releases that suit the history best.
    pub fn new_releases(
        &self,
        releases: &[Release],
        exclude: &HashSet<Key>,
        count: usize,
    ) -> Vec<Pick> {
        let watched: HashSet<Key> = self.history.iter().map(|t| t.key).collect();
        let mut found: HashMap<usize, (f32, Vec<f32>)> = HashMap::new();
        let mut of = |kind: TitleKind| {
            if !self.format.allows(kind) {
                return Vec::new();
            }
            let mut best: Vec<(usize, f32, Vec<f32>)> = releases
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    let turn = |r: &Release| self.progress.next(r.key, &r.name, r.told.year);
                    r.key.0 == kind
                        && !watched.contains(&r.key)
                        && !exclude.contains(&r.key)
                        && !r.name.is_empty()
                        && !other_cut(&r.name)
                        && !self.progress.is_foreign(r.key, &r.name)
                        && self
                            .beside
                            .rated(r.key)
                            .is_none_or(|away| away >= shelves::POOR)
                        && turn(r) == Turn::Now
                })
                .map(|(i, r)| (i, self.model.content(kind, &r.told)))
                .filter(|(_, content)| !content.is_empty())
                .map(|(i, content)| {
                    let rated = self.beside.rated(releases[i].key).unwrap_or(0.);
                    let score = self.model.score_new(&self.person, &content) + RATED * rated;
                    (i, score, self.model.told_direction(&content))
                })
                .collect();
            // Titles known only by what they are have more in common than
            // others do: they are told apart among themselves.
            if best.len() >= ENOUGH {
                let usual = mean(best.iter().map(|(_, _, d)| d.clone()));
                for (_, _, direction) in &mut best {
                    *direction = apart(std::mem::take(direction), &usual);
                }
            } else {
                for (_, _, direction) in &mut best {
                    *direction = self.apart(kind, std::mem::take(direction));
                }
            }
            best.sort_by(|a, b| b.1.total_cmp(&a.1));
            best.truncate(POOL);
            for (i, score, direction) in &best {
                found.insert(*i, (*score, direction.clone()));
            }
            varied(best, count)
        };
        let (films, series) = (of(TitleKind::Movie), of(TitleKind::Series));
        self.turns(films, series, count)
            .into_iter()
            .map(|i| {
                let release = &releases[i];
                let (score, direction) = &found[&i];
                // Nobody watched it yet, so it can only be like something.
                let about = &release.told;
                let to = Told {
                    film: Film::new(release.key, &release.name, &about.genres, about.year),
                    at: None,
                };
                let says: Vec<(f32, bool)> = (0..self.history.len())
                    .map(|i| {
                        let together = dot(&self.directions[i], direction).min(0.6);
                        let own = self.likeness(i, &to, together);
                        let alike = own >= 1. && self.is_told(i, &to);
                        let speaks = if alike { own } else { 0. };
                        (speaks * self.liked_by(i), alike)
                    })
                    .collect();
                let because = self.told_next(self.strongest(&says, &to.film), &to.film);
                Pick {
                    key: release.key,
                    name: release.name.clone(),
                    year: release.told.year,
                    score: *score,
                    because,
                }
            })
            .collect()
    }
}

/// Two lists as one, by how much of the history is of each kind. Neither
/// falls below one in ten, so there is always something else to try, and it
/// takes a few titles to tell that only one of them is wanted.
pub(crate) fn turns<T>(
    films: Vec<T>,
    series: Vec<T>,
    count: usize,
    shows: usize,
    all: usize,
) -> Vec<T> {
    let share = (shows as f32 + 2.) / (all as f32 + 4.);
    let share = share.clamp(0.1, 0.9);
    let (mut films, mut series) = (films.into_iter(), series.into_iter());
    let (mut out, mut shown) = (Vec::new(), 0);
    while out.len() < count {
        let turn = (shown as f32) < share * (out.len() + 1) as f32 - 0.5;
        let next = match turn {
            true => series.next().map(|t| (t, true)),
            false => films.next().map(|t| (t, false)),
        };
        let next = next
            .or_else(|| series.next().map(|t| (t, true)))
            .or_else(|| films.next().map(|t| (t, false)));
        let Some((title, show)) = next else { break };
        shown += usize::from(show);
        out.push(title);
    }
    out
}

fn side(kind: TitleKind) -> usize {
    usize::from(kind == TitleKind::Series)
}

fn mean(directions: impl Iterator<Item = Vec<f32>>) -> Vec<f32> {
    let mut sum: Vec<f32> = Vec::new();
    let mut count = 0f32;
    for direction in directions {
        sum.resize(direction.len(), 0.);
        sum.iter_mut().zip(&direction).for_each(|(s, d)| *s += d);
        count += 1.;
    }
    sum.iter_mut().for_each(|s| *s /= count.max(1.));
    sum
}

fn apart(mut direction: Vec<f32>, usual: &[f32]) -> Vec<f32> {
    direction.iter_mut().zip(usual).for_each(|(d, u)| *d -= u);
    unit(direction)
}

/// The best titles, each a step down for how much it is like the nearest one
/// already taken, so that one corner of someone's taste does not fill the
/// shelf. The pool comes best first.
fn varied(mut pool: Vec<(usize, f32, Vec<f32>)>, count: usize) -> Vec<usize> {
    let mut near = vec![0f32; pool.len()];
    let mut out = Vec::new();
    while out.len() < count && !pool.is_empty() {
        let value = |i: usize| pool[i].1 - ALIKE * near[i];
        let best = (0..pool.len())
            .max_by(|a, b| value(*a).total_cmp(&value(*b)).then(b.cmp(a)))
            .expect("the pool is not empty");
        let (title, _, direction) = pool.remove(best);
        near.remove(best);
        for (near, other) in near.iter_mut().zip(&pool) {
            *near = near.max(dot(&direction, &other.2));
        }
        out.push(title);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::tiny;

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 86_400_000;

    fn film(n: u64) -> Key {
        (TitleKind::Movie, 100 + n)
    }

    fn show(n: u64) -> Key {
        (TitleKind::Series, 540 + n)
    }

    fn watched(key: Key, rating: Option<f32>) -> Watched {
        let mut title = Watched::new(key, &format!("{key:?}"), Some(2020));
        title.finished = key.0 == TitleKind::Movie;
        title.episodes = if title.finished { 0 } else { 8 };
        title.rating = rating;
        title.last_ms = Some(NOW - 5 * DAY);
        title
    }

    fn told(genre: &str, overview: &str) -> Described {
        Described {
            overview: overview.into(),
            genres: vec![genre.into()],
            language: "en".into(),
            year: Some(2026),
            ..Described::default()
        }
    }

    #[test]
    fn the_whole_history_counts_and_none_of_it_is_suggested_back() {
        let model = tiny();
        let mut history: Vec<Watched> = (0..12).map(|n| watched(film(n), Some(8.))).collect();
        history.extend((0..5).map(|n| watched(show(n), None)));
        let reading = model.read_history(&history, &[], NOW, |_| None);
        assert_eq!(reading.titles(), 17);
        let left_out = HashSet::from([film(20), show(10)]);
        let picks = reading.recommended(&left_out, 30);
        assert_eq!(picks.len(), 30);
        let keys: HashSet<Key> = picks.iter().map(|p| p.key).collect();
        assert_eq!(keys.len(), 30, "a title is suggested once");
        assert!(history.iter().all(|t| !keys.contains(&t.key)));
        assert!(keys.is_disjoint(&left_out));
        assert!(keys.iter().any(|k| k.0 == TitleKind::Series));
        // Any one title of the history moves the scores.
        for gone in 0..history.len() {
            let mut fewer = history.clone();
            fewer.remove(gone);
            let other = model.read_history(&fewer, &[], NOW, |_| None);
            assert_ne!(reading.scores, other.scores, "title {gone} has no say");
        }
    }

    #[test]
    fn reasons_come_from_the_history_strongest_first() {
        let model = tiny();
        let history: Vec<Watched> = (0..20).map(|n| watched(film(n), None)).collect();
        let genres: HashMap<Key, Vec<String>> =
            (0..60).map(|n| (film(n), vec!["Crime".into()])).collect();
        let known = Known {
            films: Some(&genres),
            ..Known::default()
        };
        let reading = model.read_history(&history, &[], NOW, |_| None);
        // Of films without genres only who watches them is known.
        let blind = reading.recommended(&HashSet::new(), 20);
        for pick in &blind {
            // Some of these numbers are those of real films.
            let known = |key| !subjects::of(key).is_empty() || !crate::kinds::of(key).is_empty();
            let made_up = |r: &&Reason| !known(pick.key) || !known(r.key);
            assert!(pick.because.iter().filter(made_up).all(|r| !r.alike));
        }
        let picks = reading.knowing(known).recommended(&HashSet::new(), 20);
        assert!(picks.iter().any(|p| p.because.len() >= 2));
        assert!(picks.iter().flat_map(|p| &p.because).any(|r| r.alike));
        for pick in picks {
            assert!(pick.because.len() <= REASONS);
            assert!(pick.because.is_sorted_by(|a, b| a.share >= b.share));
            assert!(pick.because.first().is_none_or(|r| r.share == 1.));
            for reason in &pick.because {
                assert!(
                    history
                        .iter()
                        .any(|t| t.key == reason.key && t.name == reason.name)
                );
            }
        }
    }

    #[test]
    fn a_title_given_up_on_is_never_a_reason() {
        let model = tiny();
        let mut history: Vec<Watched> = (0..6).map(|n| watched(film(n), None)).collect();
        for title in &mut history[..3] {
            title.stopped = true;
        }
        let against: Vec<Key> = history[..3].iter().map(|t| t.key).collect();
        let reading = model.read_history(&history, &[], NOW, |_| None);
        assert_eq!(
            reading.person.says[0].watched, 0.,
            "it does not count as watched"
        );
        assert!(reading.person.says[0].away < 0.);
        let mut named = 0;
        for title in 6..60 {
            let because = reading.reasons(title);
            assert!(because.iter().all(|r| !against.contains(&r.key)));
            named += because.len();
        }
        assert!(named > 0, "the others are reasons");
    }

    #[test]
    fn a_title_the_model_does_not_know_counts_by_what_it_is() {
        let model = tiny();
        let unknown = (TitleKind::Series, 99_999);
        let history = [watched(film(1), None), watched(unknown, Some(10.))];
        let blind = model.read_history(&history, &[], NOW, |_| None);
        assert_eq!(blind.titles(), 1);
        let reading = model.read_history(&history, &[], NOW, |key| {
            (key == unknown).then(|| told("Crime", "a detective of the city"))
        });
        assert_eq!(reading.titles(), 2);
        assert_ne!(blind.scores, reading.scores);
        // One moved to another TMDB entry is still found by its name.
        let mut moved = watched((TitleKind::Movie, 77_777), None);
        moved.name = model.name(3).into();
        moved.year = model.year(3);
        let moved = [moved];
        let reading = model.read_history(&moved, &[], NOW, |_| None);
        assert_eq!(reading.entries[0].known, Some(3));
        assert!(
            reading
                .recommended(&HashSet::new(), 60)
                .iter()
                .all(|p| p.key != film(3))
        );
    }

    #[test]
    fn chosen_genres_stand_in_until_there_is_a_history() {
        let model = tiny();
        let of = |genres: &[&str]| {
            let genres: Vec<String> = genres.iter().map(|g| (*g).into()).collect();
            let reading = model.read_history(&[], &genres, NOW, |_| None);
            assert_eq!(reading.titles(), 0);
            let picks = reading.recommended(&HashSet::new(), 10);
            assert!(picks.iter().all(|p| p.because.is_empty()));
            picks.into_iter().map(|p| p.key).collect::<Vec<_>>()
        };
        assert_eq!(of(&[]).len(), 10);
        assert_ne!(of(&["Crime"]), of(&["Fantasy", "Comedy"]));
    }

    #[test]
    fn lesser_known_titles_are_not_the_ones_everyone_watched() {
        let model = tiny();
        let history = [watched(film(30), None), watched(show(18), None)];
        let reading = model.read_history(&history, &[], NOW, |_| None);
        // Every title of so small a model is among the best known.
        assert!(reading.lesser_known(&HashSet::new(), 10).is_empty());
    }

    #[test]
    fn what_most_people_think_poor_steps_back() {
        let model = tiny();
        let history: Vec<Watched> = (0..5).map(|n| watched(film(n), None)).collect();
        let releases = [1, 2].map(|id| Release {
            key: (TitleKind::Movie, id),
            name: format!("New{id}"),
            told: told("Crime", "murder of a man"),
        });
        let shelves = |ratings: &HashMap<Key, (f32, u32)>| {
            let known = Known {
                ratings: Some(ratings),
                ..Known::default()
            };
            let reading = model.read_history(&history, &[], NOW, |_| None);
            let reading = reading.knowing(known);
            let of = |picks: Vec<Pick>| picks.iter().map(|p| p.key).collect::<Vec<Key>>();
            let none = HashSet::new();
            (
                of(reading.recommended(&none, 30)),
                of(reading.new_releases(&releases, &none, 30)),
            )
        };
        let (first, new) = shelves(&HashMap::new());
        assert_eq!(new.len(), 2);
        let poor = (3., 5_000);
        let ratings = HashMap::from([(first[0], poor), (new[0], poor)]);
        let (after, newer) = shelves(&ratings);
        assert!(after[..5].iter().all(|k| *k != first[0]));
        assert_eq!(newer, new[1..]);
        // Two votes say nothing.
        let ratings = HashMap::from([(first[0], (1., 2)), (new[0], (1., 2))]);
        let hardly = shelves(&ratings);
        assert_eq!((hardly.0[0], hardly.1.len()), (first[0], 2));
    }

    #[test]
    fn releases_are_told_apart_by_what_they_are() {
        let model = tiny();
        let history: Vec<Watched> = (0..9).map(|n| watched(film(n), Some(9.))).collect();
        let reading = model.read_history(&history, &[], NOW, |_| None);
        let release = |id, genre: &str, overview: &str| Release {
            key: (TitleKind::Movie, id),
            name: format!("New{id}"),
            told: told(genre, overview),
        };
        let blank = Release {
            key: (TitleKind::Movie, 5),
            name: "Nothing known".into(),
            told: Described::default(),
        };
        let releases = [
            release(1, "Crime", "murder of a man"),
            release(2, "Comedy", "school love"),
            release(3, "Science Fiction", "ship in space"),
            release(100, "Crime", "watched already"),
            release(4, "Drama", "war"),
            blank,
        ];
        let picks = reading.new_releases(&releases, &HashSet::from([(TitleKind::Movie, 4)]), 10);
        let ids: HashSet<u64> = picks.iter().map(|p| p.key.1).collect();
        assert_eq!(ids, HashSet::from([1, 2, 3]));
        assert_eq!(picks[0].name, format!("New{}", picks[0].key.1));
        // The Two Towers, for whoever liked The Fellowship of the Ring.
        let history = [watched(film(20), Some(9.))];
        let reading = model.read_history(&history, &[], NOW, |_| None);
        let next = release(121, "Drama", "war");
        let picks = reading.new_releases(&[next], &HashSet::new(), 10);
        let because = &picks[0].because[0];
        assert!(because.next && because.key == film(20), "{because:?}");
    }

    #[test]
    fn a_shelf_does_not_fill_with_one_corner_of_a_taste() {
        let alike = |i, score| (i, score, vec![1., 0.]);
        let pool = vec![
            alike(0, 3.),
            alike(1, 2.9),
            alike(2, 2.8),
            (3, 2.5, vec![0., 1.]),
        ];
        assert_eq!(varied(pool, 4), [0, 3, 1, 2]);
    }
}
