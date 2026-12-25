//! From the working database to the index the app reads: put together,
//! checked, and only then made the active one, with the one before kept.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use torflix_core::policy::taste::{Opinion, Watched};
use torflix_core::settings::{Explore, Format};
use torflix_recommend::blend::Weights;
use torflix_recommend::index::{Index, IndexAbout, Show, Told};
use torflix_recommend::quiz::starters;
use torflix_recommend::shelves::{self, Request};
use torflix_recommend::traits;
use torflix_recommend::words::plain_name;

use crate::identity::{Identity, resolve};
use crate::sources::{Facts, Listed, genres, language_code};
use crate::store::Store;

/// Which index is in use. Readers look here and nowhere else.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Active {
    pub active: Option<u64>,
    /// The one to go back to.
    pub previous: Option<u64>,
}

/// The files of a catalog.
#[derive(Clone, Debug)]
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn database(&self) -> PathBuf {
        self.0.join("catalog.db")
    }

    pub fn index(&self, version: u64) -> PathBuf {
        self.0.join("versions").join(format!("{version}.index"))
    }

    pub fn active(&self) -> Active {
        let text = fs::read_to_string(self.0.join("active.json")).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// The index in use, if there is one.
    pub fn in_use(&self) -> Option<PathBuf> {
        let path = self.index(self.active().active?);
        path.is_file().then_some(path)
    }

    /// Written whole beside it, then moved there, so that a reader finds the
    /// old one or the new one and nothing in between.
    pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let part = path.with_extension("part");
        fs::write(&part, bytes).with_context(|| format!("Cannot write {}", part.display()))?;
        fs::rename(&part, path).with_context(|| format!("Cannot write {}", path.display()))
    }

    fn set_active(&self, active: &Active) -> Result<()> {
        Self::write(&self.0.join("active.json"), &serde_json::to_vec(active)?)
    }

    /// Use a staged index, after opening it once more from where it lies.
    pub fn activate(&self, version: u64) -> Result<()> {
        Index::open(&self.index(version)).context("The new index cannot be opened")?;
        let old = self.active();
        if old.active == Some(version) {
            return Ok(());
        }
        // The way back is to one that can be read.
        let readable = |v: &u64| Index::open(&self.index(*v)).is_ok();
        let previous = old.active.filter(readable).or(old.previous);
        self.set_active(&Active {
            active: Some(version),
            previous,
        })?;
        // Older ones are of no more use.
        let keep = [Some(version), previous].map(|v| v.map(|v| self.index(v)));
        for file in fs::read_dir(self.0.join("versions"))?.flatten() {
            if !keep.contains(&Some(file.path())) {
                let _ = fs::remove_file(file.path());
            }
        }
        Ok(())
    }

    /// Go back to the index before this one.
    pub fn roll_back(&self) -> Result<u64> {
        let now = self.active();
        let Some(back) = now.previous else {
            bail!("There is no earlier index to go back to");
        };
        Index::open(&self.index(back)).context("The earlier index cannot be opened")?;
        self.set_active(&Active {
            active: Some(back),
            previous: now.active,
        })?;
        Ok(back)
    }
}

/// Kinds of programme nobody looks for among series to begin.
const LEFT_OUT: &[&str] = &["News", "Sports", "Award Show", "Talk Show", "Panel Show"];
/// Letters of a synopsis kept.
const TOLD: usize = 600;
/// Terms kept for a series, and guessed from a synopsis at most.
const TERMS: usize = 10;
const GUESSED: usize = 6;
const CAST: usize = 8;
const NAMES: usize = 8;

/// Every series fit for the index, and how its number was found.
pub struct Gathered {
    pub shows: Vec<Show>,
    /// Series whose numbers disagree, with why.
    pub unclear: Vec<(u32, String, String)>,
    /// Items facts are kept for.
    pub items: HashMap<u32, String>,
}

pub fn fit(listed: &Listed) -> bool {
    !LEFT_OUT.contains(&listed.form.as_str())
        && !erotic(&listed.genres)
        && listed.premiered.is_some()
}

pub fn gather(store: &Store) -> Result<Gathered> {
    let known = store.shows()?;
    let listed: Vec<&Listed> = known.iter().map(|k| &k.listed).collect();
    let identities = resolve(&listed, &store.links()?);
    let facts = store.facts()?;
    let records = store.records()?;
    let labels = store.labels()?;
    // People are sorted by in how many series they are: Wikidata does not
    // say who leads one.
    let mut played: HashMap<&str, usize> = HashMap::new();
    for (facts, _) in facts.values() {
        for name in &facts.cast {
            *played.entry(name).or_default() += 1;
        }
    }
    let none = Facts::default();
    let mut gathered = Gathered {
        shows: Vec::new(),
        unclear: Vec::new(),
        items: HashMap::new(),
    };
    for (listed, identity) in listed.iter().zip(identities) {
        if !fit(listed) {
            continue;
        }
        let (tmdb, facts) = match &identity {
            Identity::Found { tmdb, item } => {
                gathered.items.insert(listed.id, item.clone());
                (Some(*tmdb), facts.get(item).map_or(&none, |(f, _)| f))
            }
            Identity::Unknown => (None, &none),
            Identity::Unclear(why) => {
                let row = (listed.id, listed.name.clone(), why.clone());
                gathered.unclear.push(row);
                // Its IMDb number is one of those in doubt.
                continue;
            }
        };
        // Without either number the app cannot open it.
        if tmdb.is_none() && listed.imdb.is_none() {
            continue;
        }
        let mut cast: Vec<&String> = facts.cast.iter().collect();
        cast.sort_by_key(|name| std::cmp::Reverse(played.get(name.as_str()).copied()));
        let named = |ids: &mut dyn Iterator<Item = &String>, most: usize| -> Vec<String> {
            let names = ids.filter_map(|id| Some(labels.get(id)?.name.clone()));
            names.filter(|n| !n.is_empty()).take(most).collect()
        };
        let codes = facts.countries.iter().filter_map(|id| labels.get(id));
        let mut countries: Vec<String> = codes
            .map(|l| l.code.clone())
            .filter(|c| !c.is_empty())
            .collect();
        if countries.is_empty() && !listed.country.is_empty() {
            countries.push(listed.country.clone());
        }
        let own = plain_name(&listed.name);
        let aliases = facts.names.iter().filter(|n| plain_name(n) != own);
        let record = records.get(&listed.id);
        let summary = &listed.summary;
        let (overview, told, terms) = match record {
            Some(record) => (record.description.clone(), Told::Researched, record.terms()),
            None if summary.len() < 40 => (String::new(), Told::Facts, Vec::new()),
            None => {
                // Those asked about at the start were given terms by hand.
                let own = starters().iter().find(|s| Some(s.tmdb) == tmdb);
                let guessed = match own {
                    Some(starter) => starter.terms().iter().map(String::as_str).collect(),
                    None => traits::hinted(summary, GUESSED),
                };
                (
                    cut(summary, TOLD),
                    Told::Synopsis,
                    guessed.into_iter().map(str::to_owned).collect(),
                )
            }
        };
        gathered.shows.push(Show {
            maze: listed.id,
            tmdb,
            imdb: listed.imdb,
            name: listed.name.clone(),
            aliases: aliases.take(NAMES).cloned().collect(),
            premiered: listed.premiered.clone(),
            ended: listed.ended.clone(),
            status: listed.status.clone(),
            language: language_code(&listed.language).to_owned(),
            countries,
            runtime: listed.runtime,
            genres: genres(listed),
            form: listed.form.clone(),
            creators: named(&mut facts.creators.iter(), 4),
            cast: named(&mut cast.into_iter(), CAST),
            rating: listed.rating,
            fame: listed.fame,
            overview,
            told,
            traits: terms.into_iter().take(TERMS).collect(),
            signature: record.and_then(|r| r.signature.clone()),
        });
    }
    Ok(gathered)
}

/// People in fewer series than this tell nothing two of them share.
const PLAYED: usize = 3;

/// People and countries whose names are not known yet, those of the best
/// known series first.
pub fn nameless(store: &Store, gathered: &Gathered) -> Result<Vec<String>> {
    let (facts, labels) = (store.facts()?, store.labels()?);
    let mut order: Vec<&Show> = gathered.shows.iter().collect();
    order.sort_by_key(|s| std::cmp::Reverse(s.fame));
    let order: Vec<&Facts> = order
        .into_iter()
        .filter_map(|s| facts.get(gathered.items.get(&s.maze)?).map(|(f, _)| f))
        .collect();
    let mut played: HashMap<&String, usize> = HashMap::new();
    for name in order.iter().flat_map(|f| &f.cast) {
        *played.entry(name).or_default() += 1;
    }
    let countries = order.iter().flat_map(|f| &f.countries);
    let creators = order.iter().flat_map(|f| f.creators.iter().take(4));
    let cast = order.iter().flat_map(|f| &f.cast);
    let mut seen: HashSet<&String> = HashSet::new();
    Ok(countries
        .chain(creators)
        .chain(cast.filter(|c| played[c] >= PLAYED))
        .filter(|id| !labels.contains_key(*id) && seen.insert(id))
        .cloned()
        .collect())
}

/// The first sentences of a text that fit into `most` letters.
fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let start: String = text.chars().take(most).collect();
    match start.rfind(". ") {
        Some(end) if end > most / 3 => start[..=end].to_owned(),
        _ => {
            let end = start.rfind(' ').unwrap_or(start.len());
            format!("{}…", &start[..end])
        }
    }
}

/// What an encoder is given for a series, or nothing where there is no
/// more to go by than its facts, which count by themselves.
pub fn text(show: &Show, record: Option<&crate::research::Record>) -> Option<String> {
    let told = match record {
        Some(record) => record.told(),
        None if show.told == Told::Synopsis => show.overview.clone(),
        None => return None,
    };
    Some(format!("{}. {told}", show.genres.join(", ")))
}

/// Write the next index beside the active one. Nothing uses it yet.
pub fn stage(
    folder: &Folder,
    shows: &[Show],
    vectors: &HashMap<u32, Vec<f32>>,
    encoder: Option<(&str, usize)>,
    fresh: &str,
) -> Result<u64> {
    let newest = fs::read_dir(folder.0.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| f.path().file_stem()?.to_str()?.parse::<u64>().ok())
        .max();
    let version = newest.max(folder.active().active).unwrap_or(0) + 1;
    let about = IndexAbout {
        version,
        fresh: fresh.to_owned(),
        encoder: encoder.map_or(String::new(), |(name, _)| name.to_owned()),
        dims: encoder.map_or(0, |(_, dims)| dims),
        ..IndexAbout::default()
    };
    let none = Vec::new();
    let rows: Vec<Vec<f32>> = shows
        .iter()
        .map(|s| vectors.get(&s.maze).unwrap_or(&none).clone())
        .collect();
    Folder::write(&folder.index(version), &Index::pack(about, shows, &rows)?)?;
    Ok(version)
}

/// What a check of a staged index found.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Checked {
    pub shows: usize,
    pub with_tmdb: usize,
    pub with_synopsis: usize,
    pub researched: usize,
    pub with_creators: usize,
    pub with_vector: usize,
    pub bytes: u64,
    /// Why it may not be used.
    pub problems: Vec<String>,
}

/// Suggestions for made-up viewers who love well-known series of one kind:
/// what they get must be there, be new to them, and mostly be of that kind.
/// Says what is odd about them.
fn odd_suggestions(index: &Index) -> Result<Vec<String>> {
    let mut odd = Vec::new();
    for genre in ["Comedy", "Crime", "Science Fiction", "Fantasy"] {
        let of_kind = starters()
            .iter()
            .filter(|s| s.genres.iter().any(|g| g == genre));
        let history: Vec<Watched> = of_kind
            .filter(|s| index.find(s.key()).is_some())
            .take(5)
            .map(|s| {
                let mut title = Watched::new(s.key(), &s.name, Some(s.year));
                title.opinion = Some(Opinion::Loved);
                title
            })
            .collect();
        // A small index, as in tests, has too few to tell by.
        if history.len() < 5 {
            continue;
        }
        let exclude: HashSet<_> = history.iter().map(|t| t.key).collect();
        let request = Request {
            history: &history,
            exclude: &exclude,
            genres: &[],
            releases: &[],
            now_ms: jiff::Timestamp::now().as_millisecond(),
            format: Format::Series,
            explore: Explore::Never,
            shown: &HashMap::new(),
            films: &HashMap::new(),
            ratings: &HashMap::new(),
        };
        let shelves = shelves::from_index(
            index,
            None,
            &request,
            &HashMap::new(),
            &Weights::default(),
            shelves::Listed::default(),
            &|_| None,
        );
        let first = shelves.iter().find(|s| s.id == shelves::FOR_YOU);
        let keys = first.into_iter().flat_map(|s| s.choices.iter().take(20));
        let keys: Vec<_> = keys.map(|c| c.key).collect();
        let alike = keys.iter().filter_map(|k| index.find(*k));
        let alike = alike.filter(|i| index.show(*i).genres.iter().any(|g| g == genre));
        let alike = alike.count();
        if keys.len() < 20 || keys.iter().any(|k| exclude.contains(k)) || alike < 10 {
            odd.push(format!(
                "who loves {genre} gets {} series, {alike} of that kind",
                keys.len()
            ));
        }
    }
    Ok(odd)
}

/// Check a staged index by itself and against the one in use.
pub fn check(folder: &Folder, version: u64) -> Result<Checked> {
    let path = folder.index(version);
    let index = Index::open(&path)?;
    let shows = index.shows();
    let count = |what: &dyn Fn(usize) -> bool| (0..shows.len()).filter(|i| what(*i)).count();
    let mut checked = Checked {
        shows: shows.len(),
        with_tmdb: count(&|i| shows[i].tmdb.is_some()),
        with_synopsis: count(&|i| shows[i].told != Told::Facts),
        researched: index.about().researched,
        with_creators: count(&|i| !shows[i].creators.is_empty()),
        with_vector: count(&|i| index.has_vector(i)),
        bytes: fs::metadata(&path)?.len(),
        problems: Vec::new(),
    };
    let mut wrong = |fine: bool, what: String| {
        if !fine {
            checked.problems.push(what);
        }
    };
    wrong(!shows.is_empty(), "it is empty".into());
    let mut seen = HashSet::new();
    let twice = shows
        .iter()
        .filter(|s| !seen.insert(("maze", u64::from(s.maze))));
    wrong(twice.count() == 0, "a series is in it twice".into());
    let twice = shows
        .iter()
        .filter_map(|s| s.tmdb)
        .filter(|t| !seen.insert(("tmdb", *t)));
    wrong(twice.count() == 0, "two series have one TMDB number".into());
    let term = |s: &Show| s.traits.iter().all(|t| traits::find(t).is_some());
    wrong(
        shows.iter().all(term),
        "a term is not of the vocabulary".into(),
    );
    wrong(
        shows.iter().all(|s| !s.name.is_empty() && s.maze > 0),
        "a series has no name or source".into(),
    );
    if index.about().dims > 0 {
        let told = checked.with_synopsis;
        wrong(
            checked.with_vector * 100 >= told * 95,
            format!(
                "only {} of {told} descriptions have a vector",
                checked.with_vector
            ),
        );
    }
    let odd = odd_suggestions(&index)?;
    wrong(odd.is_empty(), odd.join("; "));
    if let Some(old) = folder.active().active.filter(|v| *v != version) {
        // One that cannot be read is no reason to keep it.
        if let Ok(old) = Index::open(&folder.index(old)) {
            wrong(
                shows.len() * 100 >= old.shows().len() * 97,
                format!(
                    "it has {} series, and the one in use {}",
                    shows.len(),
                    old.shows().len()
                ),
            );
            wrong(
                index.about().researched >= old.about().researched,
                "it has lost researched descriptions".into(),
            );
            let before = old.shows().iter().filter(|s| s.tmdb.is_some()).count();
            wrong(
                checked.with_tmdb * 100 >= before * 97,
                "it has lost many TMDB numbers".into(),
            );
        }
    }
    Ok(checked)
}

pub fn must_pass(checked: &Checked) -> Result<()> {
    ensure!(
        checked.problems.is_empty(),
        "The new index was not put to use: {}",
        checked.problems.join("; ")
    );
    Ok(())
}

/// TVmaze calls "Adult" both what is made to arouse and what is only not for
/// children, such as The Boys.
fn erotic(genres: &[String]) -> bool {
    let has = |name: &str| genres.iter().any(|g| g == name);
    has("Adult") && (genres.len() == 1 || has("Romance") || has("Anime"))
}
