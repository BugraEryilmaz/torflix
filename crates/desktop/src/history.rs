//! Histories brought in from other services: the files are read, their
//! titles found in the recommendation model or on TMDB, and what they say
//! turned into marks. See [`torflix_recommend::import`] for the files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_providers::{Failure, Http, Kind, meta};
use torflix_recommend::Model;
use torflix_recommend::import::{Entry, History, Named, Said, plain_name};
use torflix_store::{Mark, What};

/// No export of one person's history is larger.
const LARGEST: u64 = 256 << 20;

/// What the files say, and which of their titles are known.
pub struct Found {
    entries: Vec<Entry>,
    skipped: usize,
    keys: HashMap<Named, Key>,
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
    /// Entries there is no place for.
    pub skipped: usize,
    /// There was a TMDB token to look titles up with.
    pub asked: bool,
}

/// Read `paths` and find what titles the model file, if any, can tell.
pub fn read(paths: &[PathBuf], model: &Path) -> Result<Found> {
    let mut entries = Vec::new();
    let mut skipped = 0;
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
        entries.extend(history.entries);
        skipped += history.skipped;
    }
    // Without a model, or with one that cannot be read, TMDB is asked.
    let model = model.exists().then(|| Model::open(model).ok()).flatten();
    let mut found = Found {
        entries,
        skipped,
        keys: HashMap::new(),
        missing: Vec::new(),
        asked: false,
    };
    let mut titles: Vec<&Named> = found.entries.iter().map(|e| &e.title).collect();
    titles.sort_by(|a, b| (&a.name, a.year, a.imdb).cmp(&(&b.name, b.year, b.imdb)));
    titles.dedup();
    for title in titles {
        let known = title.key().or_else(|| {
            let model = model.as_ref()?;
            let at = title.imdb.and_then(|number| model.find_imdb(number));
            let at = at.or_else(|| model.find_name(title.kind, &title.name, title.year))?;
            Some(model.key(at))
        });
        match known {
            Some(key) => {
                found.keys.insert(title.clone(), key);
            }
            None => found.missing.push(title.clone()),
        }
    }
    Ok(found)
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
            match look_up(http, key, &title) {
                Ok(Some(id)) => {
                    self.keys.insert(title.clone(), (title.kind, id));
                }
                Ok(None) => self.missing.push(title),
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

    /// What the found titles' entries say, as marks.
    pub fn marks(&self) -> Vec<Mark> {
        let mark = |entry: &Entry| {
            let key = *self.keys.get(&entry.title)?;
            let (what, value) = match entry.said {
                Said::Rated(rating) => (What::Rating, u32::from(rating)),
                Said::Watched(count) => (What::Seen, count),
            };
            Some(Mark {
                key,
                episode: entry.episode,
                what,
                value,
                at_ms: entry.at_ms,
                name: Some(entry.title.name.clone()).filter(|n| !n.is_empty()),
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
            skipped: self.skipped,
            asked: self.asked,
        }
    }
}

/// A title's TMDB number, by its IMDb number, or by its name and year if
/// one TMDB finds has the same.
fn look_up(http: &Http, key: &str, title: &Named) -> torflix_providers::Result<Option<u64>> {
    let kind = match title.kind {
        TitleKind::Movie => Kind::Movie,
        TitleKind::Series => Kind::Series,
    };
    if let Some(number) = title.imdb
        && let Some(id) = meta::by_imdb(http, key, &format!("tt{number:07}"), kind)?
    {
        return Ok(Some(id));
    }
    if title.name.is_empty() {
        return Ok(None);
    }
    let found = meta::search(http, key, &title.name, Some(kind), 1)?;
    Ok(same(title, &found.hits))
}

fn same(title: &Named, hits: &[torflix_providers::tmdb::Hit]) -> Option<u64> {
    let name = plain_name(&title.name);
    let near = |year: Option<i32>| match (title.year, year) {
        (Some(a), Some(b)) => (a - b).abs() <= 1,
        (None, _) => true,
        (Some(_), None) => false,
    };
    hits.iter()
        .find(|hit| plain_name(&hit.name) == name && near(hit.year))
        .map(|hit| hit.id)
}

impl Outcome {
    /// In a few sentences, naming at most `most` titles that were missed.
    pub fn said(&self, most: usize) -> String {
        let plural = |n: usize, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        let mut said = match (self.changed, self.ratings + self.watched) {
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
        let found = read(&[trakt.clone(), letterboxd], missing).unwrap();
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
        let again = read(&[trakt], missing).unwrap().outcome(0);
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
        let found = read(&[letterboxd, imdb], &model).unwrap();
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
        let why = format!("{:#}", read(&[other], Path::new("")).err().unwrap());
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
        assert_eq!(same(&title(Some(2001)), &hits), Some(3));
        assert_eq!(same(&title(Some(1990)), &hits), None);
        assert_eq!(same(&title(None), &hits), Some(2));
    }
}
