//! Shelves from a history: what to suggest, in which order, and why.

use std::collections::{HashMap, HashSet};

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Part, Verdict, Watched};
use torflix_core::settings::Format;

use crate::model::{Described, Entry, Model, Person, unit};

/// The best of a kind looked at for one shelf.
const POOL: usize = 300;
/// How much being like a title already on the shelf counts against one. A
/// score of 1 is about the step from the 20th best to the 100th.
const ALIKE: f32 = 1.;
/// Releases of a kind that are enough to tell what they have in common.
const ENOUGH: usize = 10;
/// Titles of the history named as the reason.
const REASONS: usize = 3;
/// Lesser-known: watched by fewer people than this many titles of its kind.
const WELL_KNOWN_FILMS: usize = 1500;
const WELL_KNOWN_SERIES: usize = 400;
/// How much being watched by more people counts against one there. Measured
/// on people kept out of training: it costs nothing for films, whose shelf
/// it fills with rarer ones, and something for series.
const FAME_FILMS: f32 = 0.5;
const FAME_SERIES: f32 = 0.2;

/// A title of the history that speaks for a suggestion, with its share of
/// everything that does, from 0 to 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Reason {
    pub key: Key,
    pub name: String,
    pub share: f32,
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
    /// How many titles of the history speak for it in all.
    pub speak: usize,
}

/// A title that came out lately, for the model to judge by what it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub key: Key,
    pub name: String,
    pub told: Described,
}

/// A history the model has read, ready to be asked about.
pub struct Reading<'a> {
    model: &'a Model,
    history: Vec<&'a Watched>,
    entries: Vec<Entry>,
    person: Person,
    scores: Vec<f32>,
    /// The kinds that are wanted.
    format: Format,
    /// What the movies have in common, and the series.
    usual: [Vec<f32>; 2],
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
        if entries.is_empty() {
            for kind in [TitleKind::Movie, TitleKind::Series] {
                let told = Described {
                    genres: genres.to_vec(),
                    ..Described::default()
                };
                if !genres.is_empty() {
                    entries.push(Entry {
                        known: None,
                        content: Some(self.content(kind, &told)),
                        part: Part {
                            verdict: Some(Verdict::Watched(None)),
                            age_days: None,
                        },
                    });
                }
            }
        }
        let person = self.person(&entries);
        let scores = self.scores(&entries, &person);
        let usual = [TitleKind::Movie, TitleKind::Series]
            .map(|kind| mean(self.places_of(kind).map(|i| self.direction(i))));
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
            usual,
            directions,
            model: self,
            history: kept,
            entries,
            person,
            scores,
            format: Format::Mixed,
        }
    }
}

impl Reading<'_> {
    /// Suggest only what is wanted from here on.
    pub fn only(mut self, format: Format) -> Self {
        self.format = format;
        self
    }

    /// How many titles of the history were read.
    pub fn titles(&self) -> usize {
        self.history.len()
    }

    pub(crate) fn score(&self, title: usize) -> f32 {
        self.scores[title]
    }

    /// The best suggestions of both kinds in turn, the kind watched more
    /// more often, none of them in `exclude`.
    pub fn recommended(&self, exclude: &HashSet<Key>, count: usize) -> Vec<Pick> {
        self.shelf(exclude, count, |i| Some(self.scores[i]))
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
            (people < known).then(|| self.scores[i] - fame * people.max(1.).ln())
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
                .filter_map(|i| Some((i, value(i)?)))
                .collect();
            best.sort_by(|a, b| b.1.total_cmp(&a.1));
            best.truncate(POOL);
            let pool = best
                .into_iter()
                .map(|(i, value)| (i, value, self.own(i)))
                .collect();
            varied(pool, count)
        };
        let turns = self.turns(of(TitleKind::Movie), of(TitleKind::Series), count);
        turns.into_iter().map(|i| self.pick(i)).collect()
    }

    fn turns<T>(&self, films: Vec<T>, series: Vec<T>, count: usize) -> Vec<T> {
        let shows = self.history.iter().filter(|t| t.key.0 == TitleKind::Series);
        turns(films, series, count, shows.count(), self.history.len())
    }

    fn pick(&self, title: usize) -> Pick {
        let (because, speak) = self.reasons(title);
        Pick {
            key: self.model.key(title),
            name: self.model.name(title).to_owned(),
            year: self.model.year(title),
            score: self.scores[title],
            because,
            speak,
        }
    }

    /// Which titles of the history speak for a title, and how many do.
    fn reasons(&self, title: usize) -> (Vec<Reason>, usize) {
        let mut says = self.model.because(&self.entries, &self.person, title);
        // Whoever dislikes one title may well like another, but "like" the
        // first is no way to say so.
        for (share, of) in says.iter_mut().zip(&self.person.says) {
            if of.watched == 0. {
                *share = 0.;
            }
        }
        if says.iter().any(|s| *s > 0.) {
            return self.strongest(&says);
        }
        // The linear model keeps only the strongest influences on a title.
        // Where none is in the history, the likeness of the titles tells.
        self.alike(&self.own(title))
    }

    fn alike(&self, direction: &[f32]) -> (Vec<Reason>, usize) {
        let entries = self.directions.iter().zip(&self.person.says);
        let says: Vec<f32> = entries
            .map(|(own, says)| {
                let like = dot(own, direction);
                // What is hardly alike is no reason, however well it was liked.
                (like - 0.2).max(0.) * (says.watched + says.away).max(0.)
            })
            .collect();
        self.strongest(&says)
    }

    fn strongest(&self, says: &[f32]) -> (Vec<Reason>, usize) {
        let total: f32 = says.iter().filter(|s| **s > 0.).sum();
        let mut order: Vec<usize> = (0..says.len().min(self.history.len()))
            .filter(|i| says[*i] > 0.)
            .collect();
        order.sort_by(|a, b| says[*b].total_cmp(&says[*a]));
        // What another device sent has no name here, unless the model knows it.
        let name = |i: usize| match (self.history[i].name.as_str(), self.entries[i].known) {
            ("", Some(known)) => self.model.name(known).to_owned(),
            (name, _) => name.to_owned(),
        };
        let named = order.iter().map(|i| (*i, name(*i)));
        let named = named.filter(|(_, name)| !name.is_empty());
        let reasons = named.take(REASONS).map(|(i, name)| Reason {
            key: self.history[i].key,
            name,
            share: says[i] / total,
        });
        // A share under a hundredth is not worth counting.
        let speak = order.iter().filter(|i| says[**i] > total / 100.).count();
        (reasons.collect(), speak)
    }

    /// What sets a title apart from others of its kind, as a direction.
    /// All titles have much in common, which would make any two look alike.
    fn apart(&self, kind: TitleKind, direction: Vec<f32>) -> Vec<f32> {
        apart(direction, &self.usual[side(kind)])
    }

    fn own(&self, title: usize) -> Vec<f32> {
        self.apart(self.model.key(title).0, self.model.direction(title))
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
                    r.key.0 == kind && !watched.contains(&r.key) && !exclude.contains(&r.key)
                })
                .map(|(i, r)| (i, self.model.content(kind, &r.told)))
                .filter(|(_, content)| !content.is_empty())
                .map(|(i, content)| {
                    let score = self.model.score_new(&self.person, &content);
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
                let (because, speak) = self.alike(direction);
                Pick {
                    key: release.key,
                    name: release.name.clone(),
                    year: release.told.year,
                    score: *score,
                    because,
                    speak,
                }
            })
            .collect()
    }
}

/// Two lists as one, by how much of the history is of each kind. Neither
/// falls below three in ten, so there is always something else to try.
pub(crate) fn turns<T>(
    films: Vec<T>,
    series: Vec<T>,
    count: usize,
    shows: usize,
    all: usize,
) -> Vec<T> {
    let share = (shows as f32 + 2.) / (all as f32 + 4.);
    let share = share.clamp(0.3, 0.7);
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

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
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
        let reading = model.read_history(&history, &[], NOW, |_| None);
        let picks = reading.recommended(&HashSet::new(), 20);
        assert!(
            picks
                .iter()
                .any(|p| p.because.len() == REASONS && p.speak > REASONS)
        );
        for pick in picks {
            assert!(pick.because.len() <= REASONS && pick.speak <= history.len());
            assert!(pick.because.is_sorted_by(|a, b| a.share >= b.share));
            assert!(pick.because.iter().map(|r| r.share).sum::<f32>() <= 1.001);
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
            for (because, _) in [reading.reasons(title), reading.alike(&reading.own(title))] {
                assert!(because.iter().all(|r| !against.contains(&r.key)));
                named += because.len();
            }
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
    fn releases_are_told_apart_by_what_they_are() {
        let model = tiny();
        let history: Vec<Watched> = (0..9).map(|n| watched(film(n), Some(9.))).collect();
        let reading = model.read_history(&history, &[], NOW, |_| None);
        let release = |id, genre: &str, overview: &str| Release {
            key: (TitleKind::Movie, id),
            name: format!("New {id}"),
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
        assert_eq!(picks[0].name, format!("New {}", picks[0].key.1));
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
