//! Shelves made from a small made-up catalog: several interests, dislikes,
//! what is left out, formats, and a series only the catalog knows.

use std::collections::{HashMap, HashSet};

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Opinion, Watched};
use torflix_core::settings::{Explore, Format};
use torflix_recommend::blend::{Detail, Origin, Weights};
use torflix_recommend::shelves::{self, Choice, Listed, Request, Shelf};
use torflix_recommend::{Index, IndexAbout, Model, Show};

fn tiny() -> Model {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/tiny/model.safetensors");
    Model::open(file.as_ref()).unwrap()
}

/// 2026-12-22.
const NOW: i64 = 1_797_897_600_000;
const DIMS: usize = 8;

/// What the made-up series are about, 60 of each.
const ABOUT: [(&str, &str); 4] = [
    ("Mystery", "time-travel"),
    ("Comedy", "workplace"),
    ("Western", "frontier"),
    ("Romance", "royal-court"),
];

fn vector(group: usize, i: usize) -> Vec<f32> {
    // Alike within a group, a little different each.
    let mut v = [0.; DIMS];
    v[group] = 1.;
    v[4 + i % 4] = 0.15 + (i % 7) as f32 * 0.03;
    let long = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    v.iter().map(|x| x / long).collect()
}

/// Series 10,000 and on. The first of each group are the best known.
fn catalog() -> (Vec<Show>, Vec<Vec<f32>>) {
    let mut shows = Vec::new();
    let mut vectors = Vec::new();
    for (group, (genre, term)) in ABOUT.iter().enumerate() {
        for i in 0..60 {
            let id = (group * 100 + i) as u32;
            shows.push(Show {
                maze: 1 + id,
                tmdb: Some(10_000 + u64::from(id)),
                name: format!("{genre} {i}"),
                premiered: Some(format!(
                    "{}-03-01",
                    if i % 10 == 9 { 2026 } else { 1980 + i % 40 }
                )),
                genres: vec![(*genre).into()],
                traits: vec![(*term).into()],
                form: "Scripted".into(),
                language: "en".into(),
                rating: Some(7. + (i % 5) as f32 * 0.3),
                fame: 95 - i as u8,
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
    (TitleKind::Series, (10_000 + group * 100 + i) as u64)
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
    (choice.key.1 - 10_000) / 100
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
    shows.push(Show {
        maze: 999,
        tmdb: Some(99_999),
        name: "Obscure".into(),
        premiered: Some("1994-01-01".into()),
        genres: vec!["Mystery".into()],
        traits: vec!["time-travel".into()],
        creators: vec!["The Maker".into()],
        form: "Scripted".into(),
        language: "en".into(),
        fame: 3,
        ..Show::default()
    });
    vectors.push(vector(0, 0));
    shows[0].creators = vec!["The Maker".into()];
    let index = pack(&shows, &vectors);
    let model = tiny();
    let key = (TitleKind::Series, 99_999);
    assert!(model.find(key).is_none());
    let history = vec![
        said(self::key(0, 0), "Mystery 0", Opinion::Loved),
        said(self::key(0, 3), "Mystery 3", Opinion::Loved),
    ];
    for model in [None, Some(&model)] {
        let made = Asked::of(history.clone()).ask(&index, model, Listed::default());
        let first = shelf(&made, shelves::FOR_YOU);
        let found = first
            .iter()
            .take(40)
            .find(|c| c.key == key)
            .expect("it is there");
        assert_eq!(found.why.names[0], "Mystery 0");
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
        let say =
            |c: &&Choice| c.why.note.as_deref() == Some("A change from what you usually watch");
        (
            first.filter(say).count(),
            !shelf(&made, shelves::DIFFERENT).is_empty(),
        )
    };
    assert_eq!(strays(&asked), (0, false));
    asked.explore = Explore::Sometimes;
    assert_eq!(strays(&asked), (4, true));
    asked.explore = Explore::Often;
    assert_eq!(strays(&asked).0, 8);
}

#[test]
fn titles_the_lists_name_come_forward_where_there_is_no_model() {
    let index = index();
    let asked = Asked::of(vec![said(key(0, 0), "A", Opinion::Liked)]);
    let listed = Choice {
        key: key(3, 40),
        name: "Romance 40".into(),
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
    let at = first.iter().position(|c| c.key == key(3, 40)).unwrap();
    assert!(at < 10, "{at}");
    assert_eq!(first[at].why.names, ["A"]);
    let detail = first[at].why.detail.as_ref().unwrap();
    assert!(detail.from.contains(&Origin::Listed));
    // The same is made from the same.
    assert_eq!(asked.shelves(&index), asked.shelves(&index));
}
