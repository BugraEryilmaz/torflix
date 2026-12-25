//! What a card says, and which titles of the history it names.

use std::cmp::Ordering;

use super::*;

/// Why a title is on a shelf.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Why {
    /// Titles of the history that speak for it, the strongest first.
    pub names: Vec<String>,
    /// How many there are in all.
    pub speak: usize,
    /// What it has to do with them.
    pub tie: Tie,
    /// Of what kind it and they are, where it is like them: "Crime drama".
    pub kind: Option<String>,
    /// Why, in other words than their names.
    pub note: Option<String>,
    /// Whether it is like one of them all the same, in more than a card can say.
    pub kin: bool,
    /// What it shares with them, where that is known: "The time travel of
    /// Dark".
    pub line: Option<String>,
    /// How it came to be here, for whoever wants to know.
    pub detail: Option<Detail>,
}

impl Why {
    /// What a card says of the titles chosen to be named on it.
    pub(super) fn of((because, speak, tie): (Vec<Because>, usize, Tie)) -> Self {
        Self {
            speak,
            tie,
            kind: because.first().and_then(|b| b.kind.clone()),
            line: because.iter().find_map(|b| b.shared.clone()),
            names: because.into_iter().map(|b| b.name).collect(),
            ..Self::default()
        }
    }

    /// The same on a shelf that is named `after` titles of the history: what
    /// they and this have in common, as whom it is like stands above it.
    pub(super) fn under(mut self, after: &[String]) -> Self {
        let own = self.names.first().is_some_and(|name| after.contains(name));
        if !own || self.tie != Tie::Alike || self.goes_on() {
            return self;
        }
        let shared = self.line.as_ref().and_then(|line| {
            let what = after
                .iter()
                .find_map(|name| line.strip_suffix(&format!(" of {name}")));
            what?.strip_prefix("The ").map(str::to_owned)
        });
        let capital = |what: String| what[..1].to_uppercase() + &what[1..];
        let what = shared.map(capital).or_else(|| match &self.line {
            Some(line) => Some(line.clone()),
            None => self.kind.clone(),
        });
        self.line = what;
        self
    }

    /// Whether something of the history speaks for it, named or not.
    pub(super) fn speaks(&self) -> bool {
        self.kin || !self.names.is_empty()
    }

    /// The titles of the history that the card names.
    pub fn named(&self) -> impl Iterator<Item = &String> {
        let line = self.line.as_ref();
        let said = move |name: &&String| line.is_none_or(|line| line.contains(name.as_str()));
        self.names.iter().filter(said)
    }

    /// Whether it is the next part of a story they liked.
    pub(super) fn goes_on(&self) -> bool {
        let line = self.line.as_ref();
        line.is_some_and(|line| line.starts_with(NEXT_AFTER))
    }
}

/// Whether a reason's first word is one of [`likeness::FROM`], which keeps
/// its capital.
pub fn is_from(word: &str) -> bool {
    likeness::FROM
        .iter()
        .any(|(_, from)| from.starts_with(word))
}

/// The names of a reason as a card says them: "Crime drama, like The Wire and
/// Fargo", "Watched by fans of Dark, Severance and 3 more". `speak` is how many
/// there are in all.
pub fn named(names: &[String], speak: usize, tie: Tie, kind: Option<&str>) -> String {
    let what = match kind.filter(|_| tie == Tie::Alike) {
        Some(kind) => format!("{kind}, like"),
        None => tie.said().to_owned(),
    };
    let more = speak.saturating_sub(names.len());
    match (names, more) {
        ([], _) => String::new(),
        ([one], 0) => format!("{what} {one}"),
        ([all @ .., last], 0) => format!("{what} {} and {last}", all.join(", ")),
        (names, more) => format!("{what} {} and {more} more", names.join(", ")),
    }
}

/// A title on a shelf.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub key: Key,
    pub name: String,
    pub year: Option<i32>,
    pub why: Why,
}

/// Titles of the history named on a card.
pub(super) const NAMED: usize = 3;

/// Titles of a history from which on none need be named on more cards than
/// [`OFTEN`] of all.
pub(super) const MANY: usize = 10;

pub(super) const OFTEN: f32 = 0.16;

/// How much oftener one is named where nothing else speaks for a title.
pub(super) const LAST: f32 = 1.25;

/// Which titles of the history were named on the cards so far. The same few
/// would stand on every card of someone's Home, where others speak for a
/// suggestion nearly as much.
pub(super) struct Named {
    pub(super) times: HashMap<String, f32>,
    pub(super) cards: f32,
    /// The same of the cards seen first, in the order they came to stand in.
    first: HashMap<String, usize>,
    seen: usize,
    /// Whether there are enough titles to name others.
    many: bool,
    /// What the shelf being filled is named after. Its cards are all there for
    /// that, and do not say so once more: see [`Why::under`].
    pub(super) after: Vec<String>,
}

impl Named {
    pub(super) fn of(history: usize) -> Self {
        Self {
            times: HashMap::new(),
            cards: 0.,
            first: HashMap::new(),
            seen: 0,
            many: history >= MANY,
            after: Vec::new(),
        }
    }

    /// Take from the first cards of a shelf, once they stand in their order,
    /// the titles that are named on about a quarter of all of those already,
    /// where another one is named beside. A taste that turned brings all that
    /// was watched since to the front, and that is a few titles.
    pub(super) fn trim(&mut self, choices: &mut [Choice]) {
        for why in choices.iter_mut().take(ONCE).map(|c| &mut c.why) {
            self.seen += 1;
            let most = 1 + self.seen / 5;
            let had = |name: &String| self.first.get(name).copied().unwrap_or(0);
            while self.many && why.line.is_none() && why.names.len() > 1 {
                let over = why.names.iter().enumerate();
                let over = over.filter(|(_, name)| had(name) >= most);
                let Some((at, _)) = over.max_by_key(|(_, name)| had(name)) else {
                    break;
                };
                // "And one more" says nothing where it was named before.
                why.speak -= usize::from(why.speak == why.names.len());
                why.names.remove(at);
            }
            for name in why.named() {
                *self.first.entry(name.clone()).or_default() += 1;
            }
        }
    }

    /// Choose whom to name, of all that speak for a title, the strongest
    /// first, which is always among them unless it was named too often. Says
    /// as well how many there are that say about as much, and what ties them
    /// to it. A card says only one of that, a likeness before all else.
    /// "Comedy, like Taskmaster" says nothing of another "Taskmaster".
    pub(super) fn choose(&mut self, name: &str, all: &[Because]) -> (Vec<Because>, usize, Tie) {
        let under = !self.after.is_empty();
        self.cards += f32::from(u8::from(!under));
        let most = OFTEN * self.cards + 2.;
        let times = |b: &Because| self.times.get(&b.name).copied().unwrap_or(0.);
        let own = |b: &Because| !self.many || self.after.contains(&b.name);
        let within = |b: &&Because, by: f32| own(b) || times(b) + 1. <= by * most;
        let other: Vec<&Because> = all.iter().filter(|b| b.name != name).collect();
        let few = |by: f32| -> Vec<&Because> {
            let free = other.iter().filter(|b| within(b, by));
            free.copied().collect()
        };
        // What says why is said a little too often rather than not at all.
        let all = match few(1.) {
            free if free.is_empty() => few(LAST),
            free => free,
        };
        let tie = all.iter().map(|b| b.tie).min().unwrap_or_default();
        let all: Vec<&Because> = all.into_iter().filter(|b| b.tie == tie).collect();
        let most = all.first().map_or(0., |b| b.strength);
        // What the card says of the first is so of the others as well.
        let kind = all.first().and_then(|b| b.kind.as_ref());
        let mut some: Vec<&Because> = Vec::new();
        let same = |b: &&Because| b.strength >= 0.6 * most && b.kind.as_ref() == kind;
        for one in all.iter().copied().filter(same) {
            // Two series can go by one name.
            if some.iter().all(|b| b.name != one.name) {
                some.push(one);
            }
        }
        let speak = some.len();
        let worth = |b: &Because| {
            let share = times(b) / (self.cards + 5.);
            b.strength * (1. - 3. * share).max(0.1)
        };
        if let Some((_, others)) = some.split_first_mut() {
            others.sort_by(|a, b| worth(b).total_cmp(&worth(a)));
        }
        some.truncate(NAMED);
        some.sort_by(|a, b| b.strength.total_cmp(&a.strength));
        for one in some.iter().filter(|_| !under) {
            *self.times.entry(one.name.clone()).or_default() += 1.;
        }
        (some.into_iter().cloned().collect(), speak, tie)
    }
}

/// How a card begins that is there for going on with a story.
const NEXT_AFTER: &str = "Next after ";

/// What a card says of the next part of a story, which may well be told of what
/// happened before.
pub(crate) fn goes_on(name: &str) -> String {
    format!("{NEXT_AFTER}{name}")
}

/// Genres that say of a title what it is. Half of all there is are thrillers,
/// comedies or adventures.
pub(super) const NARROW: [&str; 12] = [
    "Anime", "Children", "Food", "History", "Horror", "Medical", "Music", "Nature", "Sports",
    "Travel", "War", "Western",
];

/// Whether something of the history speaks for a title that is like none of
/// it, so that it has a place on a shelf of what is new or little known: a
/// finer kind they share that tells something, or a genre that says what it is.
pub(super) fn is_kindred(key: Key, genres: &[String], leaning: &Leaning) -> bool {
    let kinds = kinds::of(key);
    match leaning.kindred(kinds) {
        // That there is a little of it in both says nothing.
        Some(_) => {
            let mut known_for = kinds::known_for(kinds).iter();
            known_for.any(|kind| !kinds::is_vague(*kind) && leaning.watches(*kind))
        }
        None => {
            let narrow = genres.iter().filter(|g| NARROW.contains(&g.as_str()));
            narrow.into_iter().any(|g| leaning.to(g) >= 0.15)
        }
    }
}

/// Why a title is there that no title of the history speaks for: the finer
/// kind it is known for that there is most of there, or else the genre.
pub(super) fn by_genre(
    kinds: &[Kind],
    genres: &[String],
    leaning: &Leaning,
    new: bool,
) -> Option<String> {
    if leaning.known < 3 {
        return None;
    }
    let own = kinds::known_for(kinds).iter().copied();
    let own = own.filter(|kind| leaning.watches(*kind));
    let kind = own.max_by(|a, b| {
        let by = |kind: Kind| (!kinds::is_vague(kind), leaning.share_of(kind));
        by(*a).partial_cmp(&by(*b)).unwrap_or(Ordering::Equal)
    });
    // Nearly anything is a drama, and that something is drawn says nothing.
    let telling = genres.iter().filter(|g| *g != "Drama" && *g != "Animation");
    let genre = telling.max_by(|a, b| leaning.to(a).total_cmp(&leaning.to(b)));
    let (what, much) = match (kind, genre) {
        (Some(kind), _) => (kinds::name(kind), leaning.share_of(kind) >= 0.25),
        (None, Some(genre)) if leaning.to(genre) >= 0.15 => (&genre[..], leaning.to(genre) >= 0.5),
        _ => return None,
    };
    let much = match much {
        true => "which you watch a lot",
        false => "which you watch",
    };
    Some(match new {
        true => format!("New: {what}, {much}"),
        false => format!("{what}, {much}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn because(name: &str, strength: f32, tie: Tie) -> Because {
        Because {
            name: name.into(),
            strength,
            tie,
            shared: None,
            kind: None,
        }
    }

    #[test]
    fn no_title_is_named_on_card_after_card_of_a_long_history() {
        let all = [
            because("Dark", 1., Tie::Alike),
            because("1899", 0.7, Tie::Alike),
            because("Severance", 0.3, Tie::Alike),
        ];
        let times = |history: usize| {
            let mut named = Named::of(history);
            let mut times: HashMap<String, usize> = HashMap::new();
            for _ in 0..100 {
                for one in named.choose("", &all).0 {
                    *times.entry(one.name).or_default() += 1;
                }
            }
            times
        };
        // Of three there is nobody else to name.
        assert_eq!(times(3)["Dark"], 100);
        let many = times(30);
        // A few more than that where all of them were named often enough.
        assert!(many["Dark"] <= 27 && many["Severance"] >= 10, "{many:?}");
        // The strongest is named, and with it only what says about as much.
        let (some, speak, _) = Named::of(3).choose("", &all);
        let names: Vec<&str> = some.iter().map(|b| b.name.as_str()).collect();
        assert_eq!((names, speak), (vec!["Dark", "1899"], 2));
        // A likeness comes before all else.
        let all = [
            because("Dark", 1., Tie::Audience),
            because("1899", 0.1, Tie::Alike),
        ];
        let (some, _, tie) = Named::of(3).choose("", &all);
        assert_eq!((some[0].name.as_str(), tie), ("1899", Tie::Alike));
        // Of several names the one that stands on the cards before is left out.
        let card = |names: &[&str]| Choice {
            key: (TitleKind::Movie, 1),
            name: String::new(),
            year: None,
            why: Why {
                names: names.iter().map(|n| (*n).to_owned()).collect(),
                speak: names.len(),
                ..Why::default()
            },
        };
        let mut cards = vec![card(&["Dark"]), card(&["Dark", "1899"]), card(&["Dark"])];
        Named::of(30).trim(&mut cards);
        assert_eq!(
            (&cards[1].why.names[..], cards[1].why.speak),
            (&["1899".to_owned()][..], 1)
        );
        assert_eq!(cards[2].why.names, ["Dark"], "there is no other");
        // Nor is another take on a title like the title.
        let (some, ..) = Named::of(3).choose("1899", &all);
        assert_eq!(some[0].name, "Dark");
    }
}
