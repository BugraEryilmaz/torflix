//! Shelves made from TMDB's lists, without a model.

use super::*;

/// How much less it says that a title is on the list of one that was liked
/// if it is of no genre the viewer watches.
pub(super) const FOREIGN: f64 = 0.5;

/// How much more it says of one that is of the finer kinds of what was liked.
pub(super) const FINER: f32 = 0.4;

/// How much more it says of the next part of a story they began.
pub(super) const NEXT: f64 = 1.3;

/// How much it says of one that is of none of them.
pub(super) const STRANGE: f64 = 0.85;

/// Shelves from TMDB's lists: `found` are the related and popular titles,
/// and `fresh` what came out lately, the most popular first. `index` tells of
/// series that films go on from.
pub fn from_lists(
    found: &[Candidate],
    fresh: &[Candidate],
    taste: &Taste,
    history: &[Watched],
    index: Option<&Index>,
    names: impl Fn(Key) -> Option<(String, Option<i32>)>,
) -> Vec<Shelf> {
    let mut progress = Progress::of(history, index);
    if index.is_none() {
        let known = found.iter().filter(|c| c.key.0 == TitleKind::Series);
        let known: Vec<_> = (known)
            .filter_map(|c| {
                let (name, year) = names(c.key)?;
                Some((c.key, name, year?))
            })
            .collect();
        progress.know(
            known
                .iter()
                .map(|(key, name, year)| (*key, name.as_str(), *year)),
        );
    }
    let (found, handed_on) = from_the_beginning(found, &progress, &names);
    let (fresh, _) = from_the_beginning(fresh, &progress, &names);
    // Genres that some of what was liked is of.
    let had: Vec<_> = (taste.history.iter())
        .map(|t| (t, genres(t.key, &t.genres, index)))
        .collect();
    let leaning = Leaning::of(had.iter().map(|(t, genres)| Said {
        key: Some(t.key),
        weight: t.says.watched + t.says.away,
        genres,
        subjects: subjects(t.key, index),
    }));
    let past = taste.history.clone();
    let mut taste = taste.clone();
    // Until something was liked the chosen genres are all there is to go by.
    let chosen = leaning.known == 0 && !taste.genres.is_empty();
    let unwanted = found.iter().chain(&fresh).filter(|c| {
        let of = genres(c.key, &c.genres, index);
        leaning.spurns(Some(c.key), &of, &subjects(c.key, index))
            || leaning.is_unasked(Some(c.key), &of)
            || chosen && !chosen_for(&of, &taste.genres)
    });
    taste.exclude.extend(unwanted.map(|c| c.key));
    let poor = |c: &&Candidate| c.rating.is_some_and(|r| suggest::away(r) < f64::from(POOR));
    let bad = |c: &&Candidate| c.rating.is_some_and(|r| suggest::away(r) < f64::from(BAD));
    let poor = fresh.iter().filter(poor).chain(found.iter().filter(bad));
    taste.exclude.extend(poor.map(|c| c.key));
    let tempered = found.into_iter().map(|mut one| {
        let foreign = (1. - 2. * leaning.fits(&one.genres)).max(0.);
        one.counts = 1. - FOREIGN * f64::from(foreign);
        let own = kinds::of(one.key);
        one.counts *= f64::from(1. + FINER * leaning.drawn(own));
        if leaning.kindred(own) == Some(0.) {
            one.counts *= STRANGE;
        }
        let before = progress.goes_on_from(one.key);
        let liked = |p: &&suggest::Past| p.says.watched + p.says.away > 0.;
        if (past.iter().filter(liked)).any(|p| Some(p.key) == before) {
            one.counts *= NEXT;
        }
        one
    });
    let found: Vec<Candidate> = tempered.collect();
    // What is of a world of stories nobody here knows is nothing to be told of.
    let own = |c: &&Candidate| {
        let name = names(c.key).unwrap_or_default().0;
        !progress.is_foreign(c.key, &name)
    };
    let few = found.iter().filter(|c| is_niche(c)).filter(own);
    let few: Vec<Candidate> = few.cloned().collect();
    let fresh: Vec<Candidate> = fresh.iter().filter(own).cloned().collect();
    let mut named = Named::of(history.len());
    let mut shelves = Vec::new();
    // No title stands on two shelves.
    for (id, some, shown) in [
        (NEW, &fresh, SHOWN_NEW),
        (FOR_YOU, &found, SHOWN),
        (LESSER_KNOWN, &few, SHOWN),
    ] {
        let picks = suggest::recommend(some, &taste, KEPT);
        let picks = match id {
            FOR_YOU => speaking_first(picks, leaning.known, |s| !s.because.is_empty()),
            _ => picks,
        };
        let choices = picks.into_iter().filter_map(|mut s| {
            let of = some.iter().find(|c| c.key == s.key);
            let genres = of.map_or(&[][..], |c| &c.genres);
            let own = self::genres(s.key, genres, index);
            // TMDB relates the later part to it, and not this one: that says no
            // more than what the two are. The catalog tells that of series.
            let (name, year) = names(s.key).unwrap_or_default();
            let to = Film::new(s.key, &name, genres, year);
            let is_like = |p: &suggest::Past| {
                let told = index.is_none() || s.key.0 == TitleKind::Movie;
                told && resembles(&Film::new(p.key, &p.name, &p.genres, None), &to).is_some()
            };
            let is_on_its_list = |p: &suggest::Past| {
                let mut related = of.iter().flat_map(|c| &c.related);
                related.any(|(key, _)| *key == p.key) && !handed_on.contains(&(s.key, p.key))
            };
            s.because.retain(|(name, _)| {
                let mut own = past.iter().filter(|p| p.name == *name);
                own.any(|p| is_on_its_list(p) || is_like(p))
            });
            if id == NEW && s.because.is_empty() {
                // What is new is on no list of related titles yet.
                s.because = resembled(s.key, genres, &past, &names);
                s.note = s.note.filter(|_| s.because.is_empty());
            }
            if s.because.is_empty() {
                let known = leaning.known >= leaning::KNOWN;
                if id != FOR_YOU && known && !is_kindred(s.key, &own, &leaning) {
                    return None;
                }
                let first = taste.genres.iter().find(|g| genres.contains(g));
                s.note = match (
                    by_genre(kinds::of(s.key), genres, &leaning, id == NEW),
                    id,
                    first,
                ) {
                    (Some(note), ..) => Some(note),
                    (_, NEW, Some(genre)) if chosen => {
                        Some(format!("New: {genre}, which you chose"))
                    }
                    // Whoever watched a few is told of what is theirs.
                    (_, NEW, _) if leaning.known >= leaning::KNOWN => return None,
                    (_, NEW, _) => Some("New, and popular now".into()),
                    // That few people know it is no reason.
                    (_, LESSER_KNOWN, None) => return None,
                    (_, LESSER_KNOWN, Some(genre)) => Some(format!("{genre}, which you chose")),
                    _ => s.note,
                };
            }
            let own = kinds::of(s.key);
            let general = || {
                let general = by_genre(own, genres, &leaning, id == NEW);
                general.or_else(|| Some("Goes with what you watched".into()))
            };
            let before = progress.goes_on_from(s.key);
            listed(s, genres, &past, before, &names, &mut named, general)
        });
        let mut choices = in_order(
            id,
            own_first(id, choices.collect(), leaning.known),
            leaning.known,
        );
        named.trim(&mut choices);
        let seen = choices.iter().take(shown);
        taste.exclude.extend(seen.map(|c| c.key));
        shelves.push(Shelf {
            id,
            title: None,
            choices,
        });
    }
    shelves
}

/// Little known by how few rate it, and liked by those who do.
pub(super) fn is_niche(candidate: &Candidate) -> bool {
    let known = candidate
        .rating
        .filter(|_| !crate::subjects::is_famous(candidate.key));
    known.is_some_and(|(rating, votes)| rating >= 7. && (50..MANY_VOTES).contains(&votes))
}

/// How alike two titles are that no index has, if they are and it can be said
/// in what.
pub(super) fn resembles(own: &Film, other: &Film) -> Option<f32> {
    let told = kinds::is_worth_saying(own.kinds, other.kinds)
        && likeness::kind_of_films(own, other).is_some();
    let told = told || story::is_shared(own.key, other.key);
    let near = likeness::films(WATCHED, own, other);
    (told && near >= 1.).then_some(near)
}

/// The liked titles of a history that something new is like, with how much.
pub(super) fn resembled(
    key: Key,
    genres: &[String],
    past: &[suggest::Past],
    names: &impl Fn(Key) -> Option<(String, Option<i32>)>,
) -> Vec<(String, f64)> {
    let (name, year) = names(key).unwrap_or_default();
    let new = Film::new(key, &name, genres, year);
    let liked = past.iter().filter(|p| p.says.watched + p.says.away > 0.);
    let like = liked.filter(|p| !p.name.is_empty()).filter_map(|p| {
        let near = resembles(&Film::new(p.key, &p.name, &p.genres, None), &new)?;
        Some((p.name.clone(), f64::from(near)))
    });
    let mut like: Vec<(String, f64)> = like.collect();
    like.sort_by(|a, b| b.1.total_cmp(&a.1));
    like
}

pub(super) fn listed(
    s: suggest::Suggestion,
    genres: &[String],
    past: &[suggest::Past],
    before: Option<Key>,
    names: &impl Fn(Key) -> Option<(String, Option<i32>)>,
    named: &mut Named,
    general: impl Fn() -> Option<String>,
) -> Option<Choice> {
    let (name, year) = names(s.key).filter(|(name, _)| !name.is_empty())?;
    let to = Film::new(s.key, &name, genres, year);
    let of = |name: &str| {
        let own = past.iter().find(|p| p.name == name)?;
        Some(Film::new(own.key, name, &own.genres, None))
    };
    // That the two are alike is told by what they are, not by a list.
    let alike = |of: &str| {
        let mut own = past.iter().filter(|p| p.name == of);
        own.any(|p| resembles(&Film::new(p.key, of, &p.genres, None), &to).is_some())
    };
    // The next part of a story they liked says so before all else.
    let liked = |p: &&suggest::Past| p.says.watched + p.says.away > 0. && !p.name.is_empty();
    let before = past.iter().filter(liked).find(|p| Some(p.key) == before);
    let next = before.map(|p| Because {
        name: p.name.clone(),
        strength: f32::MAX,
        tie: Tie::Alike,
        shared: Some(goes_on(&p.name)),
        kind: None,
    });
    let others = s.because.into_iter();
    let others = others.filter(|(name, _)| before.is_none_or(|p| p.name != *name));
    let because: Vec<Because> = others
        .map(|(name, strength)| Because {
            tie: match alike(&name) {
                true => Tie::Alike,
                false => Tie::Listed,
            },
            kind: of(&name).and_then(|own| likeness::kind_of_films(&own, &to)),
            shared: of(&name)
                .filter(|_| alike(&name))
                .and_then(|own| likeness::both_about(&own, &to))
                .map(|what| format!("The {what} of {name}")),
            name,
            strength: strength as f32,
        })
        .collect();
    let because: Vec<Because> = next.into_iter().chain(because).collect();
    let why = Why::of(named.choose(&name, &because));
    // The titles that speak for it may all have been named often enough.
    let bare = why.names.is_empty() && s.note.is_none();
    let note = s.note.or_else(|| bare.then(general).flatten());
    Some(Choice {
        key: s.key,
        name,
        year,
        why: Why { note, ..why },
    })
}

/// Titles without other cuts, and without parts of stories the viewer has yet
/// to come to: what lists those speaks for the part that comes first, if that
/// is on a list as well. Says of which parts and titles of the history only
/// that is so.
pub(super) fn from_the_beginning(
    found: &[Candidate],
    progress: &Progress,
    names: &impl Fn(Key) -> Option<(String, Option<i32>)>,
) -> (Vec<Candidate>, HashSet<(Key, Key)>) {
    let mut handed_on = HashSet::new();
    let mut kept: Vec<Candidate> = Vec::new();
    let mut later: Vec<(Key, &Candidate)> = Vec::new();
    for one in found {
        let (name, year) = names(one.key).unwrap_or_default();
        match progress.next(one.key, &name, year) {
            _ if one.key.0 == TitleKind::Movie && story::other_cut(&name) => {}
            _ if progress.is_shown_again(one.key, &name, &one.genres) => {}
            Turn::After(first) => later.extend(first.map(|first| (first, one))),
            Turn::Now => kept.push(one.clone()),
        }
    }
    for (first, part) in later {
        if let Some(first) = kept.iter_mut().find(|c| c.key == first) {
            for (of, place) in &part.related {
                match first.related.iter_mut().find(|(key, _)| key == of) {
                    Some((_, own)) => *own = (*own).min(*place),
                    None => {
                        handed_on.insert((first.key, *of));
                        first.related.push((*of, *place));
                    }
                }
            }
        }
    }
    (kept, handed_on)
}
