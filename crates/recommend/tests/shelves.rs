//! Shelves made from a small made-up catalog: several interests, dislikes,
//! what is left out, formats, and a series only the catalog knows.

use std::collections::{HashMap, HashSet};

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::{self, Key, Tie};
use torflix_core::policy::taste::{self, Opinion, Watched};
use torflix_core::settings::{Explore, Format};
use torflix_recommend::blend::{Detail, Origin, Weights};
use torflix_recommend::shelves::{self, Choice, Listed, Request, Shelf};
use torflix_recommend::{Described, Index, IndexAbout, Model, Show};

fn tiny() -> Model {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/tiny/model.safetensors");
    Model::open(file.as_ref()).unwrap()
}

/// 2026-12-22.
const NOW: i64 = 1_797_897_600_000;
const DIMS: usize = 8;

/// What the made-up series are about, 60 of each.
const ABOUT: [(&[&str], &str); 4] = [
    (&["Fantasy", "Adventure"], "time-travel"),
    (&["Comedy", "Crime"], "workplace"),
    (&["Western"], "frontier"),
    (&["Romance", "Drama"], "royal-court"),
];

fn vector(group: usize, i: usize) -> Vec<f32> {
    // Alike within a group, a little different each.
    let mut v = [0.; DIMS];
    v[group] = 1.;
    v[4 + i % 4] = 0.15 + (i % 7) as f32 * 0.03;
    let long = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    v.iter().map(|x| x / long).collect()
}

/// Series 900,000,000 and on, as no real one is: some of those are known to be
/// for children. The first of each group are the best known.
fn catalog() -> (Vec<Show>, Vec<Vec<f32>>) {
    let mut shows = Vec::new();
    let mut vectors = Vec::new();
    for (group, (genres, term)) in ABOUT.iter().enumerate() {
        let genre = genres[0];
        for i in 0..60 {
            let id = (group * 100 + i) as u32;
            shows.push(Show {
                maze: 1 + id,
                tmdb: Some(900_000_000 + u64::from(id)),
                // A number alone would make them parts of one story, and
                // beginning with the same word titles of one world.
                name: format!("The {i}th {genre}"),
                premiered: Some(format!(
                    "{}-03-01",
                    if i % 10 == 9 { 2026 } else { 2019 - i % 40 }
                )),
                genres: genres.iter().map(|g| (*g).into()).collect(),
                traits: vec![(*term).into()],
                form: "Scripted".into(),
                language: "en".into(),
                // Of two that nobody sorted a card says that they are British
                // comedies, and not that they are comedies.
                countries: vec!["GB".into()],
                rating: Some(7. + (i % 5) as f32 * 0.3),
                fame: 99 - i as u8 / 2,
                ..Show::default()
            });
            vectors.push(vector(group, i));
        }
    }
    (shows, vectors)
}

fn pack(shows: &[Show], vectors: &[Vec<f32>]) -> Index {
    let about = IndexAbout {
        dims: DIMS,
        ..IndexAbout::default()
    };
    Index::read(&Index::pack(about, shows, vectors).unwrap()).unwrap()
}

fn index() -> Index {
    let (shows, vectors) = catalog();
    pack(&shows, &vectors)
}

fn key(group: usize, i: usize) -> Key {
    (TitleKind::Series, (900_000_000 + group * 100 + i) as u64)
}

fn said(key: Key, name: &str, opinion: Opinion) -> Watched {
    let mut title = Watched::new(key, name, None);
    title.opinion = Some(opinion);
    title.last_ms = Some(NOW - 86_400_000);
    title
}

struct Asked {
    history: Vec<Watched>,
    exclude: HashSet<Key>,
    format: Format,
    explore: Explore,
    shown: HashMap<Key, u32>,
}

impl Default for Asked {
    fn default() -> Self {
        Self {
            history: Vec::new(),
            exclude: HashSet::new(),
            format: Format::Series,
            explore: Explore::Never,
            shown: HashMap::new(),
        }
    }
}

impl Asked {
    fn of(history: Vec<Watched>) -> Self {
        Self {
            exclude: history.iter().map(|t| t.key).collect(),
            history,
            ..Self::default()
        }
    }

    fn ask(&self, index: &Index, model: Option<&Model>, listed: Listed) -> Vec<Shelf> {
        let request = Request {
            history: &self.history,
            exclude: &self.exclude,
            genres: &[],
            releases: &[],
            now_ms: NOW,
            format: self.format,
            explore: self.explore,
            shown: &self.shown,
            films: &HashMap::new(),
            ratings: &HashMap::new(),
        };
        shelves::from_index(
            index,
            model,
            &request,
            &HashMap::new(),
            &Weights::default(),
            listed,
            &|_| None,
        )
    }

    fn shelves(&self, index: &Index) -> Vec<Shelf> {
        self.ask(index, None, Listed::default())
    }
}

fn shelf<'a>(made: &'a [Shelf], id: &str) -> &'a [Choice] {
    made.iter().find(|s| s.id == id).map_or(&[], |s| &s.choices)
}

fn group(choice: &Choice) -> u64 {
    (choice.key.1 - 900_000_000) / 100
}

/// How many of the first `n` are of each group.
fn spread(choices: &[Choice], n: usize) -> [usize; 4] {
    let mut of = [0; 4];
    for choice in choices.iter().take(n) {
        of[group(choice) as usize] += 1;
    }
    of
}

#[test]
fn without_a_history_well_known_series_come_first() {
    let made = Asked::default().shelves(&index());
    let first = shelf(&made, shelves::FOR_YOU);
    assert!(first.len() >= 40);
    assert_eq!(first[0].why.note.as_deref(), Some("Well liked by many"));
    assert!(spread(first, 20).iter().all(|n| *n >= 2), "of every kind");
    assert!(
        shelf(&made, shelves::LESSER_KNOWN).is_empty(),
        "nothing says which"
    );
}

#[test]
fn two_interests_are_both_served_and_each_has_a_shelf() {
    let loved = |g, i| said(key(g, i), &format!("Seen {g} {i}"), Opinion::Loved);
    let history = (0..5).flat_map(|i| [loved(0, i), loved(2, i)]).collect();
    let made = Asked::of(history).shelves(&index());
    let first = spread(shelf(&made, shelves::FOR_YOU), 20);
    assert!(first[0] >= 5 && first[2] >= 5, "{first:?}");
    assert!(first[0] + first[2] >= 17, "{first:?}");
    let own: Vec<&Shelf> = made
        .iter()
        .filter(|s| shelves::INTERESTS.contains(&s.id))
        .collect();
    assert_eq!(own.len(), 2);
    for shelf in &own {
        let title = shelf.title.as_deref().unwrap();
        assert!(title.starts_with("More Like Seen "), "{title}");
        let of = spread(&shelf.choices, 10);
        assert_eq!(
            of.iter().filter(|n| **n > 0).count(),
            1,
            "one thing: {of:?}"
        );
    }
    assert_ne!(group(&own[0].choices[0]), group(&own[1].choices[0]));
    // No title is seen on two shelves.
    let mut seen = HashSet::new();
    for shelf in &made {
        let shown = if shelf.id == shelves::NEW { 20 } else { 40 };
        for choice in shelf.choices.iter().take(shown) {
            assert!(seen.insert(choice.key), "{} twice", choice.name);
        }
    }
    // What is shared is said, and by whom.
    let why = &shelf(&made, shelves::FOR_YOU)[0].why;
    assert!(why.names[0].starts_with("Seen "));
    let line = why.line.as_deref().unwrap();
    assert!(
        line.starts_with("The ") && line.contains(" of Seen "),
        "{line}"
    );
}

#[test]
fn a_dislike_moves_what_is_like_it_down_and_a_pilot_left_does_so_less() {
    let index = index();
    let base = [
        said(key(0, 0), "A", Opinion::Loved),
        said(key(1, 0), "B", Opinion::Liked),
        said(key(1, 1), "C", Opinion::Liked),
    ];
    let count = |more: Vec<Watched>| {
        let history = base.iter().cloned().chain(more).collect();
        spread(
            shelf(&Asked::of(history).shelves(&index), shelves::FOR_YOU),
            30,
        )[1]
    };
    let without = count(Vec::new());
    let disliked = count(vec![
        said(key(1, 2), "D", Opinion::Disliked),
        said(key(1, 3), "E", Opinion::Disliked),
    ]);
    let left = |i| {
        let mut title = Watched::new(key(1, i), "F", None);
        title.episodes = 1;
        title.last_ms = Some(NOW - 200 * 86_400_000);
        title
    };
    let pilots = count(vec![left(2), left(3)]);
    assert!(disliked < without, "{disliked} of {without}");
    assert!(disliked <= pilots, "{disliked} {pilots}");
    // It contradicts what was liked of the same kind, which still counts.
    let again = count(vec![said(key(1, 2), "D", Opinion::Loved)]);
    assert!(again > disliked);
}

#[test]
fn a_taste_someone_goes_off_gives_way_to_the_others() {
    let index = index();
    let liked = |group, ids: std::ops::Range<usize>| {
        ids.map(move |i| said(key(group, i), &format!("The {i}th one"), Opinion::Loved))
    };
    let mut history: Vec<Watched> = liked(0, 0..5).chain(liked(1, 0..3)).collect();
    // The first was watched years ago.
    for title in &mut history[..5] {
        title.last_ms = Some(NOW - 1500 * 86_400_000);
    }
    let first = |history: &[Watched]| {
        let made = Asked::of(history.to_vec()).shelves(&index);
        group(&shelf(&made, "interest 1")[0])
    };
    let before = shelf(
        &Asked::of(history.clone()).shelves(&index),
        shelves::FOR_YOU,
    )
    .iter()
    .take(12)
    .filter(|c| group(c) == 0)
    .count();
    history.extend((5..8).map(|i| said(key(0, i), "A bad one", Opinion::Disliked)));
    assert_eq!(first(&history), 1);
    let made = Asked::of(history).shelves(&index);
    let after = spread(shelf(&made, shelves::FOR_YOU), 12)[0];
    assert!(after < before, "{after} of them after, {before} before");
}

#[test]
fn what_nobody_rated_has_a_fourth_of_a_shelf_at_most() {
    let (mut shows, vectors) = catalog();
    for show in shows.iter_mut().skip(3).step_by(2) {
        show.rating = None;
    }
    let index = pack(&shows, &vectors);
    let history = (0..3).map(|i| said(key(0, i), "A good one", Opinion::Loved));
    let made = Asked::of(history.collect()).shelves(&index);
    let unrated = |c: &&Choice| {
        let at = index.find(c.key).unwrap();
        index.show(at).rating.is_none()
    };
    for one in made.iter().filter(|s| s.id != shelves::NEW) {
        for seen in 1..one.choices.len() {
            let bare = one.choices[..seen].iter().filter(unrated).count();
            assert!(bare <= seen / 4 + 1, "{bare} of {seen} on {}", one.id);
        }
    }
}

#[test]
fn what_is_left_out_stays_out_and_what_was_passed_over_steps_back() {
    let index = index();
    let mut asked = Asked::of(vec![said(key(0, 0), "A", Opinion::Loved)]);
    let first = shelf(&asked.shelves(&index), shelves::FOR_YOU)[0].key;
    asked.shown.insert(first, 10);
    let made = asked.shelves(&index);
    let at = shelf(&made, shelves::FOR_YOU)
        .iter()
        .position(|c| c.key == first);
    assert!(at.is_none_or(|at| at > 0), "{at:?}");
    asked.exclude.insert(first);
    let made = asked.shelves(&index);
    assert!(
        made.iter()
            .all(|s| s.choices.iter().all(|c| c.key != first))
    );
}

#[test]
fn a_series_nobody_knows_reaches_the_first_shelf_by_what_it_is_about() {
    let (mut shows, mut vectors) = catalog();
    // There are not so many that suit as well and are better known.
    shows.drain(25..60);
    vectors.drain(25..60);
    shows.push(Show {
        maze: 999,
        tmdb: Some(99_999),
        name: "Obscure".into(),
        premiered: Some("1994-01-01".into()),
        genres: vec!["Fantasy".into()],
        traits: vec!["time-travel".into()],
        creators: vec!["The Maker".into()],
        form: "Scripted".into(),
        language: "en".into(),
        fame: 3,
        rating: Some(7.5),
        ..Show::default()
    });
    vectors.push(vector(0, 0));
    shows[0].creators = vec!["The Maker".into()];
    let index = pack(&shows, &vectors);
    let model = tiny();
    let key = (TitleKind::Series, 99_999);
    assert!(model.find(key).is_none());
    let history = vec![
        said(self::key(0, 0), "Fantasy 0", Opinion::Loved),
        said(self::key(0, 3), "Fantasy 3", Opinion::Loved),
    ];
    for model in [None, Some(&model)] {
        let made = Asked::of(history.clone()).ask(&index, model, Listed::default());
        let first = shelf(&made, shelves::FOR_YOU);
        let found = first
            .iter()
            .take(40)
            .find(|c| c.key == key)
            .expect("it is there");
        let at = |key| first.iter().position(|c| c.key == key);
        let other = first
            .iter()
            .find(|c| !c.name.ends_with("Fantasy") && c.key != key);
        assert!(
            at(key) < other.and_then(|c| at(c.key)),
            "before what does not suit"
        );
        assert_eq!(found.why.names[0], "Fantasy 0");
        let detail: &Detail = found.why.detail.as_ref().unwrap();
        assert!(detail.from.contains(&Origin::About), "{detail:?}");
        assert!(!detail.from.contains(&Origin::Model));
        // Said where there is a model that could have known it.
        let told = detail.missing.iter().any(|m| m.contains("model"));
        assert_eq!(told, model.is_some(), "{detail:?}");
    }
    // One that no number opens is not suggested.
    shows.last_mut().unwrap().tmdb = None;
    let made = Asked::of(history).shelves(&pack(&shows, &vectors));
    assert!(
        made.iter()
            .all(|s| s.choices.iter().all(|c| c.name != "Obscure"))
    );
}

#[test]
fn only_what_is_wanted_is_on_any_shelf() {
    let (shows, vectors) = catalog();
    let index = pack(&shows, &vectors);
    let model = tiny();
    let film = |id: u64| Choice {
        key: (TitleKind::Movie, id),
        name: format!("Film {id}"),
        year: Some(2020),
        why: Default::default(),
    };
    let listed = || Listed {
        for_you: (1..60).map(film).collect(),
        ..Listed::default()
    };
    for model in [None, Some(&model)] {
        for (format, films, series) in [
            (Format::Series, false, true),
            (Format::Movies, true, false),
            (Format::Mixed, true, true),
        ] {
            let mut asked = Asked::of(vec![said(key(0, 0), "A", Opinion::Loved)]);
            asked.format = format;
            asked.explore = Explore::Often;
            let made = asked.ask(&index, model, listed());
            let of = |kind| {
                made.iter()
                    .any(|s| s.choices.iter().any(|c| c.key.0 == kind))
            };
            assert_eq!(
                (of(TitleKind::Movie), of(TitleKind::Series)),
                (films, series),
                "{format:?}"
            );
            assert!(shelf(&made, shelves::FOR_YOU).len() >= 20, "{format:?}");
        }
    }
}

#[test]
fn a_few_suggestions_stray_and_say_so() {
    let index = index();
    let history: Vec<Watched> = (0..6)
        .map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved))
        .collect();
    let mut asked = Asked::of(history);
    let strays = |asked: &Asked| {
        let made = asked.shelves(&index);
        let first = shelf(&made, shelves::FOR_YOU).iter().take(40);
        // By the genre that is rare in the history.
        let say = |c: &&Choice| {
            let note = c.why.note.as_deref().unwrap_or_default();
            note.ends_with(", for a change") && !note.starts_with("Fantasy")
        };
        (
            first.filter(say).count(),
            !shelf(&made, shelves::DIFFERENT).is_empty(),
        )
    };
    assert_eq!(strays(&asked), (0, false));
    asked.explore = Explore::Sometimes;
    // None among the first dozen, unless they are wanted often.
    assert_eq!(strays(&asked), (4, true));
    let made = asked.shelves(&index);
    let mut first = shelf(&made, shelves::FOR_YOU).iter().take(12);
    let change = |c: &Choice| {
        c.why
            .note
            .as_ref()
            .is_some_and(|n| n.contains("for a change"))
    };
    assert!(!first.any(change));
    asked.explore = Explore::Often;
    assert_eq!(strays(&asked).0, 8);
}

#[test]
fn a_title_is_on_one_shelf_and_its_reason_is_that_of_the_shelf() {
    let index = index();
    let history: Vec<Watched> = (0..4)
        .flat_map(|i| [(0, i), (1, i)])
        .map(|(group, i)| said(key(group, i), &format!("Seen {group}{i}"), Opinion::Loved))
        .collect();
    let made = Asked::of(history).shelves(&index);
    let mut seen = HashSet::new();
    for shelf in &made {
        let shown = match shelf.id {
            shelves::NEW => shelves::SHOWN_NEW,
            _ => shelves::SHOWN,
        };
        for choice in shelf.choices.iter().take(shown) {
            assert!(seen.insert(choice.key), "{}: {}", shelf.id, choice.name);
        }
        let Some(title) = shelf.title.as_deref() else {
            continue;
        };
        let after = title.strip_prefix("More Like ").unwrap();
        let says = |c: &Choice| c.why.names.iter().any(|n| after.contains(n.as_str()));
        assert!(shelf.choices.iter().all(says), "{title}");
    }
    assert!(made.iter().any(|s| s.title.is_some()));
}

#[test]
fn films_stand_on_the_shelves_they_were_made_for() {
    let index = index();
    let history = (0..4).map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved));
    let film = |id, name: &str| Choice {
        key: (TitleKind::Movie, id),
        name: name.into(),
        year: None,
        why: shelves::Why::default(),
    };
    let asked = Asked {
        format: Format::Mixed,
        ..Asked::of(history.collect())
    };
    let few = ["Amber", "Jade", "Ruby", "Onyx"];
    let films = Listed {
        for_you: vec![film(1, "Pearl")],
        new: vec![film(2, "Opal")],
        lesser_known: (3..7).zip(few).map(|(id, name)| film(id, name)).collect(),
        ..Listed::default()
    };
    let made = asked.ask(&index, None, films);
    // The shelves for interests, made in between, take none of them.
    assert!(made.iter().any(|s| s.title.is_some()));
    let films = |id| -> Vec<u64> {
        let own = shelf(&made, id).iter().map(|c| c.key);
        own.filter(|key| key.0 == TitleKind::Movie)
            .map(|key| key.1)
            .collect()
    };
    assert_eq!(
        (films(shelves::FOR_YOU), films(shelves::NEW)),
        (vec![1], vec![2])
    );
    assert_eq!(films(shelves::LESSER_KNOWN), [3, 4, 5, 6]);
}

#[test]
fn what_nobody_has_said_anything_of_is_on_no_shelf() {
    let (mut shows, vectors) = catalog();
    for show in &mut shows {
        // Of every other series nobody says whether it is any good.
        if show.maze % 2 == 0 {
            show.rating = None;
            show.premiered = Some("2012-03-01".into());
        }
    }
    let index = pack(&shows, &vectors);
    let history = (0..4).map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved));
    let made = Asked::of(history.collect()).shelves(&index);
    for shelf in &made {
        let rated = |c: &Choice| index.show(index.find(c.key).unwrap()).rating.is_some();
        assert!(shelf.choices.iter().all(rated), "{}", shelf.id);
    }
}

#[test]
fn titles_the_lists_name_come_forward_where_there_is_no_model() {
    let index = index();
    let asked = Asked::of(vec![said(key(0, 0), "A", Opinion::Liked)]);
    let listed = Choice {
        key: key(0, 40),
        name: "Fantasy 40".into(),
        year: None,
        why: shelves::Why {
            names: vec!["A".into()],
            speak: 1,
            ..Default::default()
        },
    };
    let made = asked.ask(
        &index,
        None,
        Listed {
            series: vec![listed],
            ..Listed::default()
        },
    );
    let first = shelf(&made, shelves::FOR_YOU);
    let at = first.iter().position(|c| c.key == key(0, 40)).unwrap();
    assert!(at < 10, "{at}");
    assert_eq!(first[at].why.names, ["A"]);
    let detail = first[at].why.detail.as_ref().unwrap();
    assert!(detail.from.contains(&Origin::Listed));
    // The same is made from the same.
    assert!(asked.shelves(&index) == asked.shelves(&index));
}

#[test]
fn no_title_is_named_twice_on_a_card_nor_on_every_card() {
    let index = index();
    // Two series of one name, and others that speak as much.
    let mut history: Vec<Watched> = (0..12)
        .map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved))
        .collect();
    history[1].name = "Seen 0".into();
    let made = Asked::of(history).shelves(&index);
    let first = &shelf(&made, shelves::FOR_YOU)[..30];
    let mut times: HashMap<&str, usize> = HashMap::new();
    for choice in first {
        let names: HashSet<&String> = choice.why.names.iter().collect();
        assert_eq!(names.len(), choice.why.names.len(), "{:?}", choice.why);
        assert!(choice.why.speak >= names.len());
        for name in names {
            *times.entry(name).or_default() += 1;
        }
    }
    let most = times.values().max().unwrap();
    assert!(times.len() >= 8 && *most <= 15, "{times:?}");
}

#[test]
fn a_word_in_passing_is_not_said_to_be_shared() {
    let (mut shows, mut vectors) = catalog();
    for (i, show) in shows.iter_mut().take(60).enumerate() {
        show.genres = vec!["Science Fiction".into()];
        show.traits = vec!["aliens".into()];
        show.name = format!("Contact {i}");
    }
    // It is told with the same word and much else in common.
    shows.push(Show {
        maze: 999,
        tmdb: Some(99_999),
        name: "Secrets of the Octopus".into(),
        premiered: Some("2024-01-01".into()),
        genres: vec!["Documentary".into(), "Nature".into()],
        traits: vec!["aliens".into()],
        form: "Documentary".into(),
        language: "en".into(),
        rating: Some(8.),
        fame: 90,
        ..Show::default()
    });
    vectors.push(vector(0, 0));
    let history = (0..3).map(|i| said(key(0, i), &format!("Contact {i}"), Opinion::Loved));
    let made = Asked::of(history.collect()).shelves(&pack(&shows, &vectors));
    let all = || made.iter().flat_map(|s| &s.choices);
    let octopus = all().find(|c| c.key.1 == 99_999).expect("it is suggested");
    assert_eq!(octopus.why.line, None);
    let line = all().find_map(|c| c.why.line.as_deref()).unwrap();
    assert!(
        line.starts_with("The contact with aliens of Contact "),
        "{line}"
    );
}

#[test]
fn something_different_is_neither_what_is_watched_nor_what_was_disliked() {
    let mut history: Vec<Watched> = (0..6)
        .map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved))
        .collect();
    history.extend((0..3).map(|i| said(key(2, i), &format!("No {i}"), Opinion::Disliked)));
    let mut asked = Asked::of(history);
    asked.explore = Explore::Sometimes;
    let made = asked.shelves(&index());
    let other = shelf(&made, shelves::DIFFERENT);
    assert!(other.len() >= 8);
    let of = spread(other, other.len());
    assert_eq!((of[0], of[2]), (0, 0), "{of:?}");
    // The genres that are left take turns.
    let first = spread(other, 10);
    assert!(first[1] >= 4 && first[3] >= 4, "{first:?}");
}

#[test]
fn chosen_genres_are_all_there_is_until_there_is_a_history() {
    let index = index();
    let genres = ["Western".to_owned()];
    let request = Request {
        history: &[],
        exclude: &HashSet::new(),
        genres: &genres,
        releases: &[],
        now_ms: NOW,
        format: Format::Series,
        explore: Explore::Sometimes,
        shown: &HashMap::new(),
        films: &HashMap::new(),
        ratings: &HashMap::new(),
    };
    for model in [None, Some(&tiny())] {
        let told = HashMap::new();
        let weights = Weights::default();
        let none = Listed::default();
        let made = shelves::from_index(&index, model, &request, &told, &weights, none, &|_| None);
        let first = shelf(&made, shelves::FOR_YOU);
        assert!(first.len() >= 20);
        assert!(first.iter().all(|c| group(c) == 2), "all Westerns");
        // Nothing is said to be popular that hardly anyone looks at.
        let note = |c: &Choice| c.why.note.clone().unwrap();
        assert_eq!(note(&first[0]), "Popular in Western");
        assert_eq!(note(first.last().unwrap()), "Western, which you chose");
        assert_eq!(made.iter().filter(|s| !s.choices.is_empty()).count(), 2);
    }
}

#[test]
fn films_speak_for_series_too() {
    let (mut shows, vectors) = catalog();
    for show in &mut shows {
        show.creators = vec!["Ada Reed".into()];
    }
    let index = pack(&shows, &vectors);
    let mut film = Watched::new((TitleKind::Movie, 7), "Dust", Some(2020));
    film.finished = true;
    film.last_ms = Some(NOW);
    let told = Described {
        genres: vec!["Western".into()],
        year: Some(2015),
        language: "en".into(),
        ..Described::default()
    };
    let history = [film];
    let request = Request {
        history: &history,
        exclude: &HashSet::new(),
        genres: &[],
        releases: &[],
        now_ms: NOW,
        format: Format::Series,
        explore: Explore::Never,
        shown: &HashMap::new(),
        films: &HashMap::new(),
        ratings: &HashMap::new(),
    };
    let made = |told: &Described| {
        let told = HashMap::from([(history[0].key, told.clone())]);
        let (weights, none) = (Weights::default(), Listed::default());
        let made = shelves::from_index(&index, None, &request, &told, &weights, none, &|_| None);
        let first = shelf(&made, shelves::FOR_YOU);
        assert!(spread(first, 10)[2] >= 6, "{:?}", spread(first, 10));
        first[0].why.names.clone()
    };
    // That both are Westerns does not make them alike.
    assert!(made(&told).is_empty());
    let same = Described {
        makers: vec!["Ada Reed".into()],
        ..told
    };
    assert_eq!(made(&same), ["Dust"]);
}

#[test]
fn a_reason_says_what_it_knows() {
    let names = |some: &[&str]| some.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    let said = |some: &[&str], speak, tie| shelves::named(&names(some), speak, tie, None);
    assert_eq!(said(&["Dark"], 1, Tie::Alike), "Like Dark");
    assert_eq!(said(&["Dark", "1899"], 2, Tie::Alike), "Like Dark and 1899");
    assert_eq!(said(&["Dark"], 1, Tie::Audience), "Watched by fans of Dark");
    let more = said(&["Dark", "1899"], 5, Tie::Listed);
    assert_eq!(more, "TMDB relates it to Dark, 1899 and 3 more");
    assert_eq!(said(&[], 0, Tie::Alike), "");
    let kind = |tie| shelves::named(&names(&["The Wire"]), 1, tie, Some("Crime drama"));
    assert_eq!(kind(Tie::Alike), "Crime drama, like The Wire");
    assert_eq!(kind(Tie::Audience), "Watched by fans of The Wire");
}

#[test]
fn a_shelf_of_an_interest_suits_both_it_is_named_after() {
    let index = index();
    let history: Vec<Watched> = (0..3)
        .flat_map(|i| [(0, i), (1, i)])
        .map(|(g, i)| said(key(g, i), &format!("Seen {g} {i}"), Opinion::Loved))
        .collect();
    let made = Asked::of(history).shelves(&index);
    let interests: Vec<_> = made
        .iter()
        .filter(|s| shelves::INTERESTS.contains(&s.id))
        .collect();
    assert_eq!(interests.len(), 2);
    for made in interests {
        // All of one kind, and of the one that its name tells.
        let kinds: HashSet<u64> = made.choices.iter().map(group).collect();
        assert_eq!(kinds.len(), 1, "{:?}", made.title);
        let title = made.title.as_deref().unwrap();
        let kind = kinds.iter().next().unwrap();
        assert!(
            title.starts_with(&format!("More Like Seen {kind} ")),
            "{title}"
        );
    }
}

#[test]
fn one_interest_has_a_shelf_too_and_every_card_says_why() {
    let history = (0..4).map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved));
    let made = Asked::of(history.collect()).shelves(&index());
    let own = shelf(&made, shelves::INTERESTS[0]);
    assert!(own.len() >= 8, "{}", own.len());
    let title = made.iter().find(|s| s.id == shelves::INTERESTS[0]);
    let title = title.and_then(|s| s.title.clone()).unwrap();
    let after = title.strip_prefix("More Like ").unwrap();
    let names = |c: &Choice| c.why.names.iter().any(|n| after.contains(n.as_str()));
    assert!(
        own.iter().all(|c| c.why.tie == Tie::Alike && names(c)),
        "{title}"
    );
    // The other would be named after something like it.
    assert!(shelf(&made, shelves::INTERESTS[1]).is_empty());
    // Of two titles nothing can be told yet.
    let two = (0..2).map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved));
    let made = Asked::of(two.collect()).shelves(&index());
    assert!(shelf(&made, shelves::INTERESTS[0]).is_empty());
}

#[test]
fn new_series_are_left_out_rather_than_be_of_no_genre_watched() {
    let index = index();
    let history = (0..6).map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved));
    let made = Asked::of(history.collect()).shelves(&index);
    let new = shelf(&made, shelves::NEW);
    assert!(!new.is_empty() && new.iter().all(|c| group(c) == 0));
    // Who watched next to nothing may be shown anything.
    let made = Asked::of(vec![said(key(9, 0), "Seen", Opinion::Loved)]).shelves(&index);
    let new = shelf(&made, shelves::NEW);
    assert!(new.iter().map(group).collect::<HashSet<_>>().len() > 1);
}

/// Series as TMDB lists them, by their real numbers.
fn listed(series: &[(u64, &str, &[&str])], history: &[Watched]) -> Vec<Shelf> {
    let of = |id: u64| series.iter().find(|s| s.0 == id);
    let genres = |id| -> Vec<String> {
        let some = of(id).map_or(&[][..], |s| s.2);
        some.iter().map(|g| (*g).to_owned()).collect()
    };
    let seen: HashSet<Key> = history.iter().map(|t| t.key).collect();
    let fresh = |(place, (id, ..)): (usize, &(u64, &str, &[&str]))| suggest::Candidate {
        key: (TitleKind::Series, *id),
        genres: genres(*id),
        related: Vec::new(),
        popular: Some(place),
        rating: None,
        counts: 1.,
    };
    let found: Vec<_> = (series.iter().enumerate())
        .map(|(place, one)| suggest::Candidate {
            related: history.iter().map(|t| (t.key, place)).collect(),
            ..fresh((place, one))
        })
        .collect();
    let says = |title: &Watched| suggest::Past {
        key: title.key,
        name: title.name.clone(),
        genres: genres(title.key.1),
        says: taste::Says {
            watched: 1.,
            ..taste::Says::default()
        },
    };
    let taste = suggest::Taste {
        history: history.iter().map(says).collect(),
        exclude: seen,
        ..suggest::Taste::default()
    };
    let new: Vec<_> = series.iter().enumerate().map(fresh).collect();
    shelves::from_lists(&found, &new, &taste, history, None, |key| {
        Some((of(key.1)?.1.to_owned(), None))
    })
}

/// The names on all shelves.
fn names(made: &[Shelf]) -> Vec<&str> {
    let all = made.iter().flat_map(|s| &s.choices);
    all.map(|c| c.name.as_str()).collect()
}

#[test]
fn series_are_told_from_their_beginning_without_the_catalog_too() {
    let drama: &[&str] = &["Drama"];
    let all = [
        (31910, "Naruto Shippūden", drama),
        (46260, "Naruto", drama),
        (60059, "Better Call Saul", drama),
        (1402, "The Walking Dead", drama),
        (211_684, "The Walking Dead: Daryl Dixon", drama),
    ];
    let other = said((TitleKind::Series, 1), "Other", Opinion::Loved);
    // The first part of what is listed, and nothing of what is not.
    let made = listed(&all, std::slice::from_ref(&other));
    assert_eq!(names(&made), ["Naruto", "The Walking Dead"]);
    // Whoever saw how it began is told how it goes on.
    let begun = said((TitleKind::Series, 46260), "Naruto", Opinion::Loved);
    let made = listed(&all, &[other, begun]);
    assert!(names(&made).contains(&"Naruto Shippūden"));
}

/// What people rate a title, and how many do.
type Rating = Option<(f32, u32)>;

/// Films by number, each on the list of the one film watched, and four new ones
/// that are thought as much of as the first of them.
fn lists(films: &[(u64, &str, Rating)], history: &[Watched]) -> Vec<Shelf> {
    let candidate = |(place, (id, _, rating)): (usize, &(u64, &str, Rating))| suggest::Candidate {
        key: (TitleKind::Movie, *id),
        genres: vec!["Drama".into()],
        related: vec![(history[0].key, place)],
        popular: None,
        rating: *rating,
        counts: 1.,
    };
    let found: Vec<_> = films.iter().enumerate().map(candidate).collect();
    let fresh = |place: usize| suggest::Candidate {
        key: (TitleKind::Movie, 1_000_000 + place as u64),
        genres: vec!["Drama".into()],
        related: Vec::new(),
        popular: Some(place),
        rating: films[0].2,
        counts: 1.,
    };
    let fresh: Vec<_> = (0..4).map(fresh).collect();
    let says = taste::weigh(&[taste::Part {
        verdict: history[0].verdict(NOW),
        age_days: None,
    }]);
    let taste = suggest::Taste {
        history: vec![suggest::Past {
            key: history[0].key,
            name: history[0].name.clone(),
            genres: vec!["Drama".into()],
            says: says[0],
        }],
        exclude: history.iter().map(|t| t.key).collect(),
        ..suggest::Taste::default()
    };
    shelves::from_lists(&found, &fresh, &taste, history, None, |key| {
        let known = films.iter().find(|(id, ..)| *id == key.1);
        let name = known.map(|(_, name, _)| (*name).to_owned());
        Some((name.unwrap_or_else(|| format!("{} Fresh", key.1)), None))
    })
}

fn watched_film(id: u64, name: &str) -> Watched {
    let mut film = Watched::new((TitleKind::Movie, id), name, None);
    film.finished = true;
    film
}

#[test]
fn the_lists_send_nobody_into_the_middle_of_a_story() {
    let films = [
        (122, "The Lord of the Rings: The Return of the King", None),
        (121, "The Lord of the Rings: The Two Towers", None),
        (5, "Troy: Director's Cut", None),
        (
            120,
            "The Lord of the Rings: The Fellowship of the Ring",
            None,
        ),
        (6, "Another", None),
    ];
    let ids = |made: &[Shelf]| -> Vec<u64> {
        let first = shelf(made, shelves::FOR_YOU);
        first.iter().map(|c| c.key.1).collect()
    };
    let made = lists(&films, &[watched_film(1, "Some Film")]);
    assert_eq!(ids(&made), [120, 6], "the first part, in place of the last");
    let begun = [
        watched_film(120, "The Lord of the Rings: The Fellowship of the Ring"),
        watched_film(1, "Some Film"),
    ];
    assert_eq!(ids(&lists(&films, &begun)), [121, 6]);
    // What came out lately has a shelf of its own.
    let new = shelf(&made, shelves::NEW);
    assert_eq!(new[0].key.1, 1_000_000);
    assert_eq!(new[0].why.note.as_deref(), Some("New, and popular now"));
}

#[test]
fn what_a_list_says_of_a_later_part_is_not_said_of_the_first() {
    let film = |id, related: &[(Key, usize)], popular| suggest::Candidate {
        key: (TitleKind::Movie, id),
        genres: vec!["Adventure".into()],
        related: related.to_vec(),
        popular,
        rating: None,
        counts: 1.,
    };
    let (seen, bad) = ((TitleKind::Movie, 900_000_001), (TitleKind::Movie, 120));
    let past = |key, name: &str, watched| suggest::Past {
        key,
        name: name.into(),
        genres: vec!["Drama".into()],
        says: taste::Says {
            watched,
            ..taste::Says::default()
        },
    };
    let made = |history: Vec<suggest::Past>, found: &[suggest::Candidate]| {
        let watched: Vec<_> = (history.iter())
            .map(|p| watched_film(p.key.1, &p.name))
            .collect();
        let taste = suggest::Taste {
            exclude: history.iter().map(|p| p.key).collect(),
            history,
            ..suggest::Taste::default()
        };
        let name = |key: Key| Some((format!("{} Film", key.1), None));
        let made = shelves::from_lists(found, &[], &taste, &watched, None, name);
        shelf(&made, shelves::FOR_YOU).to_vec()
    };
    // The third part of The Lord of the Rings is on its list, and the first,
    // which many watch, is not.
    let found = [film(122, &[(seen, 0)], None), film(120, &[], Some(0))];
    let first = &made(vec![past(seen, "Some Film", 1.)], &found)[0];
    assert_eq!(first.key.1, 120);
    assert!(first.why.names.is_empty(), "{:?}", first.why);
    // Nor for another film of the same name, which has no such list.
    let same = past((TitleKind::Movie, 900_000_003), "Some Film", 0.5);
    let first = &made(vec![past(seen, "Some Film", 1.), same], &found)[0];
    assert!(first.why.names.is_empty(), "{:?}", first.why);
    // Nor does the second come forward for whoever thought the first one bad.
    let found = [
        film(900_000_002, &[(seen, 0)], None),
        film(121, &[(seen, 1)], None),
    ];
    let had = |first| vec![past(seen, "Some Film", 1.), past(bad, "The First", first)];
    let ids = |some: Vec<Choice>| some.iter().map(|c| c.key.1).collect::<Vec<_>>();
    assert_eq!(ids(made(had(1.), &found))[0], 121);
    assert_eq!(ids(made(had(-1.), &found))[0], 900_000_002);
}

#[test]
fn a_kind_is_turned_away_before_anyone_asked_what_a_film_is() {
    // Of these numbers The Lord of the Rings has 120 to 122, and Princess
    // Mononoke 128: epic fantasy, which no genre says yet.
    let model = tiny();
    let seen = |id: u64, rating| Watched {
        rating: Some(rating),
        last_ms: Some(NOW),
        ..watched_film(id, &format!("Film {id}"))
    };
    let made = |rating| -> HashSet<u64> {
        let mut history: Vec<_> = [101, 103, 105].map(|id| seen(id, 9.)).into();
        history.extend([120, 121].map(|id| seen(id, rating)));
        let request = Request {
            history: &history,
            exclude: &HashSet::new(),
            genres: &[],
            releases: &[],
            now_ms: NOW,
            format: Format::Movies,
            explore: Explore::Never,
            shown: &HashMap::new(),
            films: &HashMap::new(),
            ratings: &HashMap::new(),
        };
        let made = shelves::from_model(&model, &request, &HashMap::new());
        let all = made.iter().flat_map(|s| &s.choices);
        all.map(|c| c.key.1).collect()
    };
    assert!(made(9.).contains(&128) && !made(2.).contains(&128));
}

#[test]
fn a_story_goes_on_however_long_a_history_is() {
    let (mut shows, mut vectors) = catalog();
    shows.push(Show {
        maze: 999,
        // Star Wars: The Clone Wars, which goes on from Attack of the Clones.
        tmdb: Some(4194),
        name: "Star Wars: The Clone Wars".into(),
        ..shows[59].clone()
    });
    vectors.push(vector(0, 59));
    let index = pack(&shows, &vectors);
    let more = (0..4).flat_map(|g| (0..55).map(move |i| (g, i)));
    let mut history: Vec<Watched> = more
        .map(|(g, i)| said(key(g, i), &format!("Seen {g} {i}"), Opinion::Loved))
        .collect();
    let mut film = watched_film(1894, "Attack of the Clones");
    film.last_ms = Some(NOW - 4000 * 86_400_000);
    history.push(film);
    let made = Asked::of(history).shelves(&index);
    let all = made.iter().flat_map(|s| &s.choices);
    let next = all.into_iter().find(|c| c.key.1 == 4194).unwrap();
    assert_eq!(
        next.why.line.as_deref(),
        Some("Next after Attack of the Clones")
    );
}

#[test]
fn a_shelf_that_would_be_too_short_takes_nothing_from_the_first() {
    let (mut shows, vectors) = catalog();
    // All of one world, of which such a shelf has no more than one or three.
    let letters = ('a'..='h').flat_map(|a| ('a'..='h').map(move |b| format!("{a}{b}")));
    for (show, word) in shows.iter_mut().take(60).zip(letters) {
        show.name = format!("{word} Godzilla");
    }
    let index = pack(&shows, &vectors);
    let history = (0..4).map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved));
    let made = Asked::of(history.collect()).shelves(&index);
    assert!(shelf(&made, shelves::INTERESTS[0]).is_empty());
    let first = shelf(&made, shelves::FOR_YOU);
    let own = first.iter().filter(|c| group(c) == 0).count();
    assert!(own > 30, "{own}");
    // Nor does one that is long enough take what is not on it.
    for (i, show) in shows.iter_mut().take(60).enumerate() {
        if i % 2 == 0 {
            show.name = format!("The {i}th Fantasy");
        }
    }
    let index = pack(&shows, &vectors);
    let history = (0..4).map(|i| said(key(0, i), &format!("Seen {i}"), Opinion::Loved));
    let made = Asked::of(history.collect()).shelves(&index);
    assert!(shelf(&made, shelves::INTERESTS[0]).len() >= 8);
    let all = made.iter().flat_map(|s| &s.choices);
    let own: HashSet<Key> = all.filter(|c| group(c) == 0).map(|c| c.key).collect();
    assert_eq!(own.len(), 56, "all but the four watched");
}

#[test]
fn the_lists_are_weighed_by_what_people_think_of_a_title() {
    let mut films: Vec<(u64, String, Rating)> = (0..90)
        .map(|i| (100_000 + i, format!("Usual {i}"), Some((6.8, 9_000))))
        .collect();
    films[0] = (1, "Poor".into(), Some((4.4, 9_000)));
    films[1] = (2, "Hardly rated".into(), Some((1., 2)));
    let gems = ["Pearl", "Opal", "Amber", "Jade"].into_iter().zip(3..);
    films.extend(gems.map(|(name, id)| (id, name.to_owned(), Some((7.9, 400)))));
    let films: Vec<_> = films.iter().map(|(i, n, r)| (*i, n.as_str(), *r)).collect();
    let made = lists(&films, &[watched_film(9, "Some Film")]);
    let first = shelf(&made, shelves::FOR_YOU);
    let at = |id| first.iter().position(|c| c.key.1 == id).unwrap();
    assert!(first.iter().all(|c| c.key.1 != 1), "many think it bad");
    assert!(at(2) < 3, "two votes say nothing: {}", at(2));
    let few = |made: &[Shelf]| -> HashSet<u64> {
        let few = shelf(made, shelves::LESSER_KNOWN).iter();
        few.map(|c| c.key.1).collect()
    };
    assert_eq!(few(&made), HashSet::from([3, 4, 5, 6]));
    // Three are no shelf.
    let made = lists(&films[..93], &[watched_film(9, "Some Film")]);
    assert!(few(&made).is_empty());
    assert!(shelf(&made, shelves::NEW).is_empty(), "nobody likes it");
}

#[test]
fn a_new_film_no_list_relates_to_anything_still_says_what_it_is_like() {
    // The Fellowship of the Ring, and The Odyssey, which came out this year.
    let (rings, willow) = ((TitleKind::Movie, 120), (TitleKind::Movie, 847));
    let others = [900_000_001, 900_000_002, 900_000_003].map(|id| (TitleKind::Movie, id));
    let genres = vec!["Adventure".to_owned(), "Fantasy".to_owned()];
    let history = [watched_film(rings.1, "The Fellowship of the Ring")];
    let says = taste::weigh(&[taste::Part {
        verdict: history[0].verdict(NOW),
        age_days: None,
    }]);
    let taste = suggest::Taste {
        history: vec![suggest::Past {
            key: rings,
            name: history[0].name.clone(),
            genres: genres.clone(),
            says: says[0],
        }],
        ..suggest::Taste::default()
    };
    let fresh = |key| suggest::Candidate {
        key,
        genres: genres.clone(),
        related: Vec::new(),
        popular: Some(3),
        rating: None,
        counts: 1.,
    };
    let name = |key: Key| match key == willow {
        true => Some(("Willow".to_owned(), Some(2026))),
        false => Some((format!("{} Other", key.1), Some(2026))),
    };
    let few = shelves::from_lists(&[], &[fresh(willow)], &taste, &history, None, name);
    assert!(shelf(&few, shelves::NEW).is_empty(), "one is no shelf");
    let new: Vec<_> = others.into_iter().chain([willow]).map(fresh).collect();
    let made = shelves::from_lists(&[], &new, &taste, &history, None, name);
    // What is like something comes first.
    let first = &shelf(&made, shelves::NEW)[0];
    assert_eq!(first.key, willow);
    let why = &first.why;
    assert_eq!(why.names, ["The Fellowship of the Ring"]);
    assert_eq!(
        (why.tie, why.kind.as_deref()),
        (Tie::Alike, Some("Epic fantasy"))
    );
    assert_eq!(why.note, None);
}
