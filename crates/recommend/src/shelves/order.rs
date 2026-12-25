//! In which order cards stand on a shelf, and which of them are left out.

use super::*;

/// Fewer little-known titles than these are no shelf.
pub(super) const A_FEW: usize = 4;

/// One title of each story and each line on a shelf: "Naruto" and "Naruto
/// Shippūden", or two of "Planet Earth", are not two suggestions.
pub(super) fn one_of_each(choices: Vec<Choice>) -> Vec<Choice> {
    let mut kept: Vec<(Choice, story::Named)> = Vec::new();
    for one in choices {
        let name = story::Named::of(&one.name);
        let same = |(other, known): &(Choice, story::Named)| {
            known.same_line(&name) || story::is_shared(one.key, other.key)
        };
        if !kept.iter().any(same) {
            kept.push((one, name));
        }
    }
    kept.into_iter().map(|(one, _)| one).collect()
}

/// Cards on which a story or a world of stories is there once.
pub(super) const ONCE: usize = 12;

/// The same with what is of one world at least [`ONCE`] cards apart, as far as
/// there is something to put between them: "Stargate SG-1" and "Stargate
/// Atlantis" are two suggestions, and not next to each other.
pub(super) fn spread(choices: Vec<Choice>) -> Vec<Choice> {
    let worlds = choices.iter().map(|c| story::World::of(c.key, &c.name));
    let worlds: Vec<story::World> = worlds.collect();
    let mut left: Vec<usize> = (0..choices.len()).collect();
    let mut order: Vec<usize> = Vec::new();
    while !left.is_empty() {
        let last = &order[order.len().saturating_sub(ONCE - 1)..];
        let free = |i: &usize| {
            last.iter()
                .all(|other| !worlds[*i].is_shared(&worlds[*other]))
        };
        let next = left.iter().position(free).unwrap_or(0);
        order.push(left.remove(next));
    }
    let mut choices: Vec<Option<Choice>> = choices.into_iter().map(Some).collect();
    order.iter().filter_map(|i| choices[*i].take()).collect()
}

/// Titles of the world of the one a shelf is named `after` that there may be on
/// it: whoever loves one "Star Trek" looks for the others.
const OF_ITS_WORLD: usize = 3;

/// What is on a shelf of more like some title, with one of each other world:
/// eight times "Scooby-Doo" is one suggestion.
pub(super) fn one_of_world(choices: Vec<Choice>, after: &[String]) -> Vec<Choice> {
    let nobody = (TitleKind::Movie, 0);
    let own: Vec<_> = (after.iter())
        .map(|name| story::World::of(nobody, name))
        .collect();
    let mut kept: Vec<(Choice, story::World)> = Vec::new();
    for one in choices {
        let world = story::World::of(one.key, &one.name);
        let such = kept.iter().filter(|(_, other)| other.is_shared(&world));
        let most = match own.iter().any(|own| own.is_shared(&world)) {
            true => OF_ITS_WORLD,
            false => 1,
        };
        if such.count() < most {
            kept.push((one, world));
        }
    }
    kept.into_iter().map(|(one, _)| one).collect()
}

/// What something in particular speaks for is new for this viewer, and the rest
/// is just new: on the shelves beside the first there is that, of whoever liked
/// anything, only to fill the first [`A_ROW`].
pub(super) fn own_first(id: &str, mut choices: Vec<Choice>, liked: usize) -> Vec<Choice> {
    if !matches!(id, NEW | LESSER_KNOWN) {
        return choices;
    }
    choices.sort_by_key(|c| !c.why.speaks());
    let own = choices.iter().filter(|c| c.why.speaks()).count();
    if liked > 0 {
        choices.truncate(own.max(A_ROW));
    }
    choices
}

/// Cards seen at once in a window of the usual size.
pub(super) const A_ROW: usize = 6;

/// Every so many cards there may be one that nothing in particular speaks for.
const BARE_EVERY: usize = 6;

/// The same with what something of the history `speaks` for before the rest,
/// which is only popular or fits as a whole: one of those may be good, and a
/// shelf of them is anybody's.
pub(super) fn speaking_first<T>(some: Vec<T>, liked: usize, speaks: impl Fn(&T) -> bool) -> Vec<T> {
    // Of whoever liked a few there is less to go by.
    let every = BARE_EVERY.min(1 + liked);
    let mut left: Vec<Option<T>> = some.into_iter().map(Some).collect();
    let bare: Vec<bool> = left.iter().flatten().map(|one| !speaks(one)).collect();
    let (mut out, mut had) = (Vec::new(), 0);
    while out.len() < left.len() {
        let free = |i: &usize| left[*i].is_some();
        let all = (0..left.len()).filter(free);
        let may = (had + 1) * every <= out.len() + 1;
        let first = all.clone().find(|i| may || !bare[*i]);
        let Some(next) = first.or_else(|| all.clone().next()) else {
            break;
        };
        had += usize::from(bare[next]);
        out.extend(left[next].take());
    }
    out
}

/// The cards of a shelf in the order they stand in, for whoever `liked` so many
/// titles: no title of the history is everywhere.
pub(super) fn in_order(id: &str, mut choices: Vec<Choice>, liked: usize) -> Vec<Choice> {
    if matches!(id, NEW | FOR_YOU | LESSER_KNOWN) {
        choices = shared_out(choices, liked, id != FOR_YOU);
    }
    if id == FOR_YOU {
        choices = next_first(choices);
    }
    told_apart(id, choices)
}

/// Where the next parts of stories they liked stand at the latest.
const NEXT_AT: [usize; 2] = [2, 9];

/// The same with the next parts of stories they liked among the first cards:
/// nothing suits whoever liked "The Hunger Games" better than "Catching Fire".
/// Many saw it, though, before they kept a record of what they watch, so it
/// does not come before all else.
pub(super) fn next_first(mut choices: Vec<Choice>) -> Vec<Choice> {
    for (nth, place) in NEXT_AT.into_iter().enumerate() {
        let next = choices.iter().enumerate().filter(|(_, c)| c.why.goes_on());
        let next = next.map(|(at, _)| at).nth(nth);
        if let Some(at) = next.filter(|at| *at > place) {
            let next = choices.remove(at);
            choices.insert(place, next);
        }
    }
    choices
}

/// The same with no title of the history first on more than about every fourth
/// card so far, however many it speaks for: eleven films that people who like
/// one film watch are what they watch, and not what this viewer does. Where
/// none is left that others speak for, a shelf that may be `short` ends, and
/// another goes on with whoever was named least.
pub(super) fn shared_out(choices: Vec<Choice>, liked: usize, short: bool) -> Vec<Choice> {
    if liked < leaning::KNOWN {
        return choices;
    }
    let mut left = choices;
    let mut had: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Choice> = Vec::new();
    while !left.is_empty() {
        let most = 1 + out.len() / 4;
        let times = |c: &Choice| {
            let first = c.why.names.first();
            first.map_or(0, |name| had.get(name).copied().unwrap_or(0))
        };
        let next = match left.iter().position(|c| times(c) < most) {
            Some(next) => next,
            None if short && out.len() >= A_ROW => break,
            None => (0..left.len())
                .min_by_key(|i| times(&left[*i]))
                .unwrap_or(0),
        };
        let next = left.remove(next);
        if let Some(name) = next.why.names.first() {
            *had.entry(name.clone()).or_default() += 1;
        }
        out.push(next);
    }
    out
}

/// What is left of a shelf once each story is on it once, and what is of one
/// world stands apart. A few titles that are new or little known are no shelf.
pub(super) fn told_apart(id: &str, choices: Vec<Choice>) -> Vec<Choice> {
    let choices = spread(one_of_each(choices));
    match id {
        LESSER_KNOWN | NEW if choices.len() < A_FEW => Vec::new(),
        _ => choices,
    }
}

/// The same with nothing that is there for a change among the first cards:
/// those are for what suits best, unless changes are wanted often.
pub(super) fn settled(choices: Vec<Choice>) -> Vec<Choice> {
    let strays = |c: &Choice| {
        let from = c.why.detail.as_ref().map(|d| &d.from);
        from.is_some_and(|from| from.contains(&Origin::Stray))
    };
    let early = choices.iter().take(ONCE).filter(|c| strays(c)).count();
    let (first, rest) = choices.split_at((ONCE + early).min(choices.len()));
    let (late, first): (Vec<Choice>, Vec<Choice>) = first.iter().cloned().partition(strays);
    first
        .into_iter()
        .chain(late)
        .chain(rest.iter().cloned())
        .collect()
}

/// The same in an order in which no kind has more than about a quarter of the
/// shelf at any time, or its share where there are fewer kinds. What is left
/// over is left out: a shelf of one kind is none of what is different.
pub(super) fn mixed(some: Vec<Found>, kind: impl Fn(&Found) -> String) -> Vec<Found> {
    let mut left: Vec<(String, Found)> = some.into_iter().map(|f| (kind(&f), f)).collect();
    let mut had: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    let several = left.iter().any(|(kind, _)| *kind != left[0].0);
    loop {
        // A kind there is little of leaves its place to the others.
        let kinds: HashSet<&String> = left.iter().map(|(kind, _)| kind).collect();
        let parts = if several { kinds.len().clamp(2, 4) } else { 4 };
        let most = 1 + (out.len() + 1) / parts;
        let free = |kind: &String| had.get(kind).copied().unwrap_or(0) < most;
        let Some(at) = left.iter().position(|(kind, _)| free(kind)) else {
            return out;
        };
        let (kind, found) = left.remove(at);
        *had.entry(kind).or_default() += 1;
        out.push(found);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_nothing_speaks_for_comes_after_what_something_does() {
        // Even numbers speak.
        let speaks = |n: &usize| n.is_multiple_of(2);
        let some = |n: usize| if n < 8 { 2 * n + 1 } else { 2 * n };
        let made = |liked| speaking_first((0..20).map(some).collect(), liked, speaks);
        let bare = |some: &[usize]| some.iter().filter(|n| !speaks(n)).count();
        assert_eq!(made(8).len(), 20);
        assert_eq!((bare(&made(8)[..5]), bare(&made(8)[..12])), (0, 2));
        assert_eq!(bare(&made(1)[..12]), 6);
        // Where nothing is known, or nothing speaks for anything, all of it
        // stays as it was.
        assert_eq!(made(0), (0..20).map(some).collect::<Vec<_>>());
        assert_eq!(speaking_first(vec![3, 1, 5], 8, speaks), [3, 1, 5]);
    }

    fn named(id: u64, name: &str, next: bool) -> Choice {
        Choice {
            key: (TitleKind::Movie, id),
            name: format!("Film {id}"),
            year: None,
            why: Why {
                names: vec![name.to_owned()],
                line: next.then(|| goes_on(name)),
                ..Why::default()
            },
        }
    }

    #[test]
    fn no_title_speaks_for_a_whole_shelf() {
        let some = || (0..30).map(|n| named(n, if n < 20 { "Heat" } else { "Ronin" }, false));
        let of = |short| shared_out(some().collect(), 9, short);
        let heat = |some: &[Choice]| some.iter().filter(|c| c.why.names == ["Heat"]).count();
        // With one other title to name there is no more than half of each.
        assert_eq!(heat(&of(false)[..4]), 2);
        assert!(heat(&of(false)[..12]) <= 6);
        assert_eq!(of(false).len(), 30, "nothing is lost of the first shelf");
        assert!(of(true).len() < 30);
        // Of a few titles there is nobody else to name.
        let few = shared_out(some().collect(), 2, true);
        assert_eq!(few, some().collect::<Vec<_>>());
    }

    #[test]
    fn the_next_part_of_a_story_is_among_the_first_cards() {
        let some = (0..30).map(|n| named(n, "Heat", n >= 28));
        let made: Vec<u64> = next_first(some.collect()).iter().map(|c| c.key.1).collect();
        assert_eq!(made[..11], [0, 1, 28, 2, 3, 4, 5, 6, 7, 29, 8]);
    }

    #[test]
    fn a_story_has_one_card_on_a_shelf() {
        let choice = |kind, id, name: &str| Choice {
            key: (kind, id),
            name: name.into(),
            year: None,
            why: Why::default(),
        };
        let (film, series) = (TitleKind::Movie, TitleKind::Series);
        let made = one_of_each(vec![
            choice(series, 46260, "Naruto"),
            choice(film, 1, "Blue Planet"),
            choice(series, 31910, "Naruto Shippūden"),
            choice(film, 2, "Blue Planet II"),
            choice(series, 3, "Hellsing Ultimate"),
            choice(series, 4, "Hellsing"),
            choice(series, 5, "Life"),
            choice(series, 6, "Life on Mars"),
            choice(series, 7, "1883"),
            choice(series, 8, "1923"),
        ]);
        let left: Vec<u64> = made.iter().map(|c| c.key.1).collect();
        assert_eq!(left, [46260, 1, 3, 5, 6, 7, 8]);
    }

    #[test]
    fn no_kind_takes_a_shelf_over() {
        let of = |kinds: &str| {
            let found = kinds.chars().enumerate().map(|(at, kind)| Found {
                at,
                value: 0.,
                because: Vec::new(),
                kin: None,
                note: Some(kind.into()),
                detail: Detail::default(),
            });
            let made = mixed(found.collect(), |f| f.note.clone().unwrap());
            made.into_iter().filter_map(|f| f.note).collect::<String>()
        };
        assert_eq!(of("aaaaaaaa"), "a", "one kind alone is no change");
        assert!(of("aaaabbbb").len() >= 6, "of two each has a half");
        let many = of("aaaaaaaabcdebcdebcde");
        let first = many.chars().take(8).filter(|c| *c == 'a').count();
        assert!(first <= 3, "{many}");
        assert_eq!(of("abababab").len(), 8);
    }
}
