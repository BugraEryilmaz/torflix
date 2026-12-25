//! When two titles may be said to be alike. That is another claim than that
//! those who like one like the other: many a fan of "Chernobyl" watched
//! "Barbie". The numbers were fitted to pairs judged by hand, in
//! `tools/recommender/pairs.json`; `torflix-evaluate --pairs` counts how many
//! of them come out right.

use std::collections::HashSet;

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;

use crate::Described;
use crate::index::{Index, Show};
use crate::kinds::{self, Kind};
use crate::leaning::for_children;
use crate::story;
use crate::subjects;
use crate::traits::{TERMS, find};
use crate::words::plain_name;

/// Genres that can be of anything.
const BROAD: [&str; 3] = ["Drama", "Documentary", "Reality"];

/// Genres of so much that two titles of one need more in common than others.
const WIDE: [&str; 4] = ["Comedy", "Thriller", "Action", "Adventure"];

/// How much the genres of two series are the same, from 0 to 1.
fn genres(a: &[String], b: &[String]) -> f32 {
    // Nearly anything is a drama, which says little, and a documentary can be
    // of anything.
    let weight = |g: &String| match g.as_str() {
        g if BROAD.contains(&g) => 0.3,
        _ => 1.,
    };
    let both: f32 = a.iter().filter(|g| b.contains(g)).map(weight).sum();
    let all = a.iter().chain(b.iter().filter(|g| !a.contains(g)));
    // Two that are dramas and nothing else are not the same for that.
    both / all.map(weight).sum::<f32>().max(1.)
}

/// What two series of an index have in common beside their facts.
pub(crate) struct Common {
    /// How alike what they are about is, less how much either is like what
    /// everybody looks at: some descriptions are near to all others.
    pub about: f32,
    /// Subjects that both are about for certain.
    pub sure: usize,
    /// The finer kinds that both are of.
    pub kinds: kinds::Common,
}

/// How alike two series are: 1 is enough to say so.
pub(crate) fn series(common: &Common, a: &Show, b: &Show) -> f32 {
    // "Friendship" stands in every other synopsis, "time travel" does not.
    let telling = subjects_of(a).filter(|t| b.traits.contains(t)).count();
    // Both are of one catalog, which spells a name one way.
    let makers = a.creators.iter().filter(|n| b.creators.contains(n)).count();
    let years = match (a.year(), b.year()) {
        (Some(a), Some(b)) => (a - b).abs().min(30) as f32,
        _ => 0.,
    };
    let is = |same: bool| f32::from(u8::from(same));
    // The police are no laughing matter in one, and in the other they are.
    let comic = |show: &Show| show.genres.iter().any(|g| g == "Comedy");
    let young = |show: &Show| for_children(&show.genres);
    // That both are drawn is no likeness either.
    let telling_of = |g: &&String| !BROAD.contains(&g.as_str()) && *g != "Animation";
    let of = a.genres.iter().filter(telling_of);
    let kin: Vec<&String> = of.filter(|g| b.genres.contains(g)).collect();
    let alike = 0.93
        + 1.11 * common.about
        + 0.53 * common.sure.min(2) as f32
        + 0.35 * telling.min(2) as f32
        + 0.73 * makers.min(2) as f32
        - 0.36 * is(comic(a) != comic(b))
        - 0.9 * is(young(a) != young(b))
        - 0.68 * is(kin.is_empty())
        - 0.15 * is(!kin.is_empty() && kin.iter().all(|g| WIDE.contains(&g.as_str())))
        // A quiz among comedians is no comedy about them.
        - 0.4 * is(is_told(a) != is_told(b))
        - 0.012 * years
        + common.kinds.says(1., 0.4, 0.6);
    // Whoever says that two are alike says of what kind they are, and those of
    // which it is known have none in common.
    match common.kinds.none() && makers == 0 {
        true => alike.min(0.9),
        false => alike,
    }
}

/// What a series is about that tells it from others.
fn subjects_of(show: &Show) -> impl Iterator<Item = &String> {
    let telling = |t: &&String| subjects::KINDS.contains(&t.as_str());
    show.traits.iter().filter(telling)
}

/// Genres as they stand before what a title is, the most telling first, and
/// by themselves.
const OF: [(&str, &str, &str); 16] = [
    ("Children", "Children's", "For children"),
    ("War", "War", "War"),
    ("Horror", "Horror", "Horror"),
    ("Science Fiction", "Science fiction", "Science fiction"),
    ("Fantasy", "Fantasy", "Fantasy"),
    ("Sports", "Sports", "Sports"),
    ("Music", "Music", "Music"),
    ("Nature", "Nature", "Nature"),
    ("Food", "Food", "Food"),
    ("Travel", "Travel", "Travel"),
    ("Crime", "Crime", "Crime"),
    ("Mystery", "Mystery", "Mystery"),
    ("History", "Historical", "History"),
    ("Romance", "Romantic", "Romance"),
    ("Family", "Family", "Family"),
    ("Action", "Action", "Action"),
];
/// What a title is, the most telling first.
const IS: [(&str, &str); 8] = [
    ("Documentary", "documentary"),
    ("Reality", "reality show"),
    ("Western", "Western"),
    ("Animation", "animation"),
    ("Comedy", "comedy"),
    ("Thriller", "thriller"),
    ("Adventure", "adventure"),
    ("Drama", "drama"),
];

/// Whether a title is of all that tells most of another one: whoever wants
/// more like a comedy about murders wants neither a comedy nor a murder alone.
pub(crate) fn is_of(lead: &[String], other: &[String]) -> bool {
    let has = |of: &[String], genre: &str| of.iter().any(|g| g == genre);
    let telling = OF.iter().map(|(genre, ..)| *genre);
    let telling = telling.filter(|g| !["Action", "Family"].contains(g) && has(lead, g));
    let made = ["Comedy", "Western"].into_iter().filter(|g| has(lead, g));
    // What is drawn, and what was filmed as it is, is another thing altogether.
    let mut ways = ["Animation", "Documentary", "Reality"].into_iter();
    ways.all(|g| has(lead, g) == has(other, g))
        && telling.take(2).chain(made).all(|g| has(other, g))
}

/// Whether a series tells a story made up for it.
pub(crate) fn is_told(show: &Show) -> bool {
    matches!(show.form.as_str(), "Scripted" | "Animation")
}

/// Where a series is from, as it is said before what it is. That one is from
/// where most are tells nothing.
pub(crate) const FROM: [(&str, &str); 29] = [
    ("GB", "British"),
    ("JP", "Japanese"),
    ("KR", "Korean"),
    ("FR", "French"),
    ("CN", "Chinese"),
    ("DE", "German"),
    ("TR", "Turkish"),
    ("ES", "Spanish"),
    ("IN", "Indian"),
    ("SE", "Swedish"),
    ("NO", "Norwegian"),
    ("DK", "Danish"),
    ("FI", "Finnish"),
    ("IS", "Icelandic"),
    ("IT", "Italian"),
    ("BR", "Brazilian"),
    ("MX", "Mexican"),
    ("AR", "Argentine"),
    ("AU", "Australian"),
    ("NZ", "New Zealand"),
    ("CA", "Canadian"),
    ("IE", "Irish"),
    ("NL", "Dutch"),
    ("BE", "Belgian"),
    ("PL", "Polish"),
    ("RU", "Russian"),
    ("TH", "Thai"),
    ("TW", "Taiwanese"),
    ("IL", "Israeli"),
];

/// [`kind`] of two series, and where they are from: "Korean drama", "British
/// comedy".
pub(crate) fn kind_of(a: &Show, b: &Show) -> Option<String> {
    kinds::said_or(kinds_of(a), kinds_of(b), || genre_of(a, b))
}

fn genre_of(a: &Show, b: &Show) -> Option<String> {
    let first = |show: &Show| show.countries.first().cloned();
    let both = first(a).filter(|from| Some(from) == first(b).as_ref());
    let from = both.and_then(|both| FROM.iter().find(|(code, _)| *code == both));
    let drama = || [a, b].iter().all(|s| s.genres.iter().any(|g| g == "Drama"));
    let kind = kind(&a.genres, &b.genres);
    // Whoever sells burgers and whoever judges cakes both make shows of food.
    let kind = kind.filter(|kind| !kind.starts_with("Food"));
    let Some((_, from)) = from else {
        return kind.filter(|kind| is_a_kind(kind));
    };
    match kind {
        Some(kind) if kind.starts_with("Western") => Some(kind),
        // Where a cartoon for children was drawn is seen of Japan's only.
        Some(kind) if kind.starts_with("Children") && *from != "Japanese" => None,
        Some(kind) => Some(format!("{from} {}", kind.to_lowercase())),
        None => drama().then(|| format!("{from} drama")),
    }
}

/// Of what finer kinds a series is, as far as that is known.
pub(crate) fn kinds_of(show: &Show) -> &'static [Kind] {
    show.key().map_or(&[], kinds::of)
}

/// Whether a title belongs with one that a shelf is named after: it is of one
/// of the finer kinds that tell what that is, or else of the same genres.
pub(crate) fn belongs(lead: (&[Kind], &[String]), other: (&[Kind], &[String])) -> bool {
    match kinds::common(lead.0, other.0).known {
        true => kinds::belongs(lead.0, other.0),
        false => is_of(lead.1, other.1),
    }
}

/// Of what kind both of two titles are, by their genres: "Crime drama",
/// "Romantic comedy". That both are dramas is not worth saying.
pub fn kind(a: &[String], b: &[String]) -> Option<String> {
    let both = |genre: &str| [a, b].iter().all(|of| of.iter().any(|g| g == genre));
    let mut of = OF.iter().filter(|(genre, ..)| both(genre));
    let mut is = IS
        .iter()
        .filter(|(genre, _)| both(genre))
        .map(|(_, is)| *is);
    let (first, second, what) = (of.next(), of.next(), is.next());
    Some(match (first, second, what) {
        // Drawn is how it is made, and there is more to say of it.
        (Some((_, first, alone)), _, Some("animation")) => match *first {
            "Children's" | "Family" => format!("{first} animation"),
            _ => format!("Animated {}", alone.to_lowercase()),
        },
        (None, _, Some("animation")) => match is.next() {
            None | Some("drama") => "Animation".to_owned(),
            Some(what) => format!("Animated {what}"),
        },
        (Some((_, first, _)), _, Some(what)) => format!("{first} {what}"),
        (Some((.., first)), Some((.., second)), None) => {
            format!("{first} and {}", second.to_lowercase())
        }
        (Some((.., first)), None, None) => (*first).to_owned(),
        (None, _, Some("drama") | None) => return None,
        (None, _, Some(what)) => format!("{}{}", what[..1].to_uppercase(), &what[1..]),
    })
}

/// Whether that says enough to call two titles alike of which nobody said more.
/// Of the "Crime dramas" and "Romantic dramas" on cards every fourth was
/// nothing like the other one. What is of one country as well mostly is, and so
/// are two documentaries of a kind.
pub(crate) fn is_a_kind(kind: &str) -> bool {
    ["Western", "War"].contains(&kind) || kind.ends_with(" documentary")
}

/// The same for a title no index has, a film above all, and a series. Being of
/// one genre is not enough, as there is nothing else that tells them apart:
/// they share a subject, a maker, a lead or a name.
pub fn told(film: &Film, index: &Index, series: usize) -> f32 {
    let show = index.show(series);
    let mut people = 0;
    if !film.people.is_empty() {
        let own = show.creators.iter().chain(&show.cast);
        let own: HashSet<String> = own.map(|n| plain_name(n)).collect();
        people = own.intersection(&film.people).count();
    }
    let named = match film.start.same(&story::Start::of(&show.name)) {
        true => 0.5,
        false => 0.,
    };
    let mut subjects = 0f32;
    if !film.subjects.is_empty() {
        let certain = index.subjects(series);
        // What a film is about was written down by somebody. Of a series it
        // will do that the catalog has the word, and it is not in passing.
        for subject in film.subjects {
            subjects += match certain.contains(subject) {
                true => 0.4,
                false if index.leans_to(series, subject) => 0.3,
                false => 0.,
            };
        }
    }
    let shared = named + 0.4 * people.min(2) as f32 + subjects.min(0.8);
    let common = kinds::common(film.kinds, kinds_of(show));
    let alike = genres(film.genres, &show.genres) + shared + common.says(1., 0.4, 0.7);
    match show.key() {
        Some(series) if story::is_shared(film.key, series) => alike.max(1.2),
        _ if common.none() && named == 0. && people == 0 => alike.min(0.9),
        _ if shared > 0. || common.any() => alike + 0.1,
        _ => alike.min(0.9),
    }
}

/// How much two titles are taken to be watched by the same people where no
/// model tells and TMDB lists the one as related to the other.
pub const WATCHED: f32 = 0.4;
/// Genres of films that say little by themselves: "Conclave" and "Parasite"
/// are both dramas and thrillers.
const VAGUE: [&str; 8] = [
    "Action",
    "Adventure",
    "Comedy",
    "Documentary",
    "Drama",
    "Romance",
    "Family",
    "Thriller",
];

/// What is known of a film, or of a series no index has.
pub struct Film<'a> {
    pub(crate) key: Key,
    start: story::Start,
    pub(crate) genres: &'a [String],
    /// What it is about. Empty where nobody wrote it down.
    subjects: &'static [&'static str],
    /// Of what finer kinds it is, as far as that is known.
    pub(crate) kinds: &'static [Kind],
    year: Option<i32>,
    /// Makers and cast, spelled one way.
    people: HashSet<String>,
}

impl<'a> Film<'a> {
    pub fn new(key: Key, name: &str, genres: &'a [String], year: Option<i32>) -> Self {
        Self {
            key,
            start: story::Start::of(name),
            genres,
            subjects: subjects::of(key),
            kinds: kinds::of(key),
            year,
            people: HashSet::new(),
        }
    }

    /// The same with what else is known of it.
    pub fn told(key: Key, name: &str, told: &'a Described) -> Self {
        let people = told.makers.iter().chain(&told.cast).map(|n| plain_name(n));
        Self {
            people: people.filter(|name| !name.is_empty()).collect(),
            ..Self::new(key, name, &told.genres, told.year)
        }
    }
}

/// What two films are both about, as a card says it. Batman has no
/// extraordinary powers, and stands among those who do.
///
/// Where their kinds are known those say it better, and what a word means in a
/// comedy it does not mean elsewhere. That a film has magic, that it is a true
/// story or that somebody survives in it says too little of it.
pub(crate) fn both_about(a: &Film, b: &Film) -> Option<&'static str> {
    const LITTLE: [&str; 6] = [
        "dystopia",
        "superpowers",
        "magic",
        "true-story",
        "survival",
        "music-and-stage",
    ];
    let comic = |film: &Film| film.genres.iter().any(|g| g == "Comedy");
    if comic(a) != comic(b) || kinds::common(a.kinds, b.kinds).known {
        return None;
    }
    let telling = |s: &&&str| {
        subjects::KINDS.contains(*s) && !LITTLE.contains(*s) && !subjects::VARIED.contains(*s)
    };
    let mut both = a.subjects.iter().filter(telling);
    let term = both.find(|s| b.subjects.contains(s))?;
    Some(TERMS[find(term)?].said)
}

/// Of what kind both of two titles are that no index has.
pub(crate) fn kind_of_films(a: &Film, b: &Film) -> Option<String> {
    let by_genre = || kind(a.genres, b.genres).filter(|kind| is_a_kind(kind));
    kinds::said_or(a.kinds, b.kinds, by_genre)
}

/// The same for two films, given how much they are watched by the same
/// people. Half of what everybody watches is action and adventure, so their
/// genres tell less than those of series, and what they are about more.
pub fn films(watched: f32, a: &Film, b: &Film) -> f32 {
    let weight = |g: &String| match g.as_str() {
        "Drama" => 0.3,
        "Action" | "Adventure" => 0.5,
        "Thriller" => 0.6,
        "Comedy" => 0.8,
        _ => 1.,
    };
    let both: f32 = (a.genres.iter())
        .filter(|g| b.genres.contains(g))
        .map(weight)
        .sum();
    let all = a.genres.iter();
    let all = all.chain(b.genres.iter().filter(|g| !a.genres.contains(g)));
    let genres = both / all.map(weight).sum::<f32>().max(1.);
    // Neo-noir is a look: "Se7en" has it, and so has "The Dark Knight".
    let kinds = a.subjects.iter().filter(|s| subjects::KINDS.contains(s));
    let shared = kinds.filter(|s| b.subjects.contains(s)).count();
    // Less is written down of series, and they run for longer.
    let series = |t: &Film| t.key.0 == TitleKind::Series;
    let (apart, by_year) = match series(a) || series(b) {
        true => (0.6, 0.02),
        false => (1.05, 0.046),
    };
    let subjects = match (shared, a.subjects.is_empty(), b.subjects.is_empty()) {
        (0, true, true) if series(a) || series(b) => -0.5,
        (0, true, true) => -0.3,
        (0, false, false) => -apart,
        (0, ..) => -0.6,
        (shared, ..) => 0.75 * shared.min(2) as f32,
    };
    // Those with superheroes are of the genres of much that is nothing like
    // them.
    let hero = |film: &Film| film.subjects.contains(&"superpowers");
    let heroes = match hero(a) == hero(b) {
        true => 0.,
        false => 0.6,
    };
    let drawn = |film: &Film| film.genres.iter().any(|g| g == "Animation");
    let made = match drawn(a) == drawn(b) || a.genres.is_empty() || b.genres.is_empty() {
        true => 0.,
        false => 0.4,
    };
    let common = kinds::common(a.kinds, b.kinds);
    let years = match (a.year, b.year) {
        (Some(a), Some(b)) => (a - b).abs().min(30) as f32,
        _ => 0.,
    };
    let named = match a.start.same(&b.start) {
        true => 0.6,
        false => 0.,
    };
    let alike =
        0.04 + 1.36 * watched + 2.2 * genres + subjects + named + common.says(1.2, 0.35, 1.2)
            - made
            - heroes
            - by_year * years;
    let nothing = shared == 0 && named == 0. && !common.any();
    let mut of_both = a.genres.iter().filter(|g| b.genres.contains(g));
    let telling = of_both.any(|g| !VAGUE.contains(&g.as_str()));
    // Parts of one story are, however long after one another they came out.
    match story::is_shared(a.key, b.key) {
        true => alike.max(1.2),
        // As in `told`. And that both are comedies, or that the same people
        // watch them, is no likeness.
        false if nothing && (!telling || series(a) || series(b)) => alike.min(0.9),
        false if common.none() && named == 0. => alike.min(0.9),
        false => alike,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_is_said_by_what_both_are() {
        let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
        for (a, b, said) in [
            (
                &["Drama", "Crime"][..],
                &["Crime", "Drama"][..],
                "Crime drama",
            ),
            (
                &["Comedy", "Romance"],
                &["Romance", "Comedy", "Drama"],
                "Romantic comedy",
            ),
            (
                &["Crime", "Mystery"],
                &["Mystery", "Crime", "Comedy"],
                "Crime and mystery",
            ),
            (
                &["Science Fiction", "Drama"],
                &["Science Fiction"],
                "Science fiction",
            ),
            (
                &["Nature", "Documentary"],
                &["Documentary", "Nature"],
                "Nature documentary",
            ),
            (
                &["Children", "Animation"],
                &["Animation", "Children"],
                "Children's animation",
            ),
            (
                &["Animation", "Fantasy"],
                &["Fantasy", "Animation"],
                "Animated fantasy",
            ),
            (
                &["Animation", "Comedy"],
                &["Comedy", "Animation"],
                "Animated comedy",
            ),
            (&["Comedy"], &["Comedy", "Crime"], "Comedy"),
        ] {
            assert_eq!(kind(&of(a), &of(b)).as_deref(), Some(said));
        }
        // Nearly anything is a drama.
        assert_eq!(kind(&of(&["Drama"]), &of(&["Drama"])), None);
        assert_eq!(kind(&of(&["Crime"]), &of(&["Comedy"])), None);
        let show = |from: &str, genres: &[&str]| Show {
            countries: vec![from.into()],
            genres: of(genres),
            ..Show::default()
        };
        let (korean, other) = (show("KR", &["Drama"]), show("US", &["Drama"]));
        assert_eq!(kind_of(&korean, &korean).as_deref(), Some("Korean drama"));
        assert_eq!(kind_of(&korean, &other), None);
        assert_eq!(kind_of(&other, &other), None);
        let british = show("GB", &["Comedy", "Crime"]);
        assert_eq!(
            kind_of(&british, &british).as_deref(),
            Some("British crime comedy")
        );
    }

    #[test]
    fn series_are_alike_by_what_sets_them_apart() {
        let show = |genres: &[&str], traits: &[&str]| Show {
            genres: genres.iter().map(|n| (*n).into()).collect(),
            traits: traits.iter().map(|n| (*n).into()).collect(),
            ..Show::default()
        };
        let common = |about, sure| Common {
            about,
            sure,
            kinds: kinds::Common::default(),
        };
        let (police, funny) = (
            show(&["Crime", "Drama"], &["detective-work"]),
            show(&["Crime", "Comedy"], &["detective-work"]),
        );
        // Of one genre is not enough, nor is a word in common.
        let plain = show(&["Crime", "Drama"], &[]);
        assert!(series(&common(0., 0), &plain, &plain) < 1.);
        assert!(series(&common(0.3, 0), &plain, &plain) >= 1.);
        assert!(series(&common(0., 1), &police, &police) >= 1.);
        let apart = series(&common(0., 0), &police, &funny);
        assert!(apart < 1. && apart < series(&common(0., 0), &police, &police));
        // Two dramas about the same thing are, if it is much the same.
        let drama = show(&["Drama"], &[]);
        assert!(series(&common(0.4, 0), &drama, &drama) < 1.);
        assert!(series(&common(0.8, 0), &drama, &drama) >= 1.);
        // Of one finer kind they are, and where they are known to share none
        // they are not, whatever else they have in common.
        let with = |telling| Common {
            kinds: kinds::Common {
                telling,
                vague: 0,
                known: true,
            },
            ..common(0.3, 2)
        };
        assert!(series(&with(1), &police, &police) >= 1.);
        assert!(series(&common(0.3, 2), &police, &police) >= 1.);
        assert!(series(&with(0), &police, &police) < 1.);
    }

    #[test]
    fn what_a_shelf_is_named_after_is_told_by_its_finer_kinds() {
        let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
        let crime = of(&["Crime", "Drama"]);
        let show = |id| (kinds::of((TitleKind::Series, id)), &crime[..]);
        // The Sopranos, Boardwalk Empire and CSI, and one nobody sorted.
        let (sopranos, empire, police, other) =
            (show(1398), show(1621), show(1431), show(999_999_999));
        assert!(belongs(sopranos, empire) && !belongs(sopranos, police));
        assert!(belongs(sopranos, other), "their genres are the same");
        assert!(!belongs(sopranos, (&[], &of(&["Comedy"]))));
    }

    #[test]
    fn films_are_alike_by_what_they_are() {
        let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
        let (hero, war) = (
            of(&["Action", "Adventure", "Science Fiction"]),
            of(&["War", "Drama"]),
        );
        let film =
            |id, name, genres, year| Film::new((TitleKind::Movie, id), name, genres, Some(year));
        // The Avengers, Iron Man, Interstellar, Saving Private Ryan and 1917.
        let avengers = film(24428, "The Avengers", &hero, 2012);
        let iron = film(1726, "Iron Man", &hero, 2008);
        let space = film(157_336, "Interstellar", &hero, 2014);
        let (ryan, trench) = (
            film(857, "Saving Private Ryan", &war, 1998),
            film(530_915, "1917", &war, 2019),
        );
        assert!(films(0.6, &avengers, &iron) >= 1.);
        // The same words for all of them, and nothing else in common.
        assert!(films(0.6, &iron, &space) < films(0.6, &avengers, &iron) - 1.);
        assert!(films(0.6, &ryan, &trench) >= 1.);
        assert!(films(0.6, &ryan, &avengers) < 1.);
        // That the same people watch two is no likeness.
        let bare = |id| film(id, "Some Film", &[], 2020);
        assert!(
            films(
                1.,
                &film(900_000_001, "Another", &[], 2020),
                &bare(900_000_002)
            ) < 1.
        );
        // Nor that they are dramas.
        let drama = of(&["Drama"]);
        let plain = |id| film(id, "Some Film", &drama, 2020);
        let other = film(900_000_001, "Another", &drama, 2020);
        assert!(films(1., &other, &plain(900_000_002)) < 1.);
        // Rocky and Creed, forty years apart, are of one story.
        let rocky = film(1366, "Rocky", &drama, 1976);
        assert!(films(0., &rocky, &film(312_221, "Creed", &drama, 2015)) >= 1.);
        // A series is like a film by more than its genres.
        let own = of(&["Action", "Adventure"]);
        let series = |id, name| Film::new((TitleKind::Series, id), name, &own, Some(2015));
        assert!(films(0.6, &avengers, &series(900_000_003, "Some Series")) < 1.);
    }
}
