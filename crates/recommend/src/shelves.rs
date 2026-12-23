//! Home's shelves of suggestions, put together from whatever there is to make
//! them from. The app and the evaluator both call this, so what is measured
//! is what is shown.

use std::collections::{HashMap, HashSet};

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::{self, Candidate, Key, Taste};
use torflix_core::policy::taste::Watched;

use torflix_core::settings::{Explore, Format};

use crate::blend::{Ask, Blend, Detail, Found, Origin, Weights};
use crate::suggest::turns;
use crate::{Described, Index, Model, Pick, Release, Show};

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
pub const KEPT: usize = 100;
/// A shelf of fewer is not worth its place, unless it is one of the first.
const FEWEST: usize = 8;
/// Series of the model's most watched that count as well known.
const WELL_KNOWN: usize = 400;

/// Why a title is on a shelf.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Why {
    /// Titles of the history that speak for it, the strongest first.
    pub names: Vec<String>,
    /// How many there are in all.
    pub speak: usize,
    /// Why, in other words than their names.
    pub note: Option<String>,
    /// What it shares with them, where that is known: "The time travel of
    /// Dark".
    pub line: Option<String>,
    /// How it came to be here, for whoever wants to know.
    pub detail: Option<Detail>,
}

/// A title on a shelf.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub key: Key,
    pub name: String,
    pub year: Option<i32>,
    pub why: Why,
}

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
}

/// Shelves from TMDB's lists of related and popular titles.
pub fn from_lists(
    found: &[Candidate],
    taste: &Taste,
    names: impl Fn(Key) -> Option<(String, Option<i32>)>,
) -> Vec<Shelf> {
    let choices = suggest::recommend(found, taste, KEPT)
        .into_iter()
        .filter_map(|s| {
            let (name, year) = names(s.key)?;
            Some(Choice {
                key: s.key,
                name,
                year,
                why: Why {
                    names: s.because,
                    speak: s.speak,
                    note: s.note,
                    ..Why::default()
                },
            })
        })
        .collect();
    let shelf = |id, choices| Shelf {
        id,
        title: None,
        choices,
    };
    vec![
        shelf(FOR_YOU, choices),
        shelf(NEW, Vec::new()),
        shelf(LESSER_KNOWN, Vec::new()),
    ]
}

/// Shelves from the recommendation model. `told` says what titles are that
/// it does not know.
pub fn from_model(model: &Model, request: &Request, told: &HashMap<Key, Described>) -> Vec<Shelf> {
    let reading = read(model, request, told);
    let general = general(reading.titles(), request);
    let mut taken = request.exclude.clone();
    let mut shelves = Vec::new();
    // No title stands on two shelves.
    for (id, shown) in [(NEW, SHOWN_NEW), (FOR_YOU, SHOWN), (LESSER_KNOWN, SHOWN)] {
        let picks = match id {
            NEW => reading.new_releases(request.releases, &taken, 2 * SHOWN_NEW),
            FOR_YOU => reading.recommended(&taken, KEPT),
            // Of what nobody has told the model anything, it can only say
            // that few people know it.
            _ if reading.titles() == 0 => Vec::new(),
            _ => reading.lesser_known(&taken, KEPT),
        };
        taken.extend(picks.iter().take(shown).map(|p| p.key));
        let choices = picks.into_iter().map(|p| of_pick(p, general)).collect();
        shelves.push(Shelf {
            id,
            title: None,
            choices,
        });
    }
    shelves
}

fn read<'a>(
    model: &'a Model,
    request: &'a Request,
    told: &HashMap<Key, Described>,
) -> crate::Reading<'a> {
    let describe = |key| told.get(&key).cloned();
    model
        .read_history(request.history, request.genres, request.now_ms, describe)
        .only(request.format)
}

/// Why a title is there that nothing in particular speaks for.
fn general(titles: usize, request: &Request) -> &'static str {
    match (titles, request.genres.is_empty()) {
        (1.., _) => "Goes with everything you watched",
        (0, false) => "Popular in the genres you chose",
        (0, true) => "Popular now",
    }
}

fn of_pick(pick: Pick, general: &str) -> Choice {
    Choice {
        key: pick.key,
        name: pick.name,
        year: pick.year,
        why: Why {
            note: pick.because.is_empty().then(|| general.to_owned()),
            names: pick.because.into_iter().map(|r| r.name).collect(),
            speak: pick.speak,
            ..Why::default()
        },
    }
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

impl Listed {
    fn of(&mut self, id: &str) -> Vec<Choice> {
        std::mem::take(match id {
            FOR_YOU => &mut self.for_you,
            NEW => &mut self.new,
            _ => &mut self.lesser_known,
        })
    }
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
    let reading = model.map(|m| (m, read(m, request, told)));
    let ask = Ask {
        history: request.history,
        exclude: request.exclude,
        genres: request.genres,
        now_ms: request.now_ms,
        told,
        shown: request.shown,
        listed: &[],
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
    let reading = model.map(|m| (m, read(m, request, told)));
    let listed = std::mem::take(&mut lists.series);
    let mut films = match &reading {
        Some(_) => {
            let only = Request {
                format: Format::Movies,
                ..*request
            };
            let picks = match (request.format, model) {
                (Format::Mixed | Format::Movies, Some(model)) => from_model(model, &only, told),
                _ => Vec::new(),
            };
            let mut films = Listed::default();
            for shelf in picks {
                match shelf.id {
                    NEW => films.new = shelf.choices,
                    FOR_YOU => films.for_you = shelf.choices,
                    _ => films.lesser_known = shelf.choices,
                }
            }
            films
        }
        None if request.format == Format::Series => Listed::default(),
        None => lists,
    };
    let of = |id, choices| Shelf {
        id,
        title: None,
        choices,
    };
    if request.format == Format::Movies {
        return [NEW, FOR_YOU, LESSER_KNOWN]
            .map(|id| of(id, films.of(id)))
            .into();
    }
    let ask = Ask {
        history: request.history,
        exclude: request.exclude,
        genres: request.genres,
        now_ms: request.now_ms,
        told,
        shown: request.shown,
        listed: &listed.iter().map(|c| c.key).collect::<Vec<_>>(),
    };
    let blend = Blend::new(index, reading.as_ref().map(|(m, r)| (*m, r)), &ask, weights);
    let general = general(blend.known(), request);
    let candidates = blend.candidates();
    let known = model.map(|m| m.best_known(TitleKind::Series, WELL_KNOWN));
    let shows = request
        .history
        .iter()
        .filter(|t| t.key.0 == TitleKind::Series);
    let (shows, all) = (shows.count(), request.history.len());

    let mut taken: HashSet<usize> = HashSet::new();
    let pick = |taken: &HashSet<usize>, count, value: &dyn Fn(usize) -> Option<f32>| {
        blend.choose(&candidates, count, |i| {
            (!taken.contains(&i)).then(|| value(i)).flatten()
        })
    };
    // With films between them fewer series are seen of a shelf.
    let of_both = |shown: usize| match request.format {
        Format::Mixed => turns(vec![0; shown], vec![1; shown], shown, shows, all)
            .into_iter()
            .sum(),
        _ => shown,
    };
    let mut shelves = Vec::new();
    let mut put = |taken: &mut HashSet<usize>, id, title: Option<String>, found: Vec<Found>| {
        let mut series: Vec<(usize, Choice)> = Vec::new();
        for found in found {
            let show = index.show(found.at);
            if let Some(key) = show.key().or_else(|| resolve(show))
                && !request.exclude.contains(&key)
            {
                series.push((
                    found.at,
                    of_found(&blend, show, key, found, &listed, general),
                ));
            }
        }
        let own = matches!(id, NEW | FOR_YOU | LESSER_KNOWN);
        if !own && series.len() < FEWEST {
            return;
        }
        let shown = if id == NEW { SHOWN_NEW } else { SHOWN };
        let seen = if own { of_both(shown) } else { shown };
        taken.extend(series.iter().take(seen).map(|(at, _)| *at));
        let series = series.into_iter().map(|(_, choice)| choice).collect();
        let choices = match own {
            true => turns(films.of(id), series, KEPT, shows, all),
            false => series,
        };
        shelves.push(Shelf { id, title, choices });
    };

    let new = pick(&taken, 2 * SHOWN_NEW, &|i| {
        blend.is_new(i).then(|| blend.value(i))
    });
    put(&mut taken, NEW, None, new);

    let mut best = pick(&taken, KEPT, &|i| Some(blend.value(i)));
    if let Some(every) = request.explore.every().filter(|_| blend.known() > 0) {
        // One in so many strays from what is usual, and says so.
        let had: HashSet<usize> = best.iter().take(SHOWN).map(|f| f.at).collect();
        let stray = pick(&taken, SHOWN, &|i| {
            (!had.contains(&i)).then(|| blend.different(i)).flatten()
        });
        let mut at = every - 1;
        for mut stray in stray {
            if at >= best.len().min(SHOWN) {
                break;
            }
            best.retain(|f| f.at != stray.at);
            stray.because.clear();
            stray.detail.from.push(Origin::Stray);
            best.insert(at, stray);
            at += every;
        }
    }
    put(&mut taken, FOR_YOU, None, best);

    // An interest gets a shelf once several series make it one, and only
    // where there is another: else it would be the first shelf again.
    let whole: usize = blend.interests.iter().map(|i| i.members.len()).sum();
    let strong: Vec<_> = blend
        .interests
        .iter()
        .filter(|i| i.members.len() >= 3 && i.members.len() * 8 >= whole)
        .collect();
    if strong.len() > 1 {
        for (id, interest) in INTERESTS.into_iter().zip(strong) {
            let found = pick(&taken, SHOWN, &|i| {
                let near = blend.near(i, interest);
                (near > 0.2).then(|| 6. * near + 0.5 * blend.value(i))
            });
            let names: Vec<String> = interest
                .members
                .iter()
                .map(|m| blend.name_of(*m))
                .filter(|n| !n.is_empty())
                .take(2)
                .collect();
            let title = match &names[..] {
                [] => continue,
                [one] => format!("More Like {one}"),
                more => format!("More Like {}", more.join(" and ")),
            };
            put(&mut taken, id, Some(title), found);
        }
    }

    // Of what nobody has told anything, only that few people know it is
    // known.
    let few = match blend.known() {
        0 => Vec::new(),
        _ => pick(&taken, KEPT, &|i| {
            blend.is_niche(i, known.as_ref()).then(|| blend.value(i))
        }),
    };
    put(&mut taken, LESSER_KNOWN, None, few);

    if request.explore != Explore::Never && blend.known() >= 5 {
        let mut other = pick(&taken, SHOWN, &|i| blend.different(i));
        for found in &mut other {
            found.because.clear();
            found.detail.from.push(Origin::Stray);
        }
        put(&mut taken, DIFFERENT, None, other);
    }
    shelves
}

fn of_found(
    blend: &Blend,
    show: &Show,
    key: Key,
    found: Found,
    listed: &[Choice],
    general: &str,
) -> Choice {
    let stray = found.detail.from.contains(&Origin::Stray);
    if found.because.is_empty()
        && !stray
        && let Some(listed) = listed.iter().find(|c| c.key == key)
    {
        // Only the lists know why.
        return Choice {
            why: Why {
                detail: Some(found.detail),
                ..listed.why.clone()
            },
            ..listed.clone()
        };
    }
    let note = match (found.because.is_empty(), stray) {
        (false, _) => None,
        (true, true) => Some("A change from what you usually watch".to_owned()),
        // Not on a list of what is popular, so it is not said to be.
        (true, false) if blend.known() == 0 => Some("Well liked by many".to_owned()),
        (true, false) => Some(general.to_owned()),
    };
    let named: Vec<(String, Option<String>)> = found
        .because
        .iter()
        .map(|(at, shared)| (blend.name_of(*at), shared.clone()))
        .collect();
    let shared: Vec<String> = named
        .iter()
        .filter_map(|(name, shared)| Some(format!("the {} of {name}", shared.as_ref()?)))
        .take(2)
        .collect();
    let line = (!shared.is_empty()).then(|| {
        let line = shared.join(" and ");
        format!("T{}", &line[1..])
    });
    Choice {
        key,
        name: show.name.clone(),
        year: show.year(),
        why: Why {
            names: named.into_iter().map(|(name, _)| name).collect(),
            speak: found.speak,
            note,
            line,
            detail: Some(found.detail),
        },
    }
}
