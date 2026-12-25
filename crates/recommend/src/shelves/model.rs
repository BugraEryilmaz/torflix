//! Shelves made from what the model says of films, and of series where there
//! is no catalog.

use super::*;

/// Shelves from the recommendation model. `told` says what titles are that
/// it does not know.
pub fn from_model(model: &Model, request: &Request, told: &HashMap<Key, Described>) -> Vec<Shelf> {
    let leaning = leaning(request, told, None, TitleKind::Movie);
    let reading = read(model, None, request, told, &leaning).only(request.format);
    let mut shelves = Vec::new();
    from_reading(&reading, None, request, &leaning, &mut |shelf| {
        shelves.push(shelf);
    });
    only_films(shelves)
}

/// Shelves without a catalog: those named after films that have enough on them,
/// and nothing that is there on the first one.
pub(super) fn only_films(mut shelves: Vec<Shelf>) -> Vec<Shelf> {
    let named = |shelf: &Shelf| INTERESTS.contains(&shelf.id);
    shelves.retain(|shelf| !named(shelf) || shelf.choices.len() >= FEWEST);
    let on = shelves.iter().filter(|shelf| named(shelf));
    let on: HashSet<Key> = on.flat_map(|s| &s.choices).map(|c| c.key).collect();
    for shelf in shelves.iter_mut().filter(|shelf| shelf.id == FOR_YOU) {
        shelf.choices.retain(|c| !on.contains(&c.key));
    }
    shelves
}

/// Hands `each` shelf over as soon as it is made. What is on one named after a
/// film is on the first one as well, for whoever has no place for the other.
pub(super) fn from_reading(
    reading: &crate::Reading,
    index: Option<&Index>,
    request: &Request,
    leaning: &Leaning,
    each: &mut dyn FnMut(Shelf),
) {
    let general = general(reading.liked(), request);
    let mut taken = request.exclude.clone();
    // Of what genres a film is may not be known yet, and of what kinds is.
    let films = reading.titles_of(TitleKind::Movie);
    let films = films.map(|key| (key, request.films.get(&key).map_or(&[][..], |g| &g[..])));
    let releases = request.releases.iter().map(|r| (r.key, &r.told.genres[..]));
    // The catalog does without the model's series.
    let series = reading.titles_of(TitleKind::Series);
    let series = series.filter(|_| index.is_none());
    let series: Vec<(Key, Vec<String>)> = series.map(|k| (k, genres(k, &[], None))).collect();
    let series = series.iter().map(|(key, genres)| (*key, &genres[..]));
    // Until something was liked the chosen genres are all there is to go by.
    let chosen = reading.liked() == 0 && !request.genres.is_empty();
    let told: HashMap<Key, &str> = (request.releases.iter())
        .map(|r| (r.key, r.told.overview.as_str()))
        .collect();
    // There are thousands of films, and seldom is one held against its subject.
    let minds = leaning.minds_subjects();
    let about = |key: Key| {
        if !minds {
            return Vec::new();
        }
        let known = subjects(key, index);
        match told.get(&key).filter(|_| known.is_empty()) {
            // Nobody wrote down yet what a new one is about, but it is told.
            Some(overview) => crate::traits::hinted(overview, usize::MAX),
            None => known,
        }
    };
    let many = reading.watched_by_many(WELL_KNOWN);
    let unwanted = films.chain(releases).chain(series).filter(|(key, genres)| {
        let unknown = key.0 == TitleKind::Movie && genres.is_empty();
        leaning.spurns(Some(*key), genres, &about(*key))
            || leaning.is_unasked(Some(*key), genres)
            || chosen && !unknown && !chosen_for(genres, request.genres)
    });
    taken.extend(unwanted.map(|(key, _)| key));
    let few = (1..5).contains(&reading.liked());
    let mut named = Named::of(request.history.len());
    let mut like: Vec<(String, Vec<Pick>)> = Vec::new();
    // No title stands on two shelves.
    for (id, shown) in [(NEW, SHOWN_NEW), (FOR_YOU, SHOWN), (LESSER_KNOWN, SHOWN)] {
        for (id, (name, picks)) in INTERESTS.into_iter().zip(std::mem::take(&mut like)) {
            named.after = vec![name.clone()];
            let picks = picks.into_iter();
            let choices = picks.map(|pick| of_pick(pick, general.to_owned(), &mut named));
            let mut choices = told_apart(id, one_of_world(choices.collect(), &named.after));
            for one in &mut choices {
                one.why = std::mem::take(&mut one.why).under(&named.after);
            }
            named.after.clear();
            taken.extend(choices.iter().map(|c| c.key));
            each(Shelf {
                id,
                title: Some(format!("More Like {name}")),
                choices,
            });
        }
        let picks = match id {
            NEW => reading.new_releases(request.releases, &taken, 2 * SHOWN_NEW),
            FOR_YOU => {
                let picks = reading.recommended(&taken, KEPT);
                let mut picks =
                    speaking_first(picks, reading.liked(), |pick| !pick.because.is_empty());
                for one in reading.next_parts(&taken) {
                    if picks.iter().all(|pick| pick.key != one.key) {
                        picks.push(one);
                    }
                }
                // Shelves named after a film take what suits them from this
                // one, but for its beginning.
                if reading.liked() >= FEW && request.format.allows(TitleKind::Movie) {
                    let first = picks.iter().filter(|p| p.key.0 == TitleKind::Movie);
                    let first = first.take(LEADS / 2).map(|p| p.key);
                    let mut gone: HashSet<Key> = taken.iter().copied().chain(first).collect();
                    let mut leads = Vec::new();
                    while let Some((lead, name, some)) = (like.len() < INTERESTS.len())
                        .then(|| reading.like_one(&leads, &gone, OF_INTEREST))
                        .flatten()
                    {
                        gone.extend(some.iter().map(|p| p.key));
                        leads.push(lead);
                        like.push((name, some));
                    }
                }
                picks
            }
            // Of what nobody has told the model anything, it can only say
            // that few people know it.
            _ if reading.liked() == 0 => Vec::new(),
            _ => reading.lesser_known(&taken, KEPT),
        };
        let known_genres = |key: Key| {
            let release = || request.releases.iter().find(|r| r.key == key);
            let release = || release().map(|r| &r.told.genres);
            let written = || crate::subjects::genres(key);
            request.films.get(&key).or_else(release).or_else(written)
        };
        let genres_of = |key: Key| known_genres(key).cloned().unwrap_or_default();
        let note = |key: Key| {
            let genres = known_genres(key)?;
            let first = genres.iter().find(|g| request.genres.contains(g));
            match (id == NEW, first.filter(|_| chosen)) {
                (true, Some(genre)) => Some(format!("New: {genre}, which you chose")),
                (false, Some(genre)) => Some(format!("Popular in {genre}")),
                _ => by_genre(kinds::of(key), genres, leaning, id == NEW),
            }
        };
        let spoken = |pick: &Pick| {
            // That few people know it is no reason, nor that it is new for
            // whoever watched a few.
            let bare = id == LESSER_KNOWN || id == NEW && leaning.known >= leaning::KNOWN;
            let known = leaning.known >= leaning::KNOWN;
            let kindred = || is_kindred(pick.key, &genres_of(pick.key), leaning);
            !bare || !pick.because.is_empty() || note(pick.key).is_some() && (!known || kindred())
        };
        let choices = picks.into_iter().filter(spoken).map(|pick| {
            let general = match id {
                NEW => "New, and popular now",
                _ => general,
            };
            let general = match id {
                FOR_YOU if few && many.contains(&pick.key) => "Watched by many",
                _ => general,
            };
            let general = note(pick.key).unwrap_or_else(|| general.to_owned());
            of_pick(pick, general, &mut named)
        });
        let mut choices = in_order(
            id,
            own_first(id, choices.collect(), reading.liked()),
            reading.liked(),
        );
        named.trim(&mut choices);
        taken.extend(choices.iter().take(shown).map(|c| c.key));
        each(Shelf {
            id,
            title: None,
            choices,
        });
    }
}

pub(super) fn read<'a>(
    model: &'a Model,
    index: Option<&'a Index>,
    request: &'a Request,
    told: &'a HashMap<Key, Described>,
    leaning: &'a Leaning,
) -> crate::Reading<'a> {
    let describe = |key| told.get(&key).cloned();
    model
        .read_history(request.history, request.genres, request.now_ms, describe)
        .knowing(Known {
            index,
            films: Some(request.films),
            ratings: Some(request.ratings),
            told: Some(told),
            leaning: Some(leaning),
        })
}

pub(super) fn of_pick(pick: Pick, general: String, named: &mut Named) -> Choice {
    let all: Vec<Because> = pick
        .because
        .into_iter()
        .map(|r| Because {
            shared: match r.next {
                true => Some(goes_on(&r.name)),
                false => r.about.map(|what| format!("The {what} of {}", r.name)),
            },
            kind: r.kind.filter(|_| !r.next),
            name: r.name,
            strength: r.share,
            tie: match r.alike {
                true => Tie::Alike,
                false => Tie::Audience,
            },
        })
        .collect();
    let why = Why::of(named.choose(&pick.name, &all));
    Choice {
        key: pick.key,
        name: pick.name,
        year: pick.year,
        why: Why {
            note: why.names.is_empty().then_some(general),
            ..why
        },
    }
}
