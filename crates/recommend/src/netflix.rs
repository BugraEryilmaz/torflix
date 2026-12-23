//! What someone watched on Netflix, from the list its account page lets one
//! download (Title, Date), or from the fuller one in a copy of one's data.
//! Rows are single viewings. They name an episode by its series, season and
//! name in the language of the profile, and say nothing else of the title.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Result, bail};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::date_ms;

use crate::import::{Named, moment};

/// What the two columns are called, by the languages seen.
const TITLE: &[&str] = &["title", "titel", "titre", "título", "titolo", "título"];
const DATE: &[&str] = &["date", "datum", "fecha", "data", "start time"];
/// What a season is called.
const SEASON: &[&str] = &[
    "season",
    "series",
    "staffel",
    "saison",
    "temporada",
    "stagione",
    "sezon",
    "seizoen",
    "säsong",
    "sæson",
    "sesong",
    "kausi",
    "évad",
    "série",
    "řada",
    "seria",
    "сезон",
    "σεζόν",
    "part",
    "parte",
    "partie",
    "teil",
    "deel",
    "del",
    "kısım",
    "część",
    "volume",
    "volumen",
    "volym",
    "book",
    "buch",
    "livre",
    "libro",
    "collection",
];
/// A series of one season is called one of these instead.
const SHORT: &[&str] = &[
    "limited series",
    "miniseries",
    "mini-series",
    "miniserie",
    "mini-serie",
    "mini-série",
    "minissérie",
    "série limitée",
    "serie limitada",
    "mini dizi",
];
/// Watched for less, an episode was not watched. Only the fuller list says.
const LEAST_SECONDS: i64 = 5 * 60;

/// The columns of a file, if it is such a list.
pub(crate) struct Columns {
    title: usize,
    date: usize,
    who: Option<usize>,
    duration: Option<usize>,
    extra: Option<usize>,
}

impl Columns {
    pub(crate) fn of(header: &csv::StringRecord) -> Option<Self> {
        let names: Vec<String> = header.iter().map(|h| h.trim().to_lowercase()).collect();
        let any = |of: &[&str]| names.iter().position(|n| of.contains(&n.as_str()));
        let one = |name| names.iter().position(|n| n == name);
        let columns = Self {
            title: any(TITLE)?,
            date: any(DATE)?,
            who: one("profile name"),
            duration: one("duration"),
            extra: one("supplemental video type"),
        };
        (names.len() == 2 || columns.who.is_some() && columns.duration.is_some()).then_some(columns)
    }
}

/// What the rows come to.
#[derive(Default)]
pub(crate) struct Watching {
    /// By name, and when last.
    pub films: Vec<(Named, i64)>,
    /// By name: how many episodes, and when last.
    pub series: Vec<(Named, u32, i64)>,
    /// What looks like a film and may be an episode of a series instead.
    pub guesses: HashMap<Named, Named>,
    pub skipped: usize,
}

/// "31.12.2023" as three numbers, and whether the year comes first.
fn numbers(text: &str) -> Option<([i32; 3], bool)> {
    let parts: Vec<&str> = text.trim().split(['/', '.', '-']).map(str::trim).collect();
    let [a, b, c] = parts[..] else { return None };
    let year = |n: i32| if n < 100 { 2000 + n } else { n };
    let read = |t: &str| t.parse::<i32>().ok().filter(|n| *n > 0);
    let (first, a, b, c) = (a.len() == 4, read(a)?, read(b)?, read(c)?);
    Some(match first {
        true => ([b, c, a], true),
        false => ([a, b, year(c)], false),
    })
}

/// Reads the dates of a file. Which comes first, the day or the month, is
/// told by all of them together: a list has the latest first, too.
fn dates(texts: &[&str]) -> Vec<Option<i64>> {
    let read: Vec<_> = texts.iter().map(|t| numbers(t)).collect();
    let at = |[a, b, year]: [i32; 3], day_first: bool| {
        let (month, day) = if day_first { (b, a) } else { (a, b) };
        date_ms(&format!("{year:04}-{month:02}-{day:02}"))
    };
    let some: Vec<[i32; 3]> = read
        .iter()
        .flatten()
        .filter(|r| !r.1)
        .map(|r| r.0)
        .collect();
    let score = |day_first: bool| {
        let all: Vec<Option<i64>> = some.iter().map(|r| at(*r, day_first)).collect();
        let bad = all.iter().filter(|a| a.is_none()).count();
        let known: Vec<i64> = all.into_iter().flatten().collect();
        let rising = known.windows(2).filter(|w| w[0] < w[1]).count();
        (bad, rising)
    };
    // Where both read as well, a dot is not used in America.
    let dotted = texts.iter().any(|t| t.contains('.'));
    let day_first = match score(true).cmp(&score(false)) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => dotted,
    };
    texts
        .iter()
        .zip(read)
        .map(|(text, read)| match read {
            Some((numbers, true)) => at(numbers, false),
            Some((numbers, false)) => at(numbers, day_first),
            None => moment(text),
        })
        .collect()
}

/// Whether a part of a title says which season it is.
fn is_season(part: &str) -> bool {
    let part = part.trim().to_lowercase();
    if SHORT.contains(&part.as_str()) {
        return true;
    }
    let words: Vec<&str> = part.split_whitespace().collect();
    let numbered = words
        .iter()
        .any(|w| w.trim_matches('.').parse::<u32>().is_ok());
    // Written without spaces in some languages.
    let joined = ["シーズン", "시즌", "第"].iter().any(|w| part.contains(w))
        && part.chars().any(|c| c.is_ascii_digit());
    joined || numbered && words.len() <= 3 && words.iter().any(|w| SEASON.contains(w))
}

fn named(kind: TitleKind, name: &str) -> Named {
    Named {
        kind,
        name: name.trim().to_owned(),
        year: None,
        tmdb: None,
        imdb: None,
    }
}

fn seconds(text: &str) -> Option<i64> {
    text.split(':').try_fold(0, |sum, part| {
        Some(sum * 60 + part.trim().parse::<i64>().ok()?)
    })
}

pub(crate) fn read(columns: &Columns, rows: &[csv::StringRecord]) -> Result<Watching> {
    let get = |row: &csv::StringRecord, at: Option<usize>| -> String {
        at.and_then(|i| row.get(i))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let people: HashSet<String> = match columns.who {
        Some(_) => rows.iter().map(|r| get(r, columns.who)).collect(),
        None => HashSet::new(),
    };
    if people.len() > 1 {
        let mut people: Vec<String> = people.into_iter().collect();
        people.sort();
        bail!(
            "It holds what several people watched ({}). Leave only the rows of one in it, or \
             download the viewing history of that one from Netflix's account page",
            people.join(", ")
        );
    }
    let mut found = Watching::default();
    let texts: Vec<String> = rows.iter().map(|r| get(r, Some(columns.date))).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    // By title: when last, and for how long in all where that is said.
    let mut titles: BTreeMap<String, (i64, Option<i64>)> = BTreeMap::new();
    for (row, at) in rows.iter().zip(dates(&texts)) {
        let title = get(row, Some(columns.title));
        if title.is_empty() || at.is_none() {
            found.skipped += 1;
            continue;
        }
        // Trailers and clips.
        if !get(row, columns.extra).is_empty() {
            continue;
        }
        let long = columns.duration.and_then(|at| seconds(&get(row, Some(at))));
        let kept = titles.entry(title).or_insert((0, None));
        kept.0 = kept.0.max(at.unwrap_or(0));
        kept.1 = long.map(|l| l + kept.1.unwrap_or(0)).or(kept.1);
    }
    let mut series: BTreeMap<String, (HashSet<String>, i64)> = BTreeMap::new();
    for (title, (at, long)) in titles {
        if long.is_some_and(|l| l < LEAST_SECONDS) {
            continue;
        }
        let parts: Vec<&str> = title.split(": ").collect();
        // Not the first part: a film may be called Part 2 of something.
        let season = (1..parts.len()).find(|i| is_season(parts[*i]));
        match season {
            // "Dune: Part Two" is a film, and "Dark: Season 1: Secrets" has
            // an episode after its season.
            Some(i) if i + 1 < parts.len() => {
                let seen = series.entry(parts[..i].join(": ")).or_default();
                seen.0.insert(parts[i..].join(": ").to_lowercase());
                seen.1 = seen.1.max(at);
            }
            _ => {
                let film = named(TitleKind::Movie, &title);
                if parts.len() > 1 {
                    let cut = season.unwrap_or(parts.len() - 1);
                    let whole = named(TitleKind::Series, &parts[..cut].join(": "));
                    found.guesses.insert(film.clone(), whole);
                }
                found.films.push((film, at));
            }
        }
    }
    // An episode without a season, of a series that is known by others.
    found.films.retain(|(film, at)| {
        let whole = found.guesses.get(film).map(|g| g.name.clone());
        let Some(seen) = whole.and_then(|w| series.get_mut(&w)) else {
            return true;
        };
        found.guesses.remove(film);
        seen.0.insert(film.name.to_lowercase());
        seen.1 = seen.1.max(*at);
        false
    });
    found.series = series
        .into_iter()
        .map(|(name, (seen, at))| (named(TitleKind::Series, &name), seen.len() as u32, at))
        .collect();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{History, Said};

    fn said(history: &History) -> Vec<(TitleKind, &str, Said, i64)> {
        let entries = history.entries.iter();
        entries
            .map(|e| (e.title.kind, e.title.name.as_str(), e.said, e.at_ms))
            .collect()
    }

    fn day(text: &str) -> i64 {
        date_ms(text).unwrap()
    }

    #[test]
    fn episodes_are_counted_by_series_and_films_stay_films() {
        let csv = "Title,Date\n\
            \"Dark: Season 1: Secrets\",12/31/23\n\
            \"Dark: Season 1: Secrets\",12/30/23\n\
            \"Dark: Season 1: Lies\",12/29/23\n\
            \"Dune: Part Two\",12/20/23\n\
            \"Roma\",12/19/23\n\
            \"Unbelievable: Limited Series: Episode 1\",11/2/23\n\
            \"Avatar: The Last Airbender: Book 1: The Storm\",10/1/23\n\
            ,10/1/23\n\
            \"No day\",soon\n";
        let history = History::read(csv.as_bytes()).unwrap();
        let (film, show) = (TitleKind::Movie, TitleKind::Series);
        assert_eq!(
            said(&history),
            [
                (
                    show,
                    "Avatar: The Last Airbender",
                    Said::Watched(1),
                    day("2023-10-01")
                ),
                (show, "Dark", Said::Watched(2), day("2023-12-31")),
                (film, "Dune: Part Two", Said::Watched(1), day("2023-12-20")),
                (film, "Roma", Said::Watched(1), day("2023-12-19")),
                (show, "Unbelievable", Said::Watched(1), day("2023-11-02")),
            ]
        );
        assert_eq!(history.skipped, 2);
        // It may be an episode: whoever looks it up tries that next.
        let dune = &history.entries[2].title;
        assert_eq!(history.guesses[dune].name, "Dune");
        assert_eq!(history, History::read(csv.as_bytes()).unwrap());
    }

    #[test]
    fn other_languages_and_days_first_are_understood() {
        let csv = "Titel,Datum\n\
            \"Haus des Geldes: Teil 1: Folge 1\",05.02.2024\n\
            \"Dark: Staffel 2: Anfänge und Enden\",01.02.2024\n\
            \"Dark: Staffel 1: Geheimnisse\",31.01.2024\n";
        let history = History::read(csv.as_bytes()).unwrap();
        let show = TitleKind::Series;
        assert_eq!(
            said(&history),
            [
                (show, "Dark", Said::Watched(2), day("2024-02-01")),
                (show, "Haus des Geldes", Said::Watched(1), day("2024-02-05")),
            ]
        );
        // No day is past the twelfth: the order of the list tells.
        assert_eq!(dates(&["2/1/2024", "1/2/2024"])[0], Some(day("2024-02-01")));
        assert_eq!(dates(&["1/2/2024", "2/1/2024"])[0], Some(day("2024-02-01")));
        assert_eq!(dates(&["2024-02-01"])[0], Some(day("2024-02-01")));
        for season in [
            "Saison 3",
            "Temporada 1",
            "シーズン2",
            "시즌 1",
            "2. Sezon",
            "Series 4",
        ] {
            assert!(is_season(season), "{season}");
        }
        for name in [
            "Chapter One",
            "The Third Season",
            "Part of the Family",
            "2012",
        ] {
            assert!(!is_season(name), "{name}");
        }
    }

    #[test]
    fn the_fuller_list_leaves_out_trailers_and_what_was_only_begun() {
        let head = "Profile Name,Start Time,Duration,Attributes,Title,Supplemental Video Type,\
                    Device Type,Bookmark,Latest Bookmark,Country\n";
        let row = |who: &str, at: &str, long: &str, title: &str, extra: &str| {
            format!("{who},{at},{long},,\"{title}\",{extra},TV,{long},{long},CH\n")
        };
        let mut csv = head.to_owned();
        csv += &row(
            "A",
            "2023-05-02 20:00:00",
            "00:03:00",
            "Dark: Season 1: Secrets (Episode 1)",
            "",
        );
        csv += &row(
            "A",
            "2023-05-03 20:00:00",
            "00:40:00",
            "Dark: Season 1: Secrets (Episode 1)",
            "",
        );
        csv += &row(
            "A",
            "2023-05-04 20:00:00",
            "00:01:10",
            "Dark: Season 1: Lies (Episode 2)",
            "",
        );
        csv += &row("A", "2023-05-04 20:10:00", "00:00:40", "Roma", "TRAILER");
        let history = History::read(csv.as_bytes()).unwrap();
        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].said, Said::Watched(1));
        assert!(history.entries[0].at_ms > day("2023-05-03"));
        csv += &row("B", "2023-05-04 20:00:00", "00:41:10", "Roma", "");
        let why = History::read(csv.as_bytes()).unwrap_err().to_string();
        assert!(why.contains("several people watched (A, B)"), "{why}");
    }
}
