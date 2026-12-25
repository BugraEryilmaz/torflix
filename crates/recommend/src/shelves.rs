//! Home's shelves of suggestions, put together from whatever there is to make
//! them from. The app and the evaluator both call this, so what is measured
//! is what is shown.

mod cards;
mod lists;
mod model;
mod order;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::{self, Candidate, Key, Taste, Tie};
use torflix_core::policy::taste::Watched;

use torflix_core::settings::{Explore, Format};

use crate::blend::{Ask, Because, Blend, Detail, Found, Interest, Origin, Weights, judged};
use crate::kinds::{self, Kind};
use crate::leaning::{self, Leaning, Said};
use crate::likeness::{self, Film, WATCHED};
use crate::story::{self, Progress, Turn};
use crate::suggest::{BAD, MANY_VOTES, turns};
use crate::{Described, Index, Known, Model, Pick, Release, Show};

pub(crate) use cards::goes_on;
pub use cards::{Choice, Why, is_from, named};
pub use lists::from_lists;
pub use model::from_model;

use cards::*;
use model::{from_reading, only_films, read};
use order::*;

/// Home's shelves, by the names their picks are saved under.
pub const FOR_YOU: &str = "for you";
pub const NEW: &str = "new";
pub const LESSER_KNOWN: &str = "lesser known";
pub const DIFFERENT: &str = "different";
/// One for each of the viewer's strongest interests.
pub const INTERESTS: [&str; 2] = ["interest 1", "interest 2"];
/// Picks shown of a shelf.
pub const SHOWN: usize = 40;
/// New releases shown. There are fewer to choose from.
pub const SHOWN_NEW: usize = 20;
/// More is made than shown, so that one taken off leaves no gap.
pub const KEPT: usize = 70;
/// Liked titles from which on there are shelves for interests.
const FEW: usize = 3;
/// Picks of the first shelf that no other takes from it.
const LEADS: usize = 20;
/// Series on the shelf of an interest. More would leave little of what the
/// viewer goes for to the end of the first shelf.
const OF_INTEREST: usize = 24;
/// A shelf of fewer is not worth its place, unless it is one of the first.
const FEWEST: usize = 8;
/// Series of the model's most watched that count as well known.
const WELL_KNOWN: usize = 400;

#[derive(Clone, Debug, PartialEq)]
pub struct Shelf {
    pub id: &'static str,
    /// What it is called, where its name does not say it.
    pub title: Option<String>,
    pub choices: Vec<Choice>,
}

/// What a shelf is made from, whichever way it is made.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub history: &'a [Watched],
    /// Never suggested.
    pub exclude: &'a HashSet<Key>,
    pub genres: &'a [String],
    pub releases: &'a [Release],
    pub now_ms: i64,
    pub format: Format,
    pub explore: Explore,
    /// On how many days each was shown and not opened.
    pub shown: &'a HashMap<Key, u32>,
    /// Of what genres films are, as far as that is known. The model does not
    /// say.
    pub films: &'a HashMap<Key, Vec<String>>,
    /// What most people rate titles, from 1 to 10, and how many did. The
    /// index knows it of series.
    pub ratings: &'a HashMap<Key, (f32, u32)>,
}

/// How far below the usual a rating is that keeps a new release off its shelf.
pub(crate) const POOR: f32 = -0.5;

/// Of what genres a title is: the catalog knows it better of a series.
fn genres(key: Key, own: &[String], index: Option<&Index>) -> Vec<String> {
    if let Some(show) = index.and_then(|index| Some(index.show(index.find(key)?))) {
        return show.genres.clone();
    }
    let written = crate::subjects::genres(key).filter(|_| own.is_empty());
    written.map_or(own, |g| &g[..]).to_vec()
}

/// What a title is about, as far as that is known for certain.
fn subjects(key: Key, index: Option<&Index>) -> Vec<&'static str> {
    let known = index.and_then(|index| Some(index.subjects(index.find(key)?)));
    known.unwrap_or_else(|| crate::subjects::of(key).to_vec())
}

/// Whether a title is what somebody means who chose these genres: most of what
/// tells something of it is among them, and it is no horror nobody asked for.
/// "Jackass" is a documentary by one of its three genres.
pub(crate) fn chosen_for(genres: &[String], chosen: &[String]) -> bool {
    let is = |g: &str| chosen.iter().any(|c| c == g);
    let drama = is("Drama");
    let some = genres.iter().map(String::as_str);
    let some: Vec<&str> = match drama {
        true => some.collect(),
        false => leaning::telling(genres).collect(),
    };
    let of = some.iter().filter(|g| is(g)).count();
    let any = of > 0 || genres.iter().any(|g| is(g));
    any && 2 * of >= some.len().min(4) && (is("Horror") || !some.contains(&"Horror"))
}

/// The genres of a history, as far as they are known, to set titles of a kind
/// against. The catalog does not mean the same by a genre as those who give
/// films theirs, and it knows no film, so for films it is not asked.
fn leaning(
    request: &Request,
    told: &HashMap<Key, Described>,
    index: Option<&Index>,
    kind: TitleKind,
) -> Leaning {
    let judged = judged(request.history, request.now_ms);
    let of = |title: &Watched| {
        let film = || request.films.get(&title.key);
        let told = || told.get(&title.key).map(|t| &t.genres);
        let own = film().or_else(told).map_or(&[][..], |g| &g[..]);
        genres(title.key, own, index.filter(|_| kind == TitleKind::Series))
    };
    let all: Vec<Vec<String>> = request.history.iter().map(of).collect();
    let had = request.history.iter().zip(&judged).zip(&all);
    Leaning::of(had.map(|((title, (_, weight)), genres)| Said {
        key: Some(title.key),
        weight: *weight,
        genres,
        // What a synopsis hints at says enough of a series, beside others.
        subjects: subjects(title.key, index.filter(|_| kind == TitleKind::Series)),
    }))
}

/// The same for a series, of which more can be told.
fn general_of(
    show: &Show,
    new: bool,
    likes: usize,
    request: &Request,
    leaning: &Leaning,
) -> String {
    if let Some(note) = by_genre(likeness::kinds_of(show), &show.genres, leaning, new) {
        return note;
    }
    let chosen = request.genres.iter().find(|g| show.genres.contains(g));
    let liked = show.rating.is_some_and(|r| r >= 7.5);
    let what = match (likes, chosen, show.fame) {
        (0, Some(genre), 90..) => format!("Popular in {genre}"),
        (0, Some(genre), _) => format!("{genre}, which you chose"),
        (_, _, 90..) if liked => "Well liked by many".to_owned(),
        (_, _, 90..) => "Watched by many".to_owned(),
        _ => general(likes.max(1), request).to_owned(),
    };
    match new {
        true => format!("New: {}{}", what[..1].to_lowercase(), &what[1..]),
        false => what,
    }
}

/// Why a title is there when not even that is known.
fn general(likes: usize, request: &Request) -> &'static str {
    match (likes, request.genres.is_empty()) {
        // A few titles do not make a whole.
        (5.., _) => "Goes with what you watch as a whole",
        (1.., _) => "A guess from the little you watched so far",
        (0, false) => "Popular in the genres you chose",
        (0, true) => "Popular now",
    }
}

/// Say of a series that it is there because it is unlike the history.
/// Where it has something of a title that was liked all the same, that is
/// said too.
fn strayed(found: &mut Found, blend: &Blend, index: &Index) {
    found.because.clear();
    found.detail.from.push(Origin::Stray);
    let show = index.show(found.at);
    // Of what kind it is says more than its genre does.
    let kind = kinds::known_for(likeness::kinds_of(show)).iter();
    let kind = kind.copied().find(|kind| !kinds::is_vague(*kind));
    let genre = blend.genres().rare(show).filter(|genre| *genre != "Drama");
    let note = match (genre, kind) {
        (Some(_), Some(kind)) => format!("{}, for a change", kinds::name(kind)),
        (Some(genre), None) => format!("{genre}, for a change"),
        (None, _) => "A change from what you usually watch".to_owned(),
    };
    found.note = Some(match blend.in_common(found.at) {
        Some((what, name)) => format!("{note}, with the {what} of {name}"),
        None => note,
    });
}

/// What there is beside the index: films to stand between the series, and
/// series found by lists of related titles.
#[derive(Default)]
pub struct Listed {
    pub series: Vec<Choice>,
    pub for_you: Vec<Choice>,
    pub new: Vec<Choice>,
    pub lesser_known: Vec<Choice>,
}

/// What speaks for each series of the index, shelves aside, by the names of
/// [`Blend::parts`]: their sum is what it is worth. For measuring; one that
/// is excluded is left out.
pub fn worth(
    index: &Index,
    model: Option<&Model>,
    request: &Request,
    told: &HashMap<Key, Described>,
    weights: &Weights,
) -> HashMap<Key, [f32; crate::blend::PARTS]> {
    let leaning = leaning(request, told, Some(index), TitleKind::Series);
    let reading = model.map(|m| (m, read(m, Some(index), request, told, &leaning)));
    let ask = Ask {
        history: request.history,
        exclude: request.exclude,
        genres: request.genres,
        now_ms: request.now_ms,
        told,
        shown: request.shown,
        listed: &[],
        leaning: &leaning,
    };
    let blend = Blend::new(index, reading.as_ref().map(|(m, r)| (*m, r)), &ask, weights);
    let shows = index.shows().iter().enumerate();
    let keys = shows.filter_map(|(i, s)| Some((s.key()?, blend.parts(i).map(|(_, v)| v))));
    keys.filter(|(k, _)| !request.exclude.contains(k)).collect()
}

/// Shelves with series from the index, told by the model as well where there
/// is one. `resolve` finds the number of a series that has none in the
/// index; one it does not find is left out, as nothing could open it.
/// `lists` are what is suggested without a model.
pub fn from_index(
    index: &Index,
    model: Option<&Model>,
    request: &Request,
    told: &HashMap<Key, Described>,
    weights: &Weights,
    mut lists: Listed,
    resolve: &dyn Fn(&Show) -> Option<Key>,
) -> Vec<Shelf> {
    let against_films = leaning(request, told, Some(index), TitleKind::Movie);
    let leaning = leaning(request, told, Some(index), TitleKind::Series);
    // The index knows more of series, so only films are taken from this.
    let reading = model.map(|m| {
        let reading = read(m, Some(index), request, told, &against_films);
        (m, reading.only(Format::Movies))
    });
    let listed = std::mem::take(&mut lists.series);
    let of_films = |each: &mut dyn FnMut(Shelf)| match &reading {
        Some((_, reading)) if request.format.allows(TitleKind::Movie) => {
            from_reading(reading, Some(index), request, &against_films, each);
        }
        None if request.format != Format::Series => {
            for (id, choices) in [
                (NEW, lists.new),
                (FOR_YOU, lists.for_you),
                (LESSER_KNOWN, lists.lesser_known),
            ] {
                each(Shelf {
                    id,
                    title: None,
                    choices,
                });
            }
        }
        _ => {}
    };
    if request.format == Format::Movies {
        let mut shelves = Vec::new();
        of_films(&mut |shelf| shelves.push(shelf));
        return only_films(shelves);
    }
    let ask = Ask {
        history: request.history,
        exclude: request.exclude,
        genres: request.genres,
        now_ms: request.now_ms,
        told,
        shown: request.shown,
        listed: &listed.iter().map(|c| c.key).collect::<Vec<_>>(),
        leaning: &leaning,
    };
    let known = reading.as_ref().map(|(m, r)| (*m, r));
    // Films and series do not depend on each other, and both take a while.
    std::thread::scope(|scope| {
        let (made, films) = mpsc::channel();
        scope.spawn(move || {
            of_films(&mut |shelf| {
                // Nobody waits any more only if the series failed.
                let _ = made.send(shelf);
            });
        });
        // They come in the order they are made in, and not all of them are:
        // what comes before the one asked for is kept.
        let kept = RefCell::new(Vec::<Shelf>::new());
        let films = |id: &str| -> Option<Shelf> {
            let mut kept = kept.borrow_mut();
            let known = kept.iter().find(|shelf| shelf.id == id).cloned();
            known.or_else(|| {
                films.iter().find(|shelf| {
                    kept.push(shelf.clone());
                    shelf.id == id
                })
            })
        };
        let blend = Blend::new(index, known, &ask, weights).find(known);
        among_films(&blend, model, request, &leaning, &listed, &films, resolve)
    })
}

/// The shelves with the series of `blend`, and between them the `films` of
/// each, asked for in the order they are made in. `listed` are the series that
/// TMDB's lists hold.
fn among_films(
    blend: &Blend,
    model: Option<&Model>,
    request: &Request,
    leaning: &Leaning,
    listed: &[Choice],
    films: &dyn Fn(&str) -> Option<Shelf>,
    resolve: &dyn Fn(&Show) -> Option<Key>,
) -> Vec<Shelf> {
    let index = blend.index;
    let known = model.map(|m| m.best_known(TitleKind::Series, WELL_KNOWN));
    let shows = request
        .history
        .iter()
        .filter(|t| t.key.0 == TitleKind::Series);
    let (shows, all) = (shows.count(), request.history.len());

    let mut taken: HashSet<usize> = HashSet::new();
    let pick = |taken: &HashSet<usize>, count, mixed, value: &dyn Fn(usize) -> Option<f32>| {
        let free = |i: usize| (!taken.contains(&i)).then(|| value(i)).flatten();
        blend.choose(count, mixed, free, |show| story::line(&show.name))
    };
    let genres = blend.genres();
    // Unlike what is watched is only told once it is known what that is.
    let strays = genres.leaning.known >= leaning::KNOWN;
    // What is of a world of stories they watched, or goes by a name of it, is
    // no change.
    let watched = request.history.iter();
    let watched: Vec<_> = watched.map(|t| story::World::of(t.key, &t.name)).collect();
    let is_known = |i: usize| {
        let show = index.show(i);
        let own = show.key().map(|key| story::World::of(key, &show.name));
        own.is_some_and(|own| watched.iter().any(|other| own.is_shared(other)))
    };
    // Of what strays each genre is there by turns.
    let stray = |taken: &HashSet<usize>, had: &HashSet<usize>| {
        let free = |i: usize| {
            let free = !taken.contains(&i) && !had.contains(&i) && !is_known(i);
            free.then(|| blend.different(i)).flatten()
        };
        blend.choose(SHOWN, false, free, |show| {
            genres.rare(show).unwrap_or_default().to_owned()
        })
    };
    let mut named = Named::of(all);
    // What has a place on a shelf named after a film has none on the first.
    let on_film_shelves = RefCell::new(HashSet::<Key>::new());
    let mut shelves = Vec::new();
    let mut put = |taken: &mut HashSet<usize>, id, after: &[String], found: Vec<Found>| {
        named.after = after.to_vec();
        let title = (!after.is_empty()).then(|| format!("More Like {}", after.join(" and ")));
        let mut series: Vec<(usize, Choice)> = Vec::new();
        for found in found {
            let show = index.show(found.at);
            if let Some(key) = show.key().or_else(|| resolve(show))
                && !request.exclude.contains(&key)
            {
                let at = found.at;
                let general = general_of(show, id == NEW, blend.known(), request, leaning);
                let strange = leaning.is_strange(likeness::kinds_of(show));
                let vague = strange
                    || !blend.is_usual_form(at)
                    || by_genre(likeness::kinds_of(show), &show.genres, leaning, false).is_none();
                let bare = id == LESSER_KNOWN || id == NEW && leaning.known >= leaning::KNOWN;
                let known = leaning.known >= leaning::KNOWN;
                let kindred = is_kindred(key, &show.genres, leaning);
                let vague = vague || known && !kindred;
                if bare && vague && !found.speaks() {
                    // That few people know it is no reason, nor that it is new
                    // for whoever watched a few.
                    continue;
                }
                // The catalog knows better than genres do what is like what.
                let mut listed = listed.iter().find(|c| c.key == key).cloned();
                if let Some(Choice { why, .. }) = &mut listed {
                    let like = why.names.iter().filter_map(|n| blend.related(at, n));
                    let mut like: Vec<Because> = like.collect();
                    like.retain(|b| b.kind.is_some() || b.shared.is_some());
                    let kind = like.first().and_then(|b| b.kind.clone());
                    like.retain(|b| b.kind == kind);
                    if like.is_empty() {
                        why.tie = Tie::Listed;
                    } else {
                        *why = Why::of((like.clone(), like.len(), Tie::Alike));
                    }
                    if why.names.is_empty() {
                        why.note = Some(general.clone());
                    }
                }
                let choice = of_found(show, key, found, listed, general, &mut named);
                series.push((at, choice));
            }
        }
        let own = matches!(id, NEW | FOR_YOU | LESSER_KNOWN);
        let shown = if id == NEW { SHOWN_NEW } else { SHOWN };
        let places: HashMap<Key, usize> = series.iter().map(|(at, c)| (c.key, *at)).collect();
        let series = series.into_iter().map(|(_, choice)| choice).collect();
        let films = if own { films(id) } else { None };
        let mut films = films.map_or(Vec::new(), |shelf| shelf.choices);
        films.retain(|c| !on_film_shelves.borrow().contains(&c.key));
        let series = own_first(id, series, blend.known());
        let choices = match own {
            // What was added for a part of the taste stands at the end.
            true => turns(films, series, 2 * KEPT, shows, all),
            false => one_of_world(series, after),
        };
        let mut choices = in_order(id, choices, blend.known());
        for one in &mut choices {
            one.why = std::mem::take(&mut one.why).under(after);
        }
        let choices = match (id, request.explore) {
            (FOR_YOU, Explore::Sometimes) => settled(choices),
            _ => choices,
        };
        if !own && choices.len() < FEWEST {
            return;
        }
        let mut choices = choices;
        if own {
            named.trim(&mut choices);
        }
        let seen = choices.iter().take(shown);
        taken.extend(seen.filter_map(|c| places.get(&c.key)));
        shelves.push(Shelf { id, title, choices });
    };

    let new = pick(&taken, 2 * SHOWN_NEW, true, &|i| {
        let new = blend.is_new(i) && blend.vouched(i) && blend.fits(i) && !blend.is_foreign(i);
        new.then(|| blend.beside(i))
    });
    put(&mut taken, NEW, &[], new);

    // With neither a model nor lists only this tells what is any good.
    let alone = listed.is_empty() && model.is_none();
    // Of whoever watched nothing yet nothing is known that lists of what is
    // popular, or the model, do not say better.
    let nothing = blend.known() == 0 && !alone;
    let mut best = pick(&taken, KEPT, false, &|i| {
        if nothing {
            // A model knows as well what most people like.
            let by_model = blend.of_model(i).map(|value| 10. * value);
            let by_list = || blend.place(i).map(|place| -(place as f32));
            if let Some(value) = by_model.or_else(by_list) {
                return Some(1000. + value);
            }
        }
        if !blend.is_known(i) || blend.is_bad(i) {
            return None;
        }
        Some(if alone {
            (blend.value(i) + blend.beside(i)) / 2.
        } else {
            blend.value(i)
        })
    });
    best = blend.mostly_rated(best);
    // That a list relates it to something liked is a tie as well.
    let related = |at: usize| {
        let key = index.show(at).key();
        let mut listed = listed.iter().filter(|c| Some(c.key) == key);
        listed.any(|c| !c.why.names.is_empty())
    };
    // The next part of a story they liked is there, however far down it stands,
    // and enough of what something speaks for.
    let mut more = Vec::new();
    if blend.known() >= leaning::KNOWN {
        let all = blend.best(|i| !taken.contains(&i));
        let speak = best.iter().filter(|f| f.speaks()).count();
        let had: HashSet<usize> = best.iter().map(|f| f.at).collect();
        let rest = all.into_iter().filter(|i| !had.contains(i));
        more.extend(blend.speaking(rest, ONCE.saturating_sub(speak)));
    }
    more.extend(blend.next_parts(|i| !taken.contains(&i)));
    for one in more {
        if best.iter().all(|found| found.at != one.at) {
            best.push(one);
        }
    }
    best = speaking_first(best, blend.known(), |f| f.speaks() || related(f.at));
    if let Some(every) = request.explore.every().filter(|_| strays) {
        // One in so many strays from what is usual, and says so.
        let had: HashSet<usize> = best.iter().take(SHOWN).map(|f| f.at).collect();
        let mut at = every - 1;
        for mut stray in stray(&taken, &had) {
            if at >= best.len().min(SHOWN) {
                break;
            }
            best.retain(|f| f.at != stray.at);
            strayed(&mut stray, blend, index);
            best.insert(at, stray);
            at += every;
        }
    }
    // Each interest gets a shelf, the ones that several series make first, and
    // after the strongest of all what is of these months. It takes what suits
    // it best from the first shelf, but for its beginning.
    // Where there is only one interest it can have both shelves, named after
    // titles that are not like each other.
    let mut strong: Vec<_> = blend.groups.iter().filter(|g| g.share >= 0.08).collect();
    strong.sort_by_key(|g| g.len() < 2);
    if let Some((_, others)) = strong.split_first_mut() {
        others.sort_by(|a, b| blend.lately(b).total_cmp(&blend.lately(a)));
    }
    strong.extend(blend.groups.first().filter(|_| strong.len() == 1));
    let mut interests: Vec<Interest> = Vec::new();
    let mut on: Vec<Vec<Found>> = Vec::new();
    if blend.known() >= FEW {
        let first = best.iter().take(LEADS).map(|f| f.at);
        let mut gone: HashSet<usize> = taken.iter().copied().chain(first).collect();
        for group in strong {
            if on.len() == INTERESTS.len() {
                break;
            }
            let free = |i| !gone.contains(&i) && blend.vouched(i) && blend.spoken(i);
            let interest = blend.interest(group, &interests, free);
            let found = pick(&gone, OF_INTEREST, false, &|i| {
                let alike = interest.near.get(&i)?;
                Some(blend.of_interest(i, group, *alike))
            });
            let mut found = blend.mostly_rated(found);
            // Each is there for being like what the shelf is named after, and
            // says so before all else.
            for one in &mut found {
                let most = one.because.first().map_or(1., |b| b.strength);
                let names = &interest.names;
                one.because.retain(|b| !names.contains(&b.name));
                for lead in interest.leads.iter().rev() {
                    one.because
                        .insert(0, blend.because(one.at, *lead, 2. * most));
                }
            }
            // Only what will stand there is taken from the first shelf.
            let key = |f: &Found| {
                let show = index.show(f.at);
                let key = show.key().or_else(|| resolve(show));
                key.filter(|key| !request.exclude.contains(key))
            };
            let cards = found.iter().filter_map(|f| {
                Some(Choice {
                    key: key(f)?,
                    name: index.show(f.at).name.clone(),
                    year: None,
                    why: Why::default(),
                })
            });
            let cards = one_of_each(one_of_world(cards.collect(), &interest.names));
            let mut cards: HashSet<Key> = cards.into_iter().map(|c| c.key).collect();
            found.retain(|f| key(f).is_some_and(|key| cards.remove(&key)));
            if found.len() >= FEWEST {
                gone.extend(found.iter().map(|f| f.at));
                interests.push(interest);
                on.push(found);
            }
        }
        best.retain(|f| on.iter().flatten().all(|other| other.at != f.at));
    }
    // Where series do not fill them, those named after films stand there.
    let made = INTERESTS.into_iter().filter_map(films);
    let made = made.filter(|shelf| shelf.choices.len() >= FEWEST);
    let free = INTERESTS.into_iter().skip(interests.len());
    let film_shelves: Vec<Shelf> = free
        .zip(made)
        .map(|(id, shelf)| Shelf { id, ..shelf })
        .collect();
    let films_on = film_shelves.iter().flat_map(|s| &s.choices);
    on_film_shelves.borrow_mut().extend(films_on.map(|c| c.key));
    put(&mut taken, FOR_YOU, &[], best);
    for ((id, interest), found) in INTERESTS.into_iter().zip(&interests).zip(on) {
        put(&mut taken, id, &interest.names, found);
    }

    // Of what nobody has told anything, only that few people know it is
    // known.
    let few = blend.mostly_rated(match blend.known() {
        0 => Vec::new(),
        _ => pick(&taken, KEPT, true, &|i| {
            let few = blend.is_niche(i, known.as_ref()) && !blend.is_foreign(i);
            few.then(|| blend.beside(i))
        }),
    });
    put(&mut taken, LESSER_KNOWN, &[], few);

    if request.explore != Explore::Never && strays {
        let other = stray(&taken, &HashSet::new());
        let mut other = mixed(other, |found| {
            let show = index.show(found.at);
            match show.form.as_str() {
                "Scripted" | "Animation" => genres.rare(show).unwrap_or_default().to_owned(),
                // What was filmed as it is has many genres and one manner.
                _ => String::new(),
            }
        });
        for found in &mut other {
            strayed(found, blend, index);
        }
        put(&mut taken, DIFFERENT, &[], other);
    }
    let after = [LESSER_KNOWN, DIFFERENT];
    let place = shelves.iter().position(|shelf| after.contains(&shelf.id));
    let place = place.unwrap_or(shelves.len());
    shelves.splice(place..place, film_shelves);
    shelves
}

fn of_found(
    show: &Show,
    key: Key,
    found: Found,
    related: Option<Choice>,
    general: String,
    named: &mut Named,
) -> Choice {
    let stray = found.note.is_some();
    if found.because.is_empty()
        && !stray
        && let Some(listed) = &related
    {
        // Only the lists know why.
        return Choice {
            why: Why {
                detail: Some(found.detail),
                ..listed.why.clone()
            },
            name: match listed.name.as_str() {
                "" => show.name.clone(),
                name => name.to_owned(),
            },
            ..listed.clone()
        };
    }
    let mut all = found.because;
    if let Some(listed) = &related {
        // Being on its list of related titles bears a likeness out.
        for one in &mut all {
            if listed.why.names.contains(&one.name) {
                one.strength *= 1.5;
            }
        }
        all.sort_by(|a, b| b.strength.total_cmp(&a.strength));
    }
    let why = Why::of(named.choose(&show.name, &all));
    let nobody = why.names.is_empty();
    // Of what kind it and something they liked are is told by itself.
    let general = match found.kin.as_ref().filter(|_| nobody && all.is_empty()) {
        Some(kin) if general.starts_with("New") => format!("New: {kin}, which you watch"),
        Some(kin) => format!("{kin}, which you watch"),
        None => general,
    };
    Choice {
        key,
        name: show.name.clone(),
        year: show.year(),
        why: Why {
            note: found.note.or_else(|| nobody.then_some(general)),
            detail: Some(found.detail),
            kin: found.kin.is_some(),
            ..why
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_leaves_the_first_shelf_only_for_one_that_is_there() {
        let shelf = |id, films: std::ops::Range<u64>| Shelf {
            id,
            title: None,
            choices: films
                .map(|id| Choice {
                    key: (TitleKind::Movie, id),
                    name: String::new(),
                    year: None,
                    why: Why::default(),
                })
                .collect(),
        };
        let made = only_films(vec![
            shelf(FOR_YOU, 0..30),
            shelf(INTERESTS[0], 10..20),
            // Too short to be shown.
            shelf(INTERESTS[1], 20..23),
        ]);
        let ids: Vec<&str> = made.iter().map(|s| s.id).collect();
        assert_eq!(ids, [FOR_YOU, INTERESTS[0]]);
        let left: Vec<u64> = made[0].choices.iter().map(|c| c.key.1).collect();
        assert_eq!(left, (0..10).chain(20..30).collect::<Vec<_>>());
    }

    #[test]
    fn a_chosen_genre_is_what_a_title_is_mostly_of() {
        let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
        let fits = |genres: &[&str], chosen: &[&str]| chosen_for(&of(genres), &of(chosen));
        // A concert, and "Jackass".
        assert!(fits(&["Documentary", "Music"], &["Documentary"]));
        assert!(!fits(
            &["Action", "Comedy", "Documentary"],
            &["Documentary"]
        ));
        // Nobody asked for the horror.
        assert!(!fits(&["Horror", "Mystery"], &["Comedy", "Mystery"]));
        assert!(fits(&["Horror", "Mystery"], &["Horror"]));
        // Nearly anything is a drama, unless that is what was chosen.
        assert!(fits(&["Crime", "Drama"], &["Crime"]));
        assert!(fits(&["Crime", "Drama"], &["Drama"]) && fits(&["Drama"], &["Drama"]));
        assert!(!fits(&["Drama"], &["Crime"]) && !fits(&[], &["Crime"]));
    }
}
