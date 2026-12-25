//! Which genres a viewer goes for, and which they would rather not see.

use std::collections::HashMap;

use torflix_core::policy::suggest::Key;

use crate::kinds::{self, Kind};
use crate::subjects::KINDS;

/// Per genre: how much of what was liked is of it, next to the genre there is
/// most of, and less than nothing for one disliked on the whole. One low
/// rating changes little where others of its genre were liked.
#[derive(Clone, Debug, Default)]
pub struct Leaning {
    had: HashMap<String, f32>,
    /// What was said of each genre that was not liked on the whole.
    not: HashMap<String, Count>,
    /// The same of all subjects, and of all finer kinds.
    about: HashMap<&'static str, Count>,
    finer: HashMap<Kind, Count>,
    /// How much of what was liked, as far as its finer kinds are known, is of
    /// each of them.
    of_kind: HashMap<Kind, f32>,
    /// How much of what was liked is of the genre there is most of.
    most: f32,
    /// How many of the liked titles it is known of what genre they are.
    pub known: usize,
}

/// What was said of titles that have something in common.
#[derive(Clone, Copy, Debug, Default)]
struct Count {
    sum: f32,
    good: usize,
    bad: usize,
}

/// How much says that a title was disliked: more than an evening given up on.
const DISLIKED: f32 = -0.5;

impl Count {
    fn add(&mut self, weight: f32) {
        self.sum += weight;
        self.good += usize::from(weight > 0.);
        self.bad += usize::from(weight <= DISLIKED);
    }

    /// Steps down for what is of it. One bad horror film, or one of
    /// superheroes, may be just that. Several, and none that was liked, are
    /// not, however much else there is that was.
    fn against(&self) -> f32 {
        let by = (-self.sum / 1.25 - 1.).max(0.);
        match self.bad >= 2 && self.good == 0 {
            true => by.max(SPURNED),
            false => by,
        }
    }
}

/// How much of a finer kind a title counts for that is not known for it.
const BESIDE: f32 = 0.3;
/// How much of what was liked must be of a finer kind for it to be one the
/// viewer watches.
const WATCHED: f32 = 0.06;

/// Steps down from which on a genre is one the viewer would rather not see.
pub(crate) const SPURNED: f32 = 1.;

/// Titles from which on it can be told what a viewer does not watch.
pub const KNOWN: usize = 5;

/// A genre with less of the history than this part of the most usual one is
/// not what the viewer watches.
pub(crate) const RARE: f32 = 0.12;

/// Whether a series is made for children, as the catalog and TMDB say it.
pub(crate) fn for_children(genres: &[String]) -> bool {
    genres.iter().any(|g| g == "Children" || g == "Kids")
}

/// The genres that tell something of a title. Nearly anything is a drama, and
/// that tells something where it is nothing else.
pub(crate) fn telling(genres: &[String]) -> impl Iterator<Item = &str> + Clone {
    let only = genres.iter().all(|g| g == "Drama");
    let some = genres.iter().map(String::as_str);
    some.filter(move |g| only || *g != "Drama")
}

/// A title as far as it tells what somebody goes for.
pub struct Said<'a> {
    /// Its number, if it has one.
    pub key: Option<Key>,
    /// How much it was liked, or below zero disliked.
    pub weight: f32,
    pub genres: &'a [String],
    pub subjects: Vec<&'static str>,
}

impl Leaning {
    pub fn of<'a>(titles: impl Iterator<Item = Said<'a>>) -> Self {
        let mut had: HashMap<String, Count> = HashMap::new();
        let mut about: HashMap<&'static str, Count> = HashMap::new();
        let mut finer: HashMap<Kind, Count> = HashMap::new();
        let mut of_kind: HashMap<Kind, f32> = HashMap::new();
        let (mut known, mut all) = (0, 0f32);
        let mut sorted = 0f32;
        for title in titles {
            let Said {
                key,
                weight,
                genres,
                subjects,
            } = title;
            let liked = weight > 0. && !genres.is_empty();
            known += usize::from(liked);
            all += if liked { weight } else { 0. };
            for genre in genres {
                had.entry(genre.clone()).or_default().add(weight);
            }
            for subject in subjects.into_iter().filter(|s| KINDS.contains(s)) {
                about.entry(subject).or_default().add(weight);
            }
            let kinds = key.map_or(&[][..], kinds::of);
            if weight > 0. && !kinds.is_empty() {
                sorted += weight;
            }
            let known_for = kinds::known_for(kinds);
            for kind in kinds {
                // There is a detective in "The Batman", and whoever liked it
                // is not known to go for those.
                let counts = if known_for.contains(kind) { 1. } else { BESIDE };
                if weight > 0. {
                    *of_kind.entry(*kind).or_default() += counts * weight;
                }
                if !kinds::is_vague(*kind) {
                    finer.entry(*kind).or_default().add(weight);
                }
            }
        }
        of_kind.values_mut().for_each(|v| *v /= sorted);
        let most = had.values().map(|c| c.sum).fold(1., f32::max);
        let share = |(genre, count): (&String, &Count)| (genre.clone(), count.sum / most);
        Self {
            had: had.iter().map(share).collect(),
            not: had.into_iter().filter(|(_, c)| c.sum < 0.).collect(),
            about,
            finer,
            of_kind,
            most: most / all.max(1.),
            known,
        }
    }

    /// Whether it is erotic or for children, and next to nothing the viewer
    /// liked is.
    pub(crate) fn is_unasked(&self, key: Option<Key>, genres: &[String]) -> bool {
        // So the catalog calls what is, and not what is merely for grown-ups.
        let adult = genres.iter().any(|g| g == "Adult") && self.to("Adult") <= 0.;
        let kinds = key.map_or(&[][..], kinds::of);
        let childish = for_children(genres) && self.to("Children") < RARE;
        adult || childish || kinds::is_for_few(kinds) && !self.watches(kinds[0])
    }

    /// How much of what was liked is of a genre, from 0 to 1.
    pub fn share(&self, genre: &str) -> f32 {
        (self.to(genre) * self.most).clamp(0., 1.)
    }

    pub fn to(&self, genre: &str) -> f32 {
        self.had.get(genre).copied().unwrap_or(0.)
    }

    /// Steps down for being of genres disliked on the whole. Nearly anything
    /// is a drama, which says nothing.
    pub fn against(&self, key: Option<Key>, genres: &[String], subjects: &[&str]) -> f32 {
        if self.not.is_empty() && !self.minds_subjects() {
            return 0.;
        }
        let telling = || genres.iter().filter(|g| *g != "Drama");
        let next = 3. * telling().map(|g| (-self.to(g)).max(0.)).sum::<f32>();
        let not = telling().filter_map(|genre| self.not.get(genre));
        let about = subjects.iter().filter_map(|s| self.about.get(s));
        let finer = key.map_or(&[][..], kinds::of);
        let finer = finer.iter().filter_map(|kind| self.finer.get(kind));
        let all = not.chain(about).chain(finer);
        let bad = all.map(Count::against).fold(0., f32::max);
        next.max(bad).min(2.)
    }

    /// How much it is of the genres that were liked, from 0 to 1. The less is
    /// known of what was liked, the nearer to half; and so where nothing is
    /// of the title.
    pub fn fits(&self, genres: &[String]) -> f32 {
        // A genre with half as much of the history as the most usual one is
        // as much what the viewer watches.
        let each = telling(genres).map(|g| (2. * self.to(g)).clamp(0., 1.));
        let each: Vec<f32> = each.collect();
        if each.is_empty() {
            return 0.5;
        }
        let fits = each.iter().sum::<f32>() / each.len() as f32;
        0.5 + (fits - 0.5) * (self.known as f32 / KNOWN as f32).min(1.)
    }

    /// How much of what was liked is of a finer kind.
    pub(crate) fn share_of(&self, kind: Kind) -> f32 {
        self.of_kind.get(&kind).copied().unwrap_or(0.)
    }

    /// Whether the viewer watches a finer kind.
    pub(crate) fn watches(&self, kind: Kind) -> bool {
        self.share_of(kind) >= WATCHED
    }

    /// From 0 to 1, how much of what was liked is of the finer kinds of a
    /// title. None where nobody said of what kinds it is, or what was liked.
    pub(crate) fn kindred(&self, kinds: &[Kind]) -> Option<f32> {
        if kinds.is_empty() || self.of_kind.is_empty() {
            return None;
        }
        let rest = kinds.iter().map(|kind| {
            let counts = if kinds::is_vague(*kind) { 0.5 } else { 1. };
            1. - counts * self.share_of(*kind)
        });
        Some(1. - rest.product::<f32>())
    }

    /// Whether it is known of a title that it is of no finer kind of anything
    /// that was liked.
    pub(crate) fn is_strange(&self, kinds: &[Kind]) -> bool {
        self.known >= KNOWN && self.kindred(kinds) == Some(0.)
    }

    /// The same as steps up or down: a little of it is enough to be what the
    /// viewer watches, and none of it at all speaks against a title. The less
    /// is known of what was liked, the less either says.
    pub(crate) fn drawn(&self, kinds: &[Kind]) -> f32 {
        let by = (self.known as f32 / KNOWN as f32).min(1.);
        /// This much of what was liked is as good as all of it.
        const MUCH: f32 = 0.25;
        const NONE: f32 = 0.4;
        let kindred = self.kindred(kinds);
        kindred.map_or(0., |near| by * ((near / MUCH).min(1.) * (1. + NONE) - NONE))
    }

    /// Whether what a title is about can speak against it at all.
    pub fn minds_subjects(&self) -> bool {
        self.about.values().any(|c| c.sum < 0.) || self.finer.values().any(|c| c.sum < 0.)
    }

    pub fn spurns(&self, key: Option<Key>, genres: &[String], subjects: &[&str]) -> bool {
        self.against(key, genres, subjects) >= SPURNED
    }
}

#[cfg(test)]
mod tests {
    use torflix_core::catalog::TitleKind;

    use super::*;

    fn film(weight: f32, genres: &[String]) -> Said<'_> {
        Said {
            key: None,
            weight,
            genres,
            subjects: Vec::new(),
        }
    }

    #[test]
    fn a_genre_is_spurned_when_nothing_of_it_was_liked() {
        let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
        let (comedy, horror) = (of(&["Comedy", "Drama"]), of(&["Horror", "Drama"]));
        let both = of(&["Comedy", "Horror"]);
        let liked = || (0..6).map(|_| film(1.3, &comedy));
        let bad = || film(-2., &horror);
        let twice = Leaning::of(liked().chain([bad(), bad()]));
        assert!(twice.spurns(None, &horror, &[]) && twice.spurns(None, &both, &[]));
        assert!(
            !twice.spurns(None, &comedy, &[]),
            "its other half is a drama"
        );
        // However many comedies there are beside.
        let many = (0..40).map(|_| film(1.3, &comedy));
        assert!(Leaning::of(many.chain([bad(), bad()])).spurns(None, &both, &[]));
        assert!(!Leaning::of(liked().chain([bad()])).spurns(None, &horror, &[]));
        assert_eq!(twice.known, 6);
        // One bad comedy does not end them.
        let once = Leaning::of(liked().chain([film(-2., &comedy)]));
        assert_eq!(once.against(None, &comedy, &[]), 0.);
        assert_eq!(Leaning::default().against(None, &horror, &[]), 0.);
    }

    #[test]
    fn a_subject_is_spurned_where_genres_do_not_tell_it() {
        let action = ["Action".to_owned()];
        let of = |heroes: &[f32]| {
            let about = |weight, subject| Said {
                subjects: vec![subject],
                ..film(weight, &action)
            };
            let liked = (0..6).map(|_| about(1.3, "espionage"));
            let heroes = heroes.iter().map(|w| about(*w, "superpowers"));
            Leaning::of(liked.chain(heroes))
        };
        let spurned = of(&[-2., -1.5, -2.]);
        assert!(spurned.spurns(None, &action, &["superpowers"]));
        assert!(
            !spurned.spurns(None, &action, &["espionage"]) && !spurned.spurns(None, &action, &[])
        );
        // One of them says little, and one that was liked makes up for it.
        assert!(!of(&[-2.]).spurns(None, &action, &["superpowers"]));
        assert!(!of(&[-2., -2., 1.8]).spurns(None, &action, &["superpowers"]));
    }

    #[test]
    fn finer_kinds_tell_what_is_liked_and_what_is_not() {
        let crime = ["Crime".to_owned(), "Drama".to_owned()];
        // Mob stories, and what follows the police.
        let (mob, police) = ([1398, 1621, 1409], [1431, 4614, 4057]);
        let show = |weight, id| Said {
            key: Some((TitleKind::Series, id)),
            ..film(weight, &crime)
        };
        let of = |id| kinds::of((TitleKind::Series, id));
        let key = |id| Some((TitleKind::Series, id));
        let liked = || mob.into_iter().chain([mob[0], mob[1]]);
        let both = Leaning::of(
            (liked().map(|id| show(1., id))).chain([show(-1., police[0]), show(-1., police[1])]),
        );
        // Two bad ones and no good one are enough, and leave the rest of the
        // genre alone.
        assert!(both.spurns(key(police[2]), &crime, &[]));
        assert!(!both.spurns(key(mob[2]), &crime, &[]) && !both.spurns(None, &crime, &[]));
        let once = Leaning::of(liked().map(|id| show(1., id)).chain([show(-1., police[0])]));
        assert!(!once.spurns(key(police[2]), &crime, &[]));
        assert!(both.kindred(of(238)).is_none(), "that is a film's number");
        assert!(both.kindred(of(mob[0])).unwrap() > 0.5);
        assert_eq!(both.kindred(of(police[2])), Some(0.));
        assert!(both.is_strange(of(police[2])) && !both.is_strange(of(mob[0])));
        assert!(both.drawn(of(mob[0])) > 0. && both.drawn(of(police[2])) < 0.);
        assert_eq!(both.drawn(&[]), 0.);
        // One title says little.
        let one = Leaning::of([show(1., mob[0])].into_iter());
        assert!(one.drawn(of(mob[0])) < both.drawn(of(mob[0])));
        assert!(one.drawn(of(police[2])) > both.drawn(of(police[2])));
        assert!(!one.is_strange(of(police[2])));
    }

    #[test]
    fn nobody_is_offered_what_is_for_children_unless_they_watch_it() {
        let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
        let (crime, young) = (of(&["Crime"]), of(&["Animation", "Children"]));
        let had = |some: &[&Vec<String>]| Leaning::of(some.iter().map(|g| film(1., g)));
        let grown = had(&[&crime; 9]);
        assert!(grown.is_unasked(None, &young) && !grown.is_unasked(None, &crime));
        assert!(!had(&[&crime, &young]).is_unasked(None, &young));
        // SpongeBob SquarePants, which no genre here says it of, and Arcane.
        let series = |id| Some((TitleKind::Series, id));
        let drawn = of(&["Animation"]);
        assert!(grown.is_unasked(series(387), &drawn) && !grown.is_unasked(series(94605), &drawn));
    }

    #[test]
    fn what_is_watched_is_told_by_genre_once_there_is_enough_of_it() {
        let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
        let (comedy, crime) = (of(&["Comedy", "Drama"]), of(&["Crime", "Thriller"]));
        let liked = |n| Leaning::of((0..n).map(|_| film(1., &comedy)));
        assert_eq!(liked(6).fits(&comedy), 1.);
        assert_eq!(liked(6).fits(&crime), 0.);
        assert_eq!(liked(6).fits(&of(&["Comedy", "Crime"])), 0.5);
        assert_eq!(liked(1).fits(&crime), 0.4, "one says little");
        assert_eq!(Leaning::default().fits(&crime), 0.5);
    }
}
