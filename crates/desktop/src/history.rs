//! Histories brought in from other services: the files are read, their
//! titles found in the recommendation model, the index of series or on TMDB,
//! and what they say turned into marks. A title that could be one of several
//! is left for the viewer to tell. See [`torflix_recommend::import`] for the files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_providers::{Failure, Http, Kind, meta};
use torflix_recommend::import::{Entry, History, Named, Said, plain_name};
use torflix_recommend::{Index, Model};
use torflix_store::{Mark, What};

/// No export of one person's history is larger.
const LARGEST: u64 = 256 << 20;

/// Titles offered for one that is unclear, at most.
const OPTIONS: usize = 5;

/// A title of a file that could be one of several, or goes by another name.
#[derive(Clone, Debug, PartialEq)]
pub struct Unsure {
    pub title: Named,
    /// The likeliest first.
    pub options: Vec<Choice>,
    /// The option it is taken for, or none to leave it out.
    pub chosen: Option<usize>,
}

/// One title it could be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub key: Key,
    pub name: String,
    pub year: Option<i32>,
}

/// What the files say, and which of their titles are known.
#[derive(Default)]
pub struct Found {
    entries: Vec<Entry>,
    skipped: usize,
    keys: HashMap<Named, Key>,
    /// Films that may be episodes of a series, and that series.
    guesses: HashMap<Named, Named>,
    /// What those are if they are no films, where the series is known here.
    likely: HashMap<Named, Key>,
    /// Titles for the viewer to tell. Nothing is saved of them before.
    pub unsure: Vec<Unsure>,
    /// Titles still to be looked up.
    pub missing: Vec<Named>,
    /// TMDB was asked for them.
    asked: bool,
}

/// What came of bringing files in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Marks that are new here or say something else now.
    pub changed: usize,
    pub ratings: usize,
    pub watched: usize,
    /// Titles that were not found.
    pub missed: Vec<String>,
    /// Titles that wait for the viewer to say which they are.
    pub unsure: usize,
    /// Entries there is no place for.
    pub skipped: usize,
    /// There was a TMDB token to look titles up with.
    pub asked: bool,
}

/// Read `paths` and find what titles the model file and the index of series,
/// if there are any, can tell.
pub fn read(paths: &[PathBuf], model: &Path, index: Option<&Path>) -> Result<Found> {
    let mut found = Found::default();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let size = std::fs::metadata(path)
            .with_context(|| format!("“{name}” cannot be read"))?
            .len();
        if size > LARGEST {
            bail!("“{name}” is too large to be a history");
        }
        let bytes = std::fs::read(path).with_context(|| format!("“{name}” cannot be read"))?;
        let history = History::read(&bytes).with_context(|| format!("“{name}” was not used"))?;
        found.entries.extend(history.entries);
        found.guesses.extend(history.guesses);
        found.skipped += history.skipped;
    }
    // Without a model, or with one that cannot be read, TMDB is asked.
    let model = model.exists().then(|| Model::open(model).ok()).flatten();
    let index = index.and_then(|path| Index::open(path).ok());
    let mut titles: Vec<&Named> = found.entries.iter().map(|e| &e.title).collect();
    titles.sort_by(|a, b| (&a.name, a.year, a.imdb).cmp(&(&b.name, b.year, b.imdb)));
    titles.dedup();
    let mut listed = HashMap::new();
    let mut known = |title: &Named| -> Option<Key> {
        if let Some(key) = title.key() {
            return Some(key);
        }
        // The index knows far more series than the model, and so knows
        // better whether a name is the only one.
        if title.kind == TitleKind::Series
            && let Some(index) = &index
        {
            if let Some(at) = title.imdb.and_then(|number| index.find_imdb(number)) {
                return index.show(at).key();
            }
            let mut same = index.named(&title.name, title.year);
            same.sort_by_key(|at| std::cmp::Reverse(index.show(*at).fame));
            match same[..] {
                [] => {}
                [at] => return index.show(at).key(),
                _ => {
                    let options = same.iter().filter_map(|at| {
                        let show = index.show(*at);
                        Some(Choice {
                            key: show.key()?,
                            name: show.name.clone(),
                            year: show.year(),
                        })
                    });
                    listed.insert(title.clone(), options.take(OPTIONS).collect::<Vec<_>>());
                    return None;
                }
            }
        }
        let model = model.as_ref()?;
        let at = title.imdb.and_then(|number| model.find_imdb(number));
        let at = at.or_else(|| model.find_name(title.kind, &title.name, title.year))?;
        Some(model.key(at))
    };
    let mut missing = Vec::new();
    let (mut keys, mut likely) = (HashMap::new(), HashMap::new());
    for title in titles {
        if let Some(key) = known(title) {
            keys.insert(title.clone(), key);
            continue;
        }
        // An episode may read like a film, and a film like an episode: TMDB
        // or the viewer tells which it is.
        if let Some(guess) = found.guesses.get(title)
            && let Some(key) = known(guess)
        {
            likely.insert(title.clone(), key);
        }
        missing.push(title.clone());
    }
    (found.keys, found.missing, found.likely) = (keys, missing, likely);
    // Which of several is not for TMDB to tell.
    found.missing.retain(|title| {
        let options = listed.get(title);
        let options = options.or_else(|| listed.get(found.guesses.get(title)?));
        let Some(options) = options.filter(|o| !o.is_empty()) else {
            return true;
        };
        found.unsure.push(Unsure {
            title: title.clone(),
            options: options.clone(),
            chosen: Some(0),
        });
        false
    });
    Ok(found)
}

/// What TMDB says of a title.
enum Told {
    Known(Key),
    Unsure(Vec<Choice>),
    Unknown,
}

/// The series known here, unless there are films it may be as well.
fn or_films(key: Key, series: &Named, films: Told) -> Told {
    let Told::Unsure(films) = films else {
        return Told::Known(key);
    };
    let series = Choice {
        key,
        name: series.name.clone(),
        year: series.year,
    };
    Told::Unsure([series].into_iter().chain(films).take(OPTIONS).collect())
}

impl Found {
    /// Look up on TMDB what is missing. `progress` hears how many were
    /// asked, of how many. A title it does not know stays missing.
    pub fn ask(
        &mut self,
        http: &Http,
        key: &str,
        progress: impl Fn(usize, usize),
    ) -> torflix_providers::Result<()> {
        self.asked = true;
        let missing = std::mem::take(&mut self.missing);
        let of = missing.len();
        let mut failed = Ok(());
        for (done, title) in missing.into_iter().enumerate() {
            if failed.is_err() {
                self.missing.push(title);
                continue;
            }
            progress(done, of);
            // What reads like a film may be an episode, of a series that
            // is only looked for if there is no such film.
            let told = look_up(http, key, &title).and_then(|told| {
                match (told, self.guesses.get(&title)) {
                    (Told::Known(key), _) => Ok(Told::Known(key)),
                    (told, None) => Ok(told),
                    (told, Some(guess)) if self.likely.contains_key(&title) => {
                        let key = self.likely[&title];
                        Ok(or_films(key, guess, told))
                    }
                    (told, Some(guess)) => Ok(match (look_up(http, key, guess)?, told) {
                        (Told::Unknown, told) => told,
                        (Told::Unsure(mut series), Told::Unsure(films)) => {
                            series.extend(films);
                            series.truncate(OPTIONS);
                            Told::Unsure(series)
                        }
                        (series, _) => series,
                    }),
                }
            });
            match told {
                Ok(Told::Known(key)) => drop(self.keys.insert(title, key)),
                Ok(Told::Unsure(options)) => self.unsure.push(Unsure {
                    title,
                    options,
                    chosen: Some(0),
                }),
                Ok(Told::Unknown) => self.missing.push(title),
                Err(e) => {
                    self.missing.push(title);
                    if e.failure != Failure::NotFound {
                        failed = Err(e);
                    }
                }
            }
        }
        failed
    }

    /// Leave to the viewer what TMDB was not there to tell: whether what may
    /// be an episode of a series known here is one.
    pub fn ask_viewer(&mut self) {
        for title in std::mem::take(&mut self.missing) {
            match (self.likely.get(&title), self.guesses.get(&title)) {
                (Some(key), Some(series)) => self.unsure.push(Unsure {
                    options: vec![Choice {
                        key: *key,
                        name: series.name.clone(),
                        year: series.year,
                    }],
                    title,
                    chosen: Some(0),
                }),
                _ => self.missing.push(title),
            }
        }
    }

    /// Take the viewer's word for what was unclear. What they left out stays
    /// missing.
    pub fn settle(&mut self) {
        for unsure in std::mem::take(&mut self.unsure) {
            match unsure.chosen.and_then(|i| unsure.options.get(i)) {
                Some(choice) => drop(self.keys.insert(unsure.title, choice.key)),
                None => self.missing.push(unsure.title),
            }
        }
    }

    /// What the found titles' entries say, as marks.
    pub fn marks(&self) -> Vec<Mark> {
        // Episodes that read like films are counted together.
        let mut single: HashMap<Key, u32> = HashMap::new();
        let episode = |entry: &Entry, key: Key| {
            entry.title.kind == TitleKind::Movie && key.0 == TitleKind::Series
        };
        for entry in &self.entries {
            if let Some(key) = self.keys.get(&entry.title)
                && episode(entry, *key)
            {
                *single.entry(*key).or_default() += 1;
            }
        }
        let mark = |entry: &Entry| {
            let key = *self.keys.get(&entry.title)?;
            let (what, value) = match entry.said {
                Said::Rated(rating) => (What::Rating, u32::from(rating)),
                Said::Watched(_) if episode(entry, key) => (What::Seen, single[&key]),
                Said::Watched(count) => (What::Seen, count),
            };
            Some(Mark {
                key,
                episode: entry.episode,
                what,
                value,
                at_ms: entry.at_ms,
                name: Some(match self.guesses.get(&entry.title) {
                    Some(series) if episode(entry, key) => series.name.clone(),
                    _ => entry.title.name.clone(),
                })
                .filter(|n| !n.is_empty()),
                year: entry.title.year,
            })
        };
        self.entries.iter().filter_map(mark).collect()
    }

    pub fn outcome(&self, changed: usize) -> Outcome {
        let marks = self.marks();
        let of = |what| marks.iter().filter(|m| m.what == what).count();
        let missed = self.missing.iter().map(|title| match title.year {
            Some(year) => format!("{} ({year})", title.name),
            None => title.name.clone(),
        });
        Outcome {
            changed,
            ratings: of(What::Rating),
            watched: of(What::Seen),
            missed: missed.collect(),
            unsure: self.unsure.len(),
            skipped: self.skipped,
            asked: self.asked,
        }
    }
}

/// A title's TMDB number, by its IMDb number, or by its name and year if
/// one TMDB finds has the same.
fn look_up(http: &Http, key: &str, title: &Named) -> torflix_providers::Result<Told> {
    let kind = match title.kind {
        TitleKind::Movie => Kind::Movie,
        TitleKind::Series => Kind::Series,
    };
    if let Some(number) = title.imdb
        && let Some(id) = meta::by_imdb(http, key, &format!("tt{number:07}"), kind)?
    {
        return Ok(Told::Known((title.kind, id)));
    }
    if title.name.is_empty() {
        return Ok(Told::Unknown);
    }
    let found = meta::search(http, key, &title.name, Some(kind), 1)?;
    Ok(tell(title, &found.hits))
}

/// Which hit a title is. One that has another name, such as in the language
/// of the file, or that shares its name with others, is for the viewer to
/// confirm.
fn tell(title: &Named, hits: &[torflix_providers::tmdb::Hit]) -> Told {
    let name = plain_name(&title.name);
    let near = |year: Option<i32>| match (title.year, year) {
        (Some(a), Some(b)) => (a - b).abs() <= 1,
        (None, _) => true,
        (Some(_), None) => false,
    };
    let (mut same, other): (Vec<_>, Vec<_>) = hits
        .iter()
        .filter(|hit| title.year.is_none() || near(hit.year))
        .partition(|hit| plain_name(&hit.name) == name);
    match same[..] {
        [one] => return Told::Known((title.kind, one.id)),
        // Of the very year, where services do not disagree.
        [_, ..] if title.year.is_some() => {
            let exact: Vec<_> = same.iter().filter(|h| h.year == title.year).collect();
            if let [one] = exact[..] {
                return Told::Known((title.kind, one.id));
            }
        }
        _ => {}
    }
    same.extend(other);
    let options: Vec<Choice> = same
        .into_iter()
        .take(OPTIONS)
        .map(|hit| Choice {
            key: (title.kind, hit.id),
            name: hit.name.clone(),
            year: hit.year,
        })
        .collect();
    match options.is_empty() {
        true => Told::Unknown,
        false => Told::Unsure(options),
    }
}

impl Outcome {
    /// In a few sentences, naming at most `most` titles that were missed.
    pub fn said(&self, most: usize) -> String {
        let plural = |n: usize, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        let mut said = match (self.changed, self.ratings + self.watched) {
            (0, 0) if self.unsure > 0 => "Nothing was brought in yet.".to_owned(),
            (0, 0) => "Nothing in these files could be used.".to_owned(),
            (0, _) => "Everything in these files was already here.".to_owned(),
            (_, _) => {
                let ratings = plural(self.ratings, "rating", "ratings");
                let watched = plural(self.watched, "watched title", "watched titles");
                match (self.ratings, self.watched) {
                    (_, 0) => format!("Brought in {ratings}."),
                    (0, _) => format!("Brought in {watched}."),
                    _ => format!("Brought in {ratings} and {watched}."),
                }
            }
        };
        if self.unsure > 0 {
            said += &match self.unsure {
                1 => " 1 title may be one of several: say which below.".to_owned(),
                n => format!(" {n} titles may be one of several: say which below."),
            };
        }
        if !self.missed.is_empty() {
            let named = self.missed[..self.missed.len().min(most)].join(", ");
            let more = match self.missed.len().saturating_sub(most) {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            said += &format!(
                " {} not found: {named}{more}.",
                plural(self.missed.len(), "title was", "titles were"),
            );
            if !self.asked {
                said += " With a TMDB token (Settings › Accounts and keys) Torflix can look \
                         them up.";
            }
        }
        if self.skipped > 0 {
            said += &format!(
                " Left out {} that do not say which title they are of.",
                plural(self.skipped, "entry", "entries")
            );
        }
        said
    }
}

#[cfg(test)]
mod tests {
    use torflix_providers::tmdb::Hit;

    use super::*;

    fn write(name: &str, text: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("torflix-history-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn a_file_becomes_marks_and_says_what_it_could_not_place() {
        let trakt = write(
            "ratings.json",
            r#"[{"rated_at": "2025-01-02T03:04:05.000Z", "rating": 9, "type": "show",
                 "show": {"title": "Coastline", "year": 2019, "ids": {"tmdb": 100}}}]"#,
        );
        let letterboxd = write(
            "ratings.csv",
            "Date,Name,Year,Letterboxd URI,Rating\n2025-02-03,Night Train,2021,https://boxd.it/a,4\n",
        );
        let missing = Path::new("no model here");
        let found = read(&[trakt.clone(), letterboxd], missing, None).unwrap();
        let marks = found.marks();
        assert_eq!(marks.len(), 1);
        assert_eq!(
            (marks[0].key, marks[0].value),
            ((TitleKind::Series, 100), 9)
        );
        assert_eq!(found.missing.len(), 1);
        let outcome = found.outcome(1);
        assert_eq!(outcome.missed, ["Night Train (2021)"]);
        let said = outcome.said(5);
        assert!(said.starts_with("Brought in 1 rating."), "{said}");
        assert!(
            said.contains("1 title was not found: Night Train (2021)."),
            "{said}"
        );
        assert!(said.contains("With a TMDB token"), "{said}");
        // The second time there is nothing new in it.
        let again = read(&[trakt], missing, None).unwrap().outcome(0);
        assert_eq!(again.said(5), "Everything in these files was already here.");
    }

    #[test]
    fn the_model_finds_titles_by_name_and_number_without_the_network() {
        let model = write("model.safetensors", "");
        std::fs::write(
            &model,
            include_bytes!("../../recommend/tests/tiny/model.safetensors"),
        )
        .unwrap();
        let known = Model::open(&model).unwrap();
        let year = known.year(3).unwrap();
        let letterboxd = write(
            "watched.csv",
            &format!(
                "Date,Name,Year,Letterboxd URI\n2025-02-03,{},{year},https://boxd.it/a\n",
                known.name(3)
            ),
        );
        let imdb = write(
            "imdb.csv",
            "Const,Your Rating,Date Rated,Title,URL,Title Type,Year\n\
             tt0007004,7,2025-03-04,Another name,,Movie,1999\n",
        );
        let found = read(&[letterboxd, imdb], &model, None).unwrap();
        assert!(found.missing.is_empty(), "{:?}", found.missing);
        let keys: Vec<Key> = found.marks().iter().map(|m| m.key).collect();
        assert!(
            keys.contains(&known.key(3)) && keys.contains(&known.key(4)),
            "{keys:?}"
        );
    }

    #[test]
    fn a_file_of_something_else_is_named() {
        let other = write("notes.csv", "a,b\n1,2\n");
        let why = format!("{:#}", read(&[other], Path::new(""), None).err().unwrap());
        assert!(
            why.contains("“notes.csv” was not used: This is not a history"),
            "{why}"
        );
    }

    #[test]
    fn a_search_must_find_the_very_title() {
        let hit = |id, name: &str, year| Hit {
            id,
            kind: Kind::Movie,
            name: name.into(),
            year,
            overview: String::new(),
            poster: None,
        };
        let hits = [
            hit(1, "Amélie Returns", Some(2001)),
            hit(2, "AMELIE", Some(1950)),
            hit(3, "Amelie", Some(2002)),
        ];
        let title = |year| Named {
            kind: TitleKind::Movie,
            name: "Amélie".into(),
            year,
            tmdb: None,
            imdb: None,
        };
        let id = |told| match told {
            Told::Known(key) => Some(key.1),
            Told::Unsure(_) | Told::Unknown => None,
        };
        assert_eq!(id(tell(&title(Some(2001)), &hits)), Some(3));
        assert!(matches!(tell(&title(Some(1990)), &hits), Told::Unknown));
        // Two have the name, and nothing says which.
        let Told::Unsure(options) = tell(&title(None), &hits) else {
            panic!("it is not clear");
        };
        let ids: Vec<u64> = options.iter().map(|o| o.key.1).collect();
        assert_eq!(ids, [2, 3, 1]);
        // A series that it may be an episode of comes before them.
        let series = (TitleKind::Series, 7);
        let Told::Unsure(both) = or_films(series, &title(None), Told::Unsure(options)) else {
            panic!("it is not clear");
        };
        assert_eq!((both[0].key, both[1].key.1), (series, 2));
        assert_eq!(id(or_films(series, &title(None), Told::Unknown)), Some(7));
    }

    #[test]
    fn what_is_unclear_waits_for_the_viewer() {
        let list = write(
            "NetflixViewingHistory.csv",
            "Title,Date\n\
             \"The Bridge: Season 1: Episode 1\",12/31/23\n\
             \"The Bridge: Season 1: Episode 2\",12/30/23\n\
             \"Coastline: Low Tide\",12/29/23\n\
             \"Coastline: High Tide\",12/28/23\n",
        );
        let show = |tmdb, name: &str, premiered: &str, fame| torflix_recommend::Show {
            tmdb: Some(tmdb),
            name: name.into(),
            premiered: Some(premiered.into()),
            fame,
            ..Default::default()
        };
        let shows = vec![
            show(1, "The Bridge", "2013-07-10", 60),
            show(2, "The Bridge", "2011-09-21", 90),
            show(3, "Coastline", "2019-01-01", 10),
        ];
        let index = write("some.index", "");
        std::fs::write(
            &index,
            Index::pack(Default::default(), &shows, &[vec![], vec![], vec![]]).unwrap(),
        )
        .unwrap();
        let mut found = read(&[list], Path::new(""), Some(&index)).unwrap();
        // They may be films of that name, for all that is known here.
        assert_eq!((found.marks().len(), found.missing.len()), (0, 2));
        assert_eq!(found.unsure.len(), 1);
        found.ask_viewer();
        assert_eq!((found.unsure.len(), found.missing.len()), (3, 0));
        let mut sure = found.unsure.split_off(1);
        std::mem::swap(&mut sure, &mut found.unsure);
        found.settle();
        found.unsure = sure;
        // Episodes that read like films are the series' own.
        let marks = found.marks();
        assert_eq!(marks.len(), 2);
        assert!(marks.iter().all(|m| m.key.1 == 3 && m.value == 2));
        assert_eq!(marks[0].name.as_deref(), Some("Coastline"));
        let years: Vec<_> = found.unsure[0].options.iter().map(|o| o.year).collect();
        assert_eq!(years, [Some(2011), Some(2013)], "the better known first");
        assert!(
            found
                .outcome(1)
                .said(5)
                .contains("1 title may be one of several")
        );
        found.unsure[0].chosen = Some(1);
        found.settle();
        assert!(found.marks().iter().any(|m| m.key.1 == 1 && m.value == 2));
    }
}
