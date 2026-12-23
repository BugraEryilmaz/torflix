//! Histories from other services: the files Trakt, Letterboxd, IMDb and
//! Netflix let people export of their own watching and ratings, read as they come,
//! zipped or not. What a file holds is told by its contents, not its name.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::{Number, date_ms};
use torflix_core::policy::suggest::Key;

use crate::netflix;
pub use crate::words::plain_name;

/// The largest file read, unpacked. A history of a lifetime is far smaller.
const LARGEST: u64 = 256 << 20;
/// The most files looked at in an archive.
const MOST_FILES: usize = 500;

/// What an entry says of its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Said {
    /// From 1 to 10.
    Rated(u8),
    /// Watched: how many episodes of a series, or 1.
    Watched(u32),
}

/// A title as another service names it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Named {
    pub kind: TitleKind,
    pub name: String,
    pub year: Option<i32>,
    pub tmdb: Option<u64>,
    /// 903747 for tt0903747.
    pub imdb: Option<u32>,
}

impl Named {
    /// The title's TMDB key, for a service that knows it.
    pub fn key(&self) -> Option<Key> {
        self.tmdb.map(|id| (self.kind, id))
    }
}

/// One thing a file says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub title: Named,
    pub episode: Option<Number>,
    pub said: Said,
    /// When, or 0 when the file does not say.
    pub at_ms: i64,
}

/// Everything a chosen file says, each title once for each thing said.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub entries: Vec<Entry>,
    /// Rows about things that have no place here, such as single episodes
    /// rated on IMDb, which does not say of which series they are.
    pub skipped: usize,
    /// What a title may be if there is no film called so: a series that
    /// this is an episode of.
    pub guesses: HashMap<Named, Named>,
}

impl History {
    /// Read an export: a ZIP archive, or one of the files in it.
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let mut raw = Raw::default();
        if bytes.starts_with(b"PK\x03\x04") {
            let mut archive =
                zip::ZipArchive::new(Cursor::new(bytes)).context("The archive cannot be read")?;
            let mut left = LARGEST;
            for i in 0..archive.len().min(MOST_FILES) {
                let file = archive.by_index(i).context("The archive cannot be read")?;
                let name = file.name().to_lowercase();
                // Letterboxd keeps what was deleted and what is kept for
                // later in the same archive.
                let away = [
                    "deleted/",
                    "orphaned/",
                    "__macosx",
                    "watchlist",
                    "lists/",
                    "likes/",
                ];
                if !(name.ends_with(".csv") || name.ends_with(".json"))
                    || away.iter().any(|a| name.contains(a))
                {
                    continue;
                }
                let mut inside = Vec::new();
                file.take(left + 1)
                    .read_to_end(&mut inside)
                    .context("The archive is damaged")?;
                left = left
                    .checked_sub(inside.len() as u64)
                    .context("The archive is too large")?;
                raw.file(&inside)?;
            }
        } else {
            raw.file(bytes)?;
        }
        if !raw.known {
            bail!("This is not a history from Trakt, Letterboxd, IMDb or Netflix");
        }
        Ok(raw.finish())
    }
}

#[derive(Default)]
struct Raw {
    /// Some file was of a kind this knows.
    known: bool,
    skipped: usize,
    rated: HashMap<(Named, Option<Number>), (u8, i64)>,
    films: HashMap<Named, i64>,
    /// By series: its episodes one by one, or how many, and when last.
    series: HashMap<Named, (std::collections::HashSet<Number>, i64)>,
    netflix: Vec<netflix::Watching>,
}

impl Raw {
    fn file(&mut self, bytes: &[u8]) -> Result<()> {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_start_matches('\u{feff}').trim_start();
        match text.starts_with(['[', '{']) {
            true => self.json(text),
            false => self.csv(text),
        }
    }

    fn rate(&mut self, title: Named, episode: Option<Number>, rating: f64, at: i64) {
        let rating = rating.round();
        if !(1. ..=10.).contains(&rating) {
            return;
        }
        let kept = self.rated.entry((title, episode)).or_insert((0, i64::MIN));
        if at >= kept.1 {
            *kept = (rating as u8, at);
        }
    }

    fn film(&mut self, title: Named, at: i64) {
        let last = self.films.entry(title).or_insert(at);
        *last = at.max(*last);
    }

    fn episode(&mut self, title: Named, episode: Number, at: i64) {
        let seen = self.series.entry(title).or_default();
        seen.0.insert(episode);
        seen.1 = seen.1.max(at);
    }

    // Letterboxd and IMDb

    fn csv(&mut self, text: &str) -> Result<()> {
        let mut rows = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(text.as_bytes());
        let header = rows.headers().context("The file cannot be read")?.clone();
        let column = |name: &str| {
            header
                .iter()
                .position(|h| h.trim().eq_ignore_ascii_case(name))
        };
        let letterboxd = column("Letterboxd URI").is_some();
        let imdb = column("Const").zip(column("Your Rating"));
        if !letterboxd && imdb.is_none() {
            if let Some(columns) = netflix::Columns::of(&header) {
                let rows = rows.records().collect::<csv::Result<Vec<_>>>();
                let rows = rows.context("The file cannot be read")?;
                self.known = true;
                self.netflix.push(netflix::read(&columns, &rows)?);
            }
            return Ok(());
        }
        self.known = true;
        let (name, year) = (
            column(if letterboxd { "Name" } else { "Title" }),
            column("Year"),
        );
        let rating = column(if letterboxd { "Rating" } else { "Your Rating" });
        let dates = ["Watched Date", "Date Rated", "Date"].map(column);
        let kind = column("Title Type");
        for row in rows.records() {
            let row = row.context("The file cannot be read")?;
            let get = |at: Option<usize>| at.and_then(|i| row.get(i)).unwrap_or_default().trim();
            let at = dates.iter().find_map(|d| moment(get(*d))).unwrap_or(0);
            let mut title = Named {
                kind: TitleKind::Movie,
                name: get(name).to_owned(),
                year: get(year).parse().ok(),
                tmdb: None,
                imdb: None,
            };
            let rated = get(rating).parse::<f64>().ok();
            if letterboxd {
                if title.name.is_empty() {
                    self.skipped += 1;
                    continue;
                }
                // Half stars, up to five.
                if let Some(stars) = rated {
                    self.rate(title.clone(), None, stars * 2., at);
                }
                self.film(title, at);
                continue;
            }
            // IMDb's lists hold titles that were never rated, or watched.
            let Some(rated) = rated else { continue };
            title.imdb = get(imdb.map(|(id, _)| id))
                .strip_prefix("tt")
                .and_then(|n| n.parse().ok());
            title.kind = match get(kind).to_lowercase().replace([' ', '-'], "").as_str() {
                "tvseries" | "tvminiseries" => TitleKind::Series,
                "movie" | "tvmovie" | "video" | "short" | "tvshort" | "tvspecial" | "" => {
                    TitleKind::Movie
                }
                _ => {
                    self.skipped += 1;
                    continue;
                }
            };
            self.rate(title.clone(), None, rated, at);
            // IMDb does not say how much of a series was watched.
            if title.kind == TitleKind::Movie {
                self.film(title, at);
            }
        }
        Ok(())
    }

    // Trakt

    fn json(&mut self, text: &str) -> Result<()> {
        let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(text) else {
            // A profile or settings file from the same export.
            return Ok(());
        };
        for row in rows {
            let Ok(row) = serde_json::from_value::<TraktRow>(row) else {
                self.skipped += 1;
                continue;
            };
            self.trakt(row);
        }
        Ok(())
    }

    fn trakt(&mut self, row: TraktRow) {
        let named = |title: &TraktTitle, kind| Named {
            kind,
            name: title.title.clone().unwrap_or_default(),
            year: title.year,
            tmdb: title.ids.tmdb,
            imdb: title
                .ids
                .imdb
                .as_deref()
                .and_then(|i| i.strip_prefix("tt")?.parse().ok()),
        };
        let movie = row.movie.as_ref().map(|t| named(t, TitleKind::Movie));
        let show = row.show.as_ref().map(|t| named(t, TitleKind::Series));
        let Some(title) = movie.or(show) else {
            return;
        };
        let at = |text: &Option<String>| text.as_deref().and_then(moment).unwrap_or(0);
        if let Some(rating) = row.rating {
            self.known = true;
            let when = at(&row.rated_at);
            match (&row.episode, &row.season) {
                (Some(e), _) => self.rate(title, Some((e.season, e.number)), rating, when),
                // A season's rating has no place of its own.
                (None, Some(_)) => self.skipped += 1,
                (None, None) => self.rate(title, None, rating, when),
            }
            return;
        }
        let watched = row.watched_at.as_ref().or(row.last_watched_at.as_ref());
        if watched.is_none() {
            // Kept for later, or collected.
            return;
        }
        self.known = true;
        let when = at(&watched.cloned());
        match title.kind {
            TitleKind::Movie => self.film(title, when),
            TitleKind::Series => {
                if let Some(e) = &row.episode {
                    self.episode(title.clone(), (e.season, e.number), when);
                }
                for season in &row.seasons {
                    for e in &season.episodes {
                        let when = at(&e.last_watched_at).max(when);
                        self.episode(title.clone(), (season.number, e.number), when);
                    }
                }
            }
        }
    }

    fn finish(mut self) -> History {
        let entry = |title: Named, episode, said, at_ms: i64| Entry {
            title,
            episode,
            said,
            at_ms: at_ms.max(0),
        };
        let mut entries: Vec<Entry> = Vec::new();
        for ((title, episode), (rating, at)) in self.rated {
            entries.push(entry(title, episode, Said::Rated(rating), at));
        }
        for (title, at) in self.films {
            entries.push(entry(title, None, Said::Watched(1), at));
        }
        for (title, (episodes, at)) in self.series {
            // Specials are not part of how far someone got.
            let count = episodes.iter().filter(|(season, _)| *season > 0).count();
            entries.push(entry(title, None, Said::Watched(count.max(1) as u32), at));
        }
        let mut guesses = HashMap::new();
        for list in std::mem::take(&mut self.netflix) {
            for (title, at) in list.films {
                entries.push(entry(title, None, Said::Watched(1), at));
            }
            for (title, count, at) in list.series {
                entries.push(entry(title, None, Said::Watched(count), at));
            }
            guesses.extend(list.guesses);
            self.skipped += list.skipped;
        }
        entries.sort_by(|a, b| {
            let order = |e: &Entry| (e.title.name.clone(), e.title.year, e.episode, e.at_ms);
            order(a).cmp(&order(b))
        });
        History {
            entries,
            skipped: self.skipped,
            guesses,
        }
    }
}

#[derive(Deserialize)]
struct TraktRow {
    rating: Option<f64>,
    rated_at: Option<String>,
    watched_at: Option<String>,
    last_watched_at: Option<String>,
    movie: Option<TraktTitle>,
    show: Option<TraktTitle>,
    episode: Option<TraktEpisode>,
    season: Option<serde_json::Value>,
    #[serde(default)]
    seasons: Vec<TraktSeason>,
}

#[derive(Deserialize)]
struct TraktTitle {
    title: Option<String>,
    year: Option<i32>,
    #[serde(default)]
    ids: TraktIds,
}

#[derive(Default, Deserialize)]
struct TraktIds {
    imdb: Option<String>,
    tmdb: Option<u64>,
}

#[derive(Deserialize)]
struct TraktEpisode {
    season: u32,
    number: u32,
}

#[derive(Deserialize)]
struct TraktSeason {
    number: u32,
    #[serde(default)]
    episodes: Vec<TraktWatched>,
}

#[derive(Deserialize)]
struct TraktWatched {
    number: u32,
    last_watched_at: Option<String>,
}

/// A day, "2024-01-31", or a moment, "2024-01-31T20:15:00.000Z", in UTC ms.
pub(crate) fn moment(text: &str) -> Option<i64> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let day = date_ms(text.get(..10)?)?;
    let time = match text.as_bytes().get(10) {
        Some(b'T' | b' ') => {
            number(11, 13)? * 3600 + number(14, 16)? * 60 + number(17, 19).unwrap_or(0)
        }
        _ => 0,
    };
    Some(day + time * 1000)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn archive(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn said<'a>(history: &'a History, name: &str) -> Vec<(Option<Number>, Said, &'a Named)> {
        let entries = history.entries.iter().filter(|e| e.title.name == name);
        entries.map(|e| (e.episode, e.said, &e.title)).collect()
    }

    #[test]
    fn times_are_read_as_utc() {
        assert_eq!(moment("1970-01-01"), Some(0));
        assert_eq!(moment("2000-02-29"), Some(951_782_400_000));
        assert_eq!(moment("2026-12-22T18:30:05.000Z"), Some(1_797_964_205_000));
        for bad in ["", "yesterday", "2026-13-01", "2026/12/22", "2026-1-1"] {
            assert_eq!(moment(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_letterboxd_export_gives_what_was_watched_and_its_stars() {
        let zip = archive(&[
            (
                "watched.csv",
                "Date,Name,Year,Letterboxd URI\n\
                 2024-01-02,Arrival,2016,https://boxd.it/a\n\
                 2024-01-03,\"Good, the Bad\",1966,https://boxd.it/b\n",
            ),
            (
                "ratings.csv",
                "Date,Name,Year,Letterboxd URI,Rating\n2024-01-04,Arrival,2016,https://boxd.it/a,4.5\n",
            ),
            (
                "watchlist.csv",
                "Date,Name,Year,Letterboxd URI\n2024-01-05,Later,2020,https://boxd.it/c\n",
            ),
            (
                "deleted/diary.csv",
                "Date,Name,Year,Letterboxd URI\n2024-01-05,Gone,2020,https://boxd.it/d\n",
            ),
            ("profile.csv", "Date Joined,Username\n2020-01-01,someone\n"),
        ]);
        let history = History::read(&zip).unwrap();
        assert_eq!(history.entries.len(), 3);
        let arrival = said(&history, "Arrival");
        assert!(arrival.iter().any(|(_, s, _)| *s == Said::Rated(9)));
        assert!(arrival.iter().any(|(_, s, _)| *s == Said::Watched(1)));
        assert_eq!(arrival[0].2.year, Some(2016));
        assert_eq!(said(&history, "Good, the Bad").len(), 1);
        assert!(said(&history, "Later").is_empty(), "only kept for later");
        assert!(said(&history, "Gone").is_empty());
    }

    #[test]
    fn imdb_ratings_are_of_films_and_series_and_not_of_lone_episodes() {
        let csv = "\u{feff}Const,Your Rating,Date Rated,Title,Original Title,URL,Title Type,Year\n\
                   tt0903747,10,2023-05-01,Breaking Bad,Breaking Bad,u,TV Series,2008\n\
                   tt2543164,8,2023-05-02,Arrival,Arrival,u,Movie,2016\n\
                   tt2301451,10,2023-05-03,Ozymandias,Ozymandias,u,TV Episode,2013\n\
                   tt0000001,,,Unrated,Unrated,u,Movie,1990\n";
        let history = History::read(csv.as_bytes()).unwrap();
        let show = said(&history, "Breaking Bad");
        assert_eq!(show.len(), 1);
        assert_eq!(
            (show[0].1, show[0].2.kind),
            (Said::Rated(10), TitleKind::Series)
        );
        assert_eq!(show[0].2.imdb, Some(903_747));
        assert_eq!(said(&history, "Arrival").len(), 2, "rated, so watched");
        assert!(said(&history, "Unrated").is_empty());
        assert_eq!(history.skipped, 1);
    }

    #[test]
    fn a_trakt_export_counts_episodes_and_keeps_the_last_rating() {
        let show = r#""show":{"title":"Dark","year":2017,"ids":{"trakt":1,"slug":"dark","imdb":"tt5753856","tmdb":70523}}"#;
        let history_file = format!(
            r#"[{{"id":1,"watched_at":"2024-01-01T10:00:00.000Z","action":"watch","type":"episode","episode":{{"season":1,"number":1,"title":"x","ids":{{}}}},{show}}},
               {{"id":2,"watched_at":"2024-01-02T10:00:00.000Z","action":"watch","type":"episode","episode":{{"season":1,"number":1,"title":"x","ids":{{}}}},{show}}},
               {{"id":3,"watched_at":"2024-01-03T10:00:00.000Z","action":"watch","type":"episode","episode":{{"season":0,"number":1,"title":"x","ids":{{}}}},{show}}}]"#
        );
        let watched = format!(
            r#"[{{"plays":2,"last_watched_at":"2024-01-01T10:00:00.000Z",{show},"seasons":[{{"number":1,"episodes":[{{"number":2,"plays":1,"last_watched_at":"2024-02-01T10:00:00.000Z"}}]}}]}}]"#
        );
        let ratings = format!(
            r#"[{{"rated_at":"2024-01-01T10:00:00.000Z","rating":6,"type":"show",{show}}},
               {{"rated_at":"2024-03-01T10:00:00.000Z","rating":9,"type":"show",{show}}},
               {{"rated_at":"2024-03-01T10:00:00.000Z","rating":10,"type":"episode","episode":{{"season":1,"number":2,"ids":{{}}}},{show}}}]"#
        );
        let zip = archive(&[
            ("me/watched-history-1.json", &history_file),
            ("me/watched-shows.json", &watched),
            ("me/ratings-shows.json", &ratings),
            (
                "me/collection-shows.json",
                r#"[{"last_collected_at":"2024-01-01T10:00:00.000Z","show":{"title":"Bought","year":2020,"ids":{"tmdb":6}},"seasons":[{"number":1,"episodes":[{"number":1,"collected_at":"2024-01-01T10:00:00.000Z"}]}]}]"#,
            ),
            (
                "me/user-settings.json",
                r#"{"user":{"username":"someone"}}"#,
            ),
            (
                "me/lists-watchlist.json",
                r#"[{"listed_at":"2024-01-01T10:00:00.000Z","movie":{"title":"Later","year":2020,"ids":{"tmdb":5}}}]"#,
            ),
        ]);
        let history = History::read(&zip).unwrap();
        let dark = said(&history, "Dark");
        assert_eq!(dark.len(), 3, "{dark:?}");
        assert!(dark.iter().any(|d| (d.0, d.1) == (None, Said::Watched(2))));
        assert!(dark.iter().any(|d| (d.0, d.1) == (None, Said::Rated(9))));
        assert!(
            dark.iter()
                .any(|d| (d.0, d.1) == (Some((1, 2)), Said::Rated(10)))
        );
        assert_eq!(dark[0].2.key(), Some((TitleKind::Series, 70523)));
        assert_eq!(history.entries.len(), 3);
    }

    #[test]
    fn anything_else_is_refused() {
        for bytes in [
            &b"Name,Size\nfile,3\n"[..],
            b"[]",
            b"",
            b"\xff\xd8\xff",
            b"PK\x03\x04no",
        ] {
            assert!(History::read(bytes).is_err(), "{bytes:?}");
        }
    }
}
