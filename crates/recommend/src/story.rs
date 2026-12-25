//! Stories told over several titles. Nobody wants to be sent into the middle
//! of one, to a part they skipped, or to another cut of what they watched.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::Watched;

use crate::index::{Index, Show};
use crate::words::plain_name;

/// Films and series by story, in the order they came out.
/// `tools/recommender/stories.py` writes the file.
struct Stories {
    names: Vec<String>,
    stories: Vec<Vec<Key>>,
    /// Per title: its stories, and its place in each.
    places: HashMap<Key, Vec<(usize, usize)>>,
    /// Per film that is an episode of a series: that one.
    whole: HashMap<Key, Key>,
}

/// How the name of a story begins whose earlier part is needed as well as those
/// of the others: "Avengers: Infinity War" goes on from "Age of Ultron" and
/// from "Civil War". Else any one of the stories a title is of will do.
const NEEDED: &str = "& ";
/// The same of a series that is followed by films that are its episodes, listed
/// a second time.
const WHOLE: &str = "= ";

/// The title a number in one of the written files means: 438631 is a film's,
/// "tv1437" a series'.
pub(crate) fn key(part: &serde_json::Value) -> Option<Key> {
    match part.as_u64() {
        Some(film) => Some((TitleKind::Movie, film)),
        None => {
            let series = part.as_str()?.strip_prefix("tv")?.parse().ok()?;
            Some((TitleKind::Series, series))
        }
    }
}

fn told() -> &'static Stories {
    static STORIES: OnceLock<Stories> = OnceLock::new();
    STORIES.get_or_init(|| {
        let lines: Vec<Vec<serde_json::Value>> =
            serde_json::from_str(include_str!("stories.json")).expect("the stories are valid");
        // A name comes first, for whoever reads the file.
        let name = |line: &Vec<serde_json::Value>| line[0].as_str().unwrap_or_default().to_owned();
        let of = |line: &Vec<serde_json::Value>| line[1..].iter().filter_map(key).collect();
        let names: Vec<String> = lines.iter().map(name).collect();
        let stories: Vec<Vec<Key>> = lines.iter().map(of).collect();
        let mut places: HashMap<Key, Vec<(usize, usize)>> = HashMap::new();
        let mut whole = HashMap::new();
        for (story, parts) in stories.iter().enumerate() {
            if names[story].starts_with(WHOLE) {
                whole.extend(parts[1..].iter().map(|part| (*part, parts[0])));
                continue;
            }
            for (at, title) in parts.iter().enumerate() {
                places.entry(*title).or_default().push((story, at));
            }
        }
        Stories {
            names,
            stories,
            places,
            whole,
        }
    })
}

/// Worlds of stories that go on side by side, each with the place of its
/// titles among all that share it, the first to come out first. The same tool
/// writes the file.
struct Worlds {
    /// The names, as a title may begin with them.
    names: HashMap<String, usize>,
    /// Per title: its world, and whether it is the first of it.
    of: HashMap<Key, (usize, bool)>,
}

fn worlds() -> &'static Worlds {
    static WORLDS: OnceLock<Worlds> = OnceLock::new();
    WORLDS.get_or_init(|| {
        let lines: Vec<Vec<serde_json::Value>> =
            serde_json::from_str(include_str!("worlds.json")).expect("the worlds are valid");
        let mut found = Worlds {
            names: HashMap::new(),
            of: HashMap::new(),
        };
        for (world, line) in lines.iter().enumerate() {
            let name = words(line[0].as_str().unwrap_or_default()).join(" ");
            found.names.insert(name, world);
            for (at, title) in line[1..].iter().filter_map(key).enumerate() {
                found.of.entry(title).or_insert((world, at == 0));
            }
        }
        found
    })
}

/// The world a title belongs to, and whether it begins there. What is newer
/// than the file goes by its name: "Star Wars: …".
fn world(key: Key, name: &str) -> Option<(usize, bool)> {
    let worlds = worlds();
    let by_name = || {
        let (head, _) = name.split_once(": ")?;
        Some((*worlds.names.get(&words(head).join(" "))?, false))
    };
    worlds.of.get(&key).copied().or_else(by_name)
}

/// Whether two titles tell one story, be it told anew: "Creed" goes on from
/// "Rocky" in a story of its own.
pub fn is_shared(a: Key, b: Key) -> bool {
    let told = told();
    let of = |key: Key| told.places.get(&key).into_iter().flatten();
    let name = |(story, _): &(usize, usize)| &told.names[*story];
    of(a).any(|a| of(b).any(|b| name(a) == name(b)))
}

/// The words of a name, lower case and without accents.
fn words(name: &str) -> Vec<String> {
    let cut = |c: char| c.is_whitespace() || matches!(c, '-' | '(' | ')' | '[' | ']' | ':' | '/');
    let some = name.split(cut).map(plain_name);
    some.filter(|w| !w.is_empty()).collect()
}

/// Whether a name is that of another cut of a film, which is listed by the
/// name it is known by as well: "Aliens (Extended)", "Troy: Director's Cut".
pub fn other_cut(name: &str) -> bool {
    const CUTS: [&str; 4] = ["cut", "edition", "extended", "version"];
    let last = |text: &str| words(text).last().cloned().unwrap_or_default();
    let tail = match name.trim_end().ends_with([')', ']']) {
        true => name.rsplit(['(', '[']).next().unwrap_or_default(),
        false => name.rsplit([':', '–', '-']).next().unwrap_or_default(),
    };
    // "Final Cut" alone is a film of its own.
    tail.len() < name.len() && CUTS.contains(&last(tail).as_str())
}

fn number(word: &str) -> Option<u32> {
    const ROMAN: [&str; 9] = ["ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x"];
    const SAID: [&str; 9] = [
        "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    let listed = |list: &[&str]| list.iter().position(|r| *r == word).map(|i| i as u32 + 2);
    listed(&ROMAN).or_else(|| listed(&SAID)).or_else(|| {
        let n = word.parse().ok()?;
        (2..=12).contains(&n).then_some(n)
    })
}

/// A name taken apart: what the parts of a story have in common, and which
/// part it is, where the name says so. "Dune: Part Two" is the second "dune".
fn taken_apart(name: &str) -> (String, Option<u32>) {
    const PARTS: [&str; 5] = ["part", "chapter", "vol", "volume", "episode"];
    let head = name.split([':', '–', '—']).next().unwrap_or(name);
    let head = head.split(" - ").next().unwrap_or(head);
    let numbered = |pair: &[String]| match PARTS.contains(&pair[0].as_str()) {
        true => number(&pair[1]),
        false => None,
    };
    let mut part = words(name).windows(2).find_map(numbered);
    let mut stem = words(head);
    if stem.len() > 1 && matches!(stem[0].as_str(), "the" | "a" | "an") {
        stem.remove(0);
    }
    if let Some(at) = stem.windows(2).position(|pair| numbered(pair).is_some())
        && at > 0
    {
        stem.truncate(at);
    }
    // "Toy Story 3", but not "District 9".
    let last = stem.last().and_then(|w| number(w)).filter(|n| *n <= 4);
    if stem.len() > 1 && last.is_some() {
        part = part.or(last);
        stem.pop();
    }
    (stem.concat(), part)
}

/// How a name begins, to compare it with many others.
#[derive(Clone, Debug, Default)]
pub struct Start {
    word: Option<String>,
    head: String,
}

impl Start {
    pub fn of(name: &str) -> Self {
        Self {
            word: first_word(name),
            head: words(name.split(": ").next().unwrap_or_default()).join(" "),
        }
    }

    /// Whether two names begin the same in a way that tells something, as
    /// "Batman Begins" and "Batman: Mask of the Phantasm" do, or "Star Trek"
    /// and "Star Trek: Picard". It bears a likeness out, and is none by
    /// itself.
    pub fn same(&self, other: &Self) -> bool {
        self.word.is_some() && self.word == other.word
            || !self.head.is_empty() && self.head == other.head
    }
}

/// A name taken apart, to compare it with many others.
#[derive(Clone, Debug)]
pub struct Named {
    words: Vec<String>,
    line: String,
    /// Whether it says anything of a name that begins with it: "Life" says
    /// nothing of "Life on Mars".
    telling: bool,
}

impl Named {
    pub fn of(name: &str) -> Self {
        let words = words(name);
        Self {
            telling: words.iter().map(|w| w.chars().count()).sum::<usize>() >= 7,
            line: line(name),
            words,
        }
    }

    /// Whether two names are of one line: the same but for a number, or the
    /// one followed by more, as "Hellsing" by "Hellsing Ultimate".
    pub fn same_line(&self, other: &Self) -> bool {
        let begins =
            |short: &Self, long: &Self| short.telling && long.words.starts_with(&short.words);
        !self.line.is_empty() && self.line == other.line
            || begins(self, other)
            || begins(other, self)
    }
}

/// Whom or what so much is made about that any name with it is of one world,
/// wherever it stands in the name.
const BRANDS: [&str; 62] = [
    "asterix",
    "avengers",
    "bakugan",
    "barbie",
    "batman",
    "ben 10",
    "beyblade",
    "bugs bunny",
    "care bears",
    "charlie brown",
    "chipmunks",
    "daffy duck",
    "digimon",
    "doraemon",
    "dragon ball",
    "garfield",
    "ghostbusters",
    "godzilla",
    "gundam",
    "hercule poirot",
    "hot wheels",
    "jurassic",
    "justice league",
    "kamen rider",
    "king kong",
    "kung fu panda",
    "lego",
    "looney tunes",
    "lupin",
    "madagascar",
    "mickey",
    "monster high",
    "my little pony",
    "ninja turtles",
    "one piece",
    "pikachu",
    "pink panther",
    "pokemon",
    "popeye",
    "power rangers",
    "precure",
    "pretty cure",
    "ranma",
    "scooby",
    "scooby-doo",
    "sesame street",
    "shaun the sheep",
    "smurfs",
    "snoopy",
    "sonic",
    "spider-man",
    "star trek",
    "star wars",
    "strawberry shortcake",
    "superman",
    "tiny toon",
    "tom and jerry",
    "transformers",
    "ultraman",
    "winnie the pooh",
    "x-men",
    "yu-gi-oh",
];

/// What a title shares with others that are told of one world, or made as one
/// programme for several countries.
pub struct World {
    key: Key,
    /// Its place among [`BRANDS`].
    brand: Option<usize>,
    head: String,
    /// The word it begins with, if that is not one of many titles.
    first: Option<String>,
    /// Two words in a row that tell something, as one.
    pairs: Vec<String>,
}

impl World {
    pub fn of(key: Key, name: &str) -> Self {
        const SMALL: [&str; 12] = [
            "the", "a", "an", "of", "and", "in", "to", "on", "for", "at", "with", "my",
        ];
        const COMMON: [&str; 8] = [
            "american", "british", "little", "secret", "modern", "strange", "midnight", "beyond",
        ];
        let telling = |pair: &&[String]| {
            let small = |w: &String| SMALL.contains(&w.as_str());
            !pair.iter().any(small) && pair.iter().map(String::len).sum::<usize>() >= 7
        };
        let words = words(name);
        // Hundreds of names are asked for theirs for every Home.
        static SPELLED: OnceLock<Vec<String>> = OnceLock::new();
        let spelled = SPELLED.get_or_init(|| {
            let spell = |brand: &&str| format!(" {} ", self::words(brand).join(" "));
            BRANDS.iter().map(spell).collect()
        });
        let whole = format!(" {} ", words.join(" "));
        let brand = spelled.iter().position(|brand| whole.contains(&brand[..]));
        let start = Start::of(name);
        let rare = |w: &String| w.len() >= 6 && !COMMON.contains(&w.as_str());
        Self {
            key,
            brand,
            head: start.head,
            first: start.word.filter(rare),
            pairs: (words.windows(2).filter(telling))
                .map(|pair| pair.join(" "))
                .collect(),
        }
    }

    /// Whether two titles likely share it: they begin the same, as "Stargate
    /// SG-1" and "Stargate Atlantis" do, or have two words in a row in
    /// common, as "RuPaul's Drag Race" and "Drag Race España". For keeping
    /// them apart that is enough, and no more than that.
    pub fn is_shared(&self, other: &Self) -> bool {
        self.head == other.head
            || self.brand.is_some() && self.brand == other.brand
            || self.first.is_some() && self.first == other.first
            || self.pairs.iter().any(|pair| other.pairs.contains(pair))
            || is_shared(self.key, other.key)
    }
}

/// The word a name begins with, if it tells anything.
fn first_word(name: &str) -> Option<String> {
    let articles = ["the", "a", "an"];
    let mut all = words(name).into_iter();
    all.find(|w| !articles.contains(&w.as_str()))
        .filter(|w| w.chars().count() >= 5)
}

/// What a title and others of its line go by: "Planet Earth II" and "Planet
/// Earth" are of one line.
pub fn line(name: &str) -> String {
    taken_apart(name).0
}

/// What to do about a title that is part of a story.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// It can be watched next.
    Now,
    /// Something comes first: this title, where it is known.
    After(Option<Key>),
}

/// How far a viewer is in the stories they began.
pub struct Progress<'a> {
    /// Series there are, by which a film can be told to go on from one.
    pub(crate) index: Option<&'a Index>,
    seen: HashSet<Key>,
    /// Lines of the films, and of the series, that were seen.
    lines: HashSet<(TitleKind, String)>,
    /// The names of the series, letters only.
    names: HashSet<String>,
    /// By their names, series there are and when they began, for whoever has
    /// no index.
    shows: HashMap<String, (Key, i32)>,
    /// Worlds something was seen of.
    worlds: HashSet<usize>,
}

impl<'a> Progress<'a> {
    pub fn of(history: &[Watched], index: Option<&'a Index>) -> Self {
        // What was suggested and turned down unseen was not begun.
        let seen = || {
            history
                .iter()
                .filter(|t| t.told() && !t.dismissed || t.seen())
        };
        Self {
            index,
            seen: seen().map(|t| t.key).collect(),
            lines: seen().map(|t| (t.key.0, line(&t.name))).collect(),
            names: (seen().filter(|t| t.key.0 == TitleKind::Series))
                .map(|t| words(&t.name).concat())
                .collect(),
            shows: HashMap::new(),
            worlds: seen()
                .filter_map(|t| Some(world(t.key, &t.name)?.0))
                .collect(),
        }
    }

    /// Whether a title is from a world of stories the viewer knows nothing of,
    /// and does not begin it. "Andor" can be watched by itself, and is found
    /// by who looks for its like; but nobody is told that there is something
    /// new of "Star Wars" who never saw any.
    pub fn is_foreign(&self, key: Key, name: &str) -> bool {
        world(key, name).is_some_and(|(world, first)| !first && !self.worlds.contains(&world))
    }

    /// Whether a series is one the viewer watched, listed a second time: a
    /// contest or a documentary series that goes by the name of one is that
    /// one, as shown elsewhere or begun again. A story told by an old name is
    /// told anew.
    pub(crate) fn is_seen_anew(&self, index: &Index, at: usize) -> bool {
        let show = index.show(at);
        let told = matches!(show.form.as_str(), "Scripted" | "Animation");
        let same = || index.named(&show.name, None).into_iter();
        let seen = |i: usize| index.show(i).key().is_some_and(|k| self.seen.contains(&k));
        !told && same().any(|i| i != at && seen(i))
    }

    /// The same for whoever has no index, by the genres a list gives; and
    /// whether a film is an episode of a series that was watched.
    pub(crate) fn is_shown_again(&self, key: Key, name: &str, genres: &[String]) -> bool {
        let whole = told().whole.get(&key);
        if whole.is_some_and(|whole| self.seen.contains(whole)) {
            return true;
        }
        let form = |g: &String| matches!(g.as_str(), "Reality" | "Documentary");
        let told = !genres.is_empty() && !genres.iter().any(form);
        let name = words(name).concat();
        key.0 == TitleKind::Series
            && !told
            && !self.seen.contains(&key)
            && self.names.contains(&name)
    }

    /// Tell what films go on from by series of these names and years.
    pub(crate) fn know<'n>(&mut self, series: impl Iterator<Item = (Key, &'n str, i32)>) {
        let named = series.map(|(key, name, year)| (words(name).concat(), (key, year)));
        self.shows = named
            .filter(|(name, _)| name.chars().count() >= 4)
            .collect();
    }

    /// Whether a title is the next part of its story for this viewer, as far
    /// as its story is known. One that is part of several has its turn once
    /// any of them leads to it.
    fn turn(&self, key: Key) -> Option<Turn> {
        let told = told();
        let places = told.places.get(&key)?;
        let is_needed = |story: usize| told.names[story].starts_with(NEEDED);
        // What it needs whatever else was seen.
        for (story, at) in places.iter().filter(|(s, at)| *at > 0 && is_needed(*s)) {
            let before = told.stories[*story][at - 1];
            if !self.seen.contains(&before) {
                return Some(match self.turn(before) {
                    Some(Turn::After(Some(first))) => Turn::After(Some(first)),
                    _ => Turn::After(Some(before)),
                });
            }
        }
        let later = places.iter().filter(|(s, at)| *at > 0 && !is_needed(*s));
        let mut later: Vec<&(usize, usize)> = later.collect();
        later.sort_by_key(|(story, _)| told.stories[*story].len());
        let mut first = None;
        for (story, at) in later {
            let parts = &told.stories[*story][..*at];
            let seen = |key: &Key| self.seen.contains(key);
            let next = parts.iter().rposition(seen).map_or(0, |last| last + 1);
            if next == *at {
                return Some(Turn::Now);
            }
            first.get_or_insert(parts[next]);
        }
        let Some(first) = first else {
            return Some(Turn::Now);
        };
        // What comes first may itself go on from something.
        Some(match self.turn(first) {
            Some(Turn::After(Some(before))) => Turn::After(Some(before)),
            _ => Turn::After(Some(first)),
        })
    }

    /// The part right before a title that the viewer watched, if it is what
    /// comes next: of the stories it is a later part of.
    pub(crate) fn goes_on_from(&self, key: Key) -> Option<Key> {
        let told = told();
        let places = told.places.get(&key)?.iter();
        let before = places.filter(|(_, at)| *at > 0);
        let mut before = before.map(|(story, at)| told.stories[*story][at - 1]);
        before.find(|part| self.seen.contains(part))
    }

    /// The parts that come right after what was watched, and are not yet.
    pub(crate) fn next_parts(&self) -> impl Iterator<Item = Key> {
        let told = told();
        let places = self.seen.iter().filter_map(|key| told.places.get(key));
        let after = places
            .flatten()
            .filter_map(|(story, at)| told.stories[*story].get(at + 1));
        after.copied().filter(|key| !self.seen.contains(key))
    }

    /// Whether a title can be watched next, as far as its number and its name
    /// tell. The catalog knows more of series: see [`Self::series`].
    pub fn next(&self, key: Key, name: &str, year: Option<i32>) -> Turn {
        match (key.0, self.index) {
            (TitleKind::Movie, _) => self.film(key.1, name, year),
            (TitleKind::Series, None) => self.turn(key).unwrap_or(Turn::Now),
            (TitleKind::Series, Some(index)) => index
                .find(key)
                .map_or(Turn::Now, |at| self.series(index, at)),
        }
    }

    /// Whether a film can be watched next. One nobody wrote down goes by its
    /// name: by its number, or by that of a series before its colon.
    pub fn film(&self, id: u64, name: &str, year: Option<i32>) -> Turn {
        if let Some(turn) = self.turn((TitleKind::Movie, id)) {
            return turn;
        }
        let (line, part) = taken_apart(name);
        let begun = |kind| self.lines.contains(&(kind, line.clone()));
        if part.is_some() && !begun(TitleKind::Movie) {
            return Turn::After(None);
        }
        match self.series_before(name, year) {
            Some(series) if !begun(TitleKind::Series) => Turn::After(Some(series)),
            _ => Turn::Now,
        }
    }

    /// The series a film goes on from by its name, as "Peaky Blinders: The
    /// Immortal Man" does, while that ran or not long after.
    fn series_before(&self, name: &str, year: Option<i32>) -> Option<Key> {
        /// After so many years it is likely another take on it.
        const YEARS: i32 = 7;
        let year = year?;
        let year_of = |day: &Option<String>| day.as_ref()?.get(..4)?.parse::<i32>().ok();
        // All of the name that can be that of a series: what stands before a
        // colon, and without "The Movie" at its end. A name of five words or
        // more is no chance, as "Once Upon a Time" is: "Demon Slayer: Kimetsu no Yaiba Infinity Castle".
        const LONG: usize = 5;
        let ends = |head: &[String]| {
            let more = |w: &String| ["movie", "film", "the"].contains(&&w[..]);
            head.len() - head.iter().rev().take_while(|w| more(w)).count()
        };
        // There are thousands of names to look at, and few are like that.
        let film = |c: &str| c.ends_with("ovie") || c.ends_with("ilm");
        if !name.contains(':') && !film(name) && name.split_whitespace().count() <= LONG {
            return None;
        }
        let all = words(name);
        let colons = name
            .match_indices(':')
            .map(|(at, _)| words(&name[..at]).len());
        let mut lengths: Vec<usize> = colons.chain([all.len()]).map(|n| ends(&all[..n])).collect();
        lengths.extend(LONG..all.len());
        let heads = lengths.into_iter().filter(|n| (1..all.len()).contains(n));
        let heads = heads.map(|n| (n, all[..n].concat()));
        let Some(index) = self.index else {
            // When it ended is not known then. "South Park" goes on for ever,
            // and one word can be the name of anything.
            let same = heads.filter_map(|(n, head)| Some((self.shows.get(&head)?, n)));
            let mut found = same.filter(|((_, first), words)| {
                *first < year && (*words > 1 || year <= first + 2 * YEARS)
            });
            return found.next().map(|((key, _), _)| *key);
        };
        let same = heads.flat_map(|(_, head)| index.of_name(&head));
        let found = same.map(|at| index.show(at)).filter(|show| {
            let first = year_of(&show.premiered);
            let last = year_of(&show.ended).or(first.map(|_| year));
            first.is_some_and(|first| first < year)
                && last.is_some_and(|last| year <= last + YEARS)
                && show.fame >= 80
        });
        found.max_by_key(|show| show.fame)?.key()
    }

    /// Whether a series is a few minutes told beside another one, as "The
    /// Expanse: One Ship" is, and no series to begin.
    pub fn is_extra(index: &Index, at: usize) -> bool {
        let show = index.show(at);
        let Some((head, _)) = show.name.split_once(": ") else {
            return false;
        };
        let long = |other: &Show| other.runtime.is_some_and(|m| m >= 20);
        let short = show.runtime.is_some_and(|m| m <= 12);
        let head = words(head).concat();
        short
            && index
                .named(&head, None)
                .iter()
                .any(|i| long(index.show(*i)))
    }

    /// What to watch before a series of the index, if anything: a sequel or a return goes on from
    /// one that came before it by the same name with some of the same people.
    /// Others only share a world, and can be watched by themselves: one that
    /// began while the first still ran stands beside it, as the many "Law &
    /// Order" do, and a competition or a documentary tells no story.
    pub fn series(&self, index: &Index, at: usize) -> Turn {
        let show = index.show(at);
        if let Some(turn) = show.key().and_then(|key| self.turn(key)) {
            return turn;
        }
        let line = line(&show.name);
        if self.lines.contains(&(TitleKind::Series, line.clone())) {
            return Turn::Now;
        }
        let told = |show: &Show| matches!(show.form.as_str(), "Scripted" | "Animation");
        if !told(show) {
            return Turn::Now;
        }
        let before = |other: &Show| {
            let known = words(&other.name).concat();
            known.strip_prefix("the").unwrap_or(&known) == line
                && told(other)
                && other.ended < show.premiered
                && other.ended.is_some()
        };
        let together = |other: &Show| {
            let both = |a: &[String], b: &[String]| a.iter().any(|x| b.contains(x));
            // Those who made the first often make another country's of it too.
            let same = other.name == show.name;
            both(&show.cast, &other.cast) || !same && both(&show.creators, &other.creators)
        };
        let names = [line.clone(), format!("the{line}")];
        let found = names.iter().flat_map(|name| index.named(name, None));
        let first = found
            .filter(|i| *i != at && before(index.show(*i)) && together(index.show(*i)))
            .min_by(|a, b| index.show(*a).premiered.cmp(&index.show(*b).premiered));
        let Some(first) = first.and_then(|i| index.show(i).key()) else {
            return Turn::Now;
        };
        match self.seen.contains(&first) {
            true => Turn::Now,
            false => Turn::After(Some(first)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same_start(a: &str, b: &str) -> bool {
        Start::of(a).same(&Start::of(b))
    }
    use crate::IndexAbout;

    fn film(id: u64) -> Key {
        (TitleKind::Movie, id)
    }

    fn seen(key: Key, name: &str) -> Watched {
        let mut title = Watched::new(key, name, None);
        title.finished = true;
        title.episodes = 5;
        title
    }

    #[test]
    fn names_say_what_they_belong_to() {
        for (name, line, part) in [
            ("Dune: Part Two", "dune", Some(2)),
            ("Rebel Moon – Part Two: The Scargiver", "rebelmoon", Some(2)),
            ("Toy Story 3", "toystory", Some(3)),
            ("The Godfather Part II", "godfather", Some(2)),
            ("John Wick: Chapter 4", "johnwick", Some(4)),
            ("Planet Earth II", "planetearth", Some(2)),
            ("The Blue Planet", "blueplanet", None),
            ("Star Wars: Visions", "starwars", None),
            ("District 9", "district9", None),
            ("Apollo 13", "apollo13", None),
            ("X", "x", None),
            ("The 100", "100", None),
        ] {
            assert_eq!(taken_apart(name), (line.to_owned(), part), "{name}");
        }
        for name in [
            "The Lord of the Rings: The Two Towers (Extended)",
            "Aliens (Special Edition)",
            "Kingdom of Heaven: Director's Cut",
        ] {
            assert!(other_cut(name), "{name}");
        }
        for name in ["Final Cut", "The Cut", "Uncut Gems", "Rebel Moon"] {
            assert!(!other_cut(name), "{name}");
        }
    }

    #[test]
    fn a_name_in_common_is_a_telling_one() {
        assert!(same_start("Batman Begins", "Batman: Mask of the Phantasm"));
        assert!(same_start("The Avengers", "Avengers: Endgame"));
        assert!(!same_start(
            "The Man Who Knew Too Much",
            "The Man from Earth"
        ));
        assert!(!same_start("Dark", "Dark Matter") && !same_start("", ""));
    }

    #[test]
    fn a_story_is_told_from_its_beginning() {
        let (first, second, third) = (120, 121, 122);
        let turn = |history: &[Watched], id| Progress::of(history, None).film(id, "", None);
        assert_eq!(turn(&[], first), Turn::Now);
        assert_eq!(turn(&[], third), Turn::After(Some(film(first))));
        let one = [seen(
            film(first),
            "The Lord of the Rings: The Fellowship of the Ring",
        )];
        assert_eq!(turn(&one, second), Turn::Now);
        assert_eq!(turn(&one, third), Turn::After(Some(film(second))));
        // Whoever skipped a part goes on from where they are.
        let two = [seen(film(second), "The Lord of the Rings: The Two Towers")];
        assert_eq!(turn(&two, third), Turn::Now);
        // The Empire Strikes Back does not say what it follows.
        assert_eq!(turn(&[], 1891), Turn::After(Some(film(11))));
        // Apes begins with the film that starts it anew, not a later one.
        assert_eq!(turn(&[], 119450), Turn::After(Some(film(61791))));
        // Split goes on from Unbreakable, and Glass from Split.
        assert_eq!(turn(&[], 450465), Turn::After(Some(film(9741))));
        // Suggested and turned down is not begun.
        let mut no = Watched::new(film(first), "", None);
        no.dismissed = true;
        assert_eq!(turn(&[no], second), Turn::After(Some(film(first))));
    }

    #[test]
    fn a_film_the_list_lacks_goes_by_its_name() {
        let turn =
            |history: &[Watched]| Progress::of(history, None).film(999_999_999, "Moonfall 2", None);
        assert_eq!(turn(&[]), Turn::After(None));
        assert_eq!(turn(&[seen(film(1), "Moonfall")]), Turn::Now);
    }

    #[test]
    fn a_film_goes_on_from_its_series() {
        let firefly = (TitleKind::Series, 1437);
        let serenity =
            |history: &[Watched]| Progress::of(history, None).film(16320, "Serenity", Some(2005));
        assert_eq!(serenity(&[]), Turn::After(Some(firefly)));
        assert_eq!(serenity(&[seen(firefly, "Firefly")]), Turn::Now);
        // Nobody wrote this one down.
        let show = Show {
            tmdb: Some(7),
            name: "Moonfall".into(),
            premiered: Some("2013-09-12".into()),
            ended: Some("2022-04-03".into()),
            fame: 99,
            ..Show::default()
        };
        let packed = Index::pack(IndexAbout::default(), &[show], &[Vec::new()]).unwrap();
        let index = Index::read(&packed).unwrap();
        let film = |history: &[Watched], name: &str, year| {
            Progress::of(history, Some(&index)).film(999_999_999, name, Some(year))
        };
        let series = (TitleKind::Series, 7);
        let after = Turn::After(Some(series));
        assert_eq!(film(&[], "Moonfall: The Last Night", 2026), after);
        let begun = [seen(series, "Moonfall")];
        assert_eq!(film(&begun, "Moonfall: The Last Night", 2026), Turn::Now);
        assert_eq!(film(&[], "Moonfall The Movie: Eclipse", 2026), after);
        // A long name needs no colon after it.
        let long = "The Slow Fall of the Moon";
        let mut known = Progress::of(&[], None);
        known.know([(series, long, 2013)].into_iter());
        let film = |known: &Progress, name: &str, year| known.film(999_999_999, name, Some(year));
        assert_eq!(
            film(&known, &format!("{long} Infinity Castle"), 2045),
            after
        );
        assert_eq!(film(&known, "The Slow Fall", 2020), Turn::Now);
        known.know([(series, "Once Upon a Time", 2011)].into_iter());
        let other = "Once Upon a Time... in Hollywood";
        assert_eq!(film(&known, other, 2019), Turn::Now);
        let film = |history: &[Watched], name: &str, year| {
            film(&Progress::of(history, Some(&index)), name, year)
        };
        // Another take on it, and one that only shares a word.
        assert_eq!(film(&[], "Moonfall: Reborn", 2040), Turn::Now);
        assert_eq!(film(&[], "Moonfall", 2026), Turn::Now);
    }

    #[test]
    fn titles_of_one_world_are_told_by_their_names() {
        let shared = |a: &str, b: &str| {
            let of = |id, name| World::of((TitleKind::Series, id), name);
            of(900_000_001, a).is_shared(&of(900_000_002, b))
        };
        assert!(shared("RuPaul's Drag Race", "Drag Race España"));
        assert!(shared("Stargate SG-1", "Stargate Atlantis"));
        assert!(shared("Star Trek", "Star Trek: Picard"));
        assert!(shared(
            "The Real Housewives of Miami",
            "The Real Housewives of Dubai"
        ));
        assert!(!shared("American Gods", "American Crime"));
        assert!(!shared(
            "The Man in the High Castle",
            "The Man in the Iron Mask"
        ));
        assert!(!shared("Dark", "Dark Matter"));
    }

    #[test]
    fn a_few_minutes_beside_a_series_are_none() {
        let show = |id, name: &str, runtime| Show {
            tmdb: Some(id),
            name: name.into(),
            runtime: Some(runtime),
            ..Show::default()
        };
        let shows = [
            show(1, "Moonfall", 45),
            show(2, "Moonfall: One Ship", 6),
            show(3, "Moonfall: Academy", 45),
            show(4, "Adventures: One Ship", 6),
        ];
        let packed = Index::pack(IndexAbout::default(), &shows, &vec![Vec::new(); 4]).unwrap();
        let index = Index::read(&packed).unwrap();
        let extra: Vec<_> = (0..4).map(|at| Progress::is_extra(&index, at)).collect();
        assert_eq!(extra, [false, true, false, false]);
    }

    #[test]
    fn a_series_goes_on_from_one_with_the_same_people() {
        let show = |id, name: &str, day: &str, end: &str, cast: &str| Show {
            tmdb: Some(id),
            name: name.into(),
            premiered: Some(day.into()),
            ended: (!end.is_empty()).then(|| end.into()),
            cast: vec![cast.into()],
            form: "Scripted".into(),
            ..Show::default()
        };
        let shows = [
            show(1, "Farscape", "1999-03-19", "2003-03-21", "Ben Browder"),
            show(2, "Farscape: Wars", "2004-10-17", "", "Ben Browder"),
            show(3, "NCIS", "2003-09-23", "", "Mark Harmon"),
            show(4, "NCIS: Origins", "2024-10-14", "", "Mark Harmon"),
            show(5, "Scrubs", "2001-10-02", "2010-03-17", "Zach Braff"),
            show(6, "Scrubs", "2026-02-25", "", "Zach Braff"),
        ];
        let packed = Index::pack(IndexAbout::default(), &shows, &vec![Vec::new(); 6]).unwrap();
        let index = Index::read(&packed).unwrap();
        let new = Progress::of(&[], None);
        let before: Vec<_> = (0..6).map(|at| new.series(&index, at)).collect();
        let after = |id| Turn::After(Some((TitleKind::Series, id)));
        let now = Turn::Now;
        assert_eq!(before, [now, after(1), now, now, now, after(5)]);
        let begun = Progress::of(&[seen((TitleKind::Series, 1), "Farscape")], None);
        assert_eq!(begun.series(&index, 1), Turn::Now);
    }

    #[test]
    fn a_contest_shown_elsewhere_is_the_one_seen() {
        let show = |id, name: &str, form: &str| Show {
            tmdb: Some(id),
            name: name.into(),
            form: form.into(),
            ..Show::default()
        };
        let shows = [
            show(1, "The Great Bake", "Reality"),
            show(2, "The Great Bake", "Reality"),
            show(3, "Battle Star", "Scripted"),
            show(4, "Battle Star", "Scripted"),
        ];
        let packed = Index::pack(IndexAbout::default(), &shows, &vec![Vec::new(); 4]).unwrap();
        let index = Index::read(&packed).unwrap();
        let had = [
            seen((TitleKind::Series, 1), "The Great Bake"),
            seen((TitleKind::Series, 3), "Battle Star"),
        ];
        let begun = Progress::of(&had, Some(&index));
        // A story told by an old name is told anew.
        let again: Vec<_> = (0..4).map(|at| begun.is_seen_anew(&index, at)).collect();
        assert_eq!(again, [false, true, false, false]);
        // The same by a list, which may not say what it is.
        let (contest, drama) = (["Reality".to_owned()], ["Drama".to_owned()]);
        let other = (TitleKind::Series, 5);
        assert!(begun.is_shown_again(other, "The Great Bake", &contest));
        assert!(begun.is_shown_again(other, "The Great Bake", &[]));
        assert!(!begun.is_shown_again(other, "Battle Star", &drama));
        assert!(!begun.is_shown_again((TitleKind::Series, 1), "The Great Bake", &[]));
        assert!(!begun.is_shown_again((TitleKind::Movie, 5), "The Great Bake", &[]));
    }

    #[test]
    fn some_parts_need_two_others() {
        let (ultron, winter, civil_war) = (film(99_861), film(100_402), film(271_110));
        let next = |some: &[Key]| {
            let had: Vec<Watched> = some.iter().map(|key| seen(*key, "Seen")).collect();
            Progress::of(&had, None).next(civil_war, "Captain America: Civil War", Some(2016))
        };
        assert_eq!(next(&[ultron, winter]), Turn::Now);
        // The Winter Soldier alone sends them to what the other goes on from.
        assert_eq!(next(&[winter]), Turn::After(Some(film(24_428))));
        assert_eq!(next(&[film(24_428), winter]), Turn::After(Some(ultron)));
    }

    #[test]
    fn a_number_in_the_name_of_what_stands_by_itself_is_no_part() {
        let none = Progress::of(&[], None);
        // The Fantastic 4: First Steps, Juror #2 and Mean Girls 2.
        assert_eq!(
            none.film(617_126, "The Fantastic 4: First Steps", Some(2025)),
            Turn::Now
        );
        assert_eq!(none.film(1_106_739, "Juror #2", Some(2024)), Turn::Now);
        assert_eq!(
            none.film(51_481, "Mean Girls 2", Some(2011)),
            Turn::After(Some(film(10_625)))
        );
    }

    #[test]
    fn nobody_is_told_what_is_new_in_a_world_they_know_nothing_of() {
        let (star_wars, clones, andor) = (
            (TitleKind::Movie, 11),
            (TitleKind::Series, 4194),
            (TitleKind::Series, 83867),
        );
        let new = Progress::of(&[], None);
        assert!(new.is_foreign(andor, "Andor") && new.is_foreign(clones, "The Clone Wars"));
        assert!(!new.is_foreign(star_wars, "Star Wars"), "it begins there");
        assert!(!new.is_foreign((TitleKind::Series, 1396), "Breaking Bad"));
        // What came out since is known only by its name.
        let later = (TitleKind::Series, 999_999_999);
        assert!(new.is_foreign(later, "Star Wars: Something New"));
        let had = [seen(star_wars, "Star Wars")];
        let begun = Progress::of(&had, None);
        assert!(!begun.is_foreign(andor, "Andor"));
        assert!(!begun.is_foreign(later, "Star Wars: Something New"));
    }
}
