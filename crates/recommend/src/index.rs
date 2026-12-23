//! The index of series: every series the catalog knows, with what each is
//! and a vector of what it is about. `torflix-catalog` writes the file, and
//! the app only reads it, so nothing here needs a network or an encoder.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use safetensors::tensor::TensorView;
use safetensors::{Dtype, SafeTensors};
use serde::{Deserialize, Serialize};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;

use crate::Described;
use crate::features::Features;
use crate::model::{Reader, Table};
use crate::words::plain_name;

/// The layout this version reads.
pub const FORMAT: &str = "torflix-index-1";
/// No index of every series ever made comes near this.
const LARGEST: u64 = 1 << 30;

/// Where the description of a series comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Told {
    /// A name and facts, and no more.
    #[default]
    Facts,
    /// A synopsis, with terms guessed from its words.
    Synopsis,
    /// Researched and written for Torflix.
    Researched,
}

/// One series.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Show {
    pub maze: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb: Option<u64>,
    /// 5753856 for tt5753856.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imdb: Option<u32>,
    pub name: String,
    /// Other names it goes by, its original one first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// YYYY-MM-DD.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub premiered: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
    pub status: String,
    /// ISO 639-1, or empty.
    pub language: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<String>,
    /// Minutes of an episode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<u32>,
    /// As Torflix names them.
    pub genres: Vec<String>,
    /// "Scripted", "Animation", "Reality"…
    pub form: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub creators: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cast: Vec<String>,
    /// From 1 to 10, by TVmaze's users.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f32>,
    /// How much it is looked at on TVmaze, from 0 to 100.
    pub fame: u8,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub overview: String,
    pub told: Told,
    /// Terms of [`crate::traits`], the most telling first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<String>,
    /// What sets it apart, as a reason says it: "uneasy office humor".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl Show {
    pub fn key(&self) -> Option<Key> {
        self.tmdb.map(|id| (TitleKind::Series, id))
    }

    pub fn year(&self) -> Option<i32> {
        self.premiered.as_deref()?.get(..4)?.parse().ok()
    }

    /// As the recommendation model wants a title told.
    pub fn described(&self) -> Described {
        Described {
            overview: self.overview.clone(),
            genres: self.genres.clone(),
            makers: self.creators.clone(),
            cast: self.cast.clone(),
            language: self.language.clone(),
            year: self.year(),
        }
    }

    /// Its page on TVmaze, which must be credited.
    pub fn page(&self) -> String {
        format!("https://www.tvmaze.com/shows/{}", self.maze)
    }
}

/// What an index says of itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexAbout {
    /// Counts up with each one built.
    pub version: u64,
    /// The day its sources were read to the end, "2026-12-22".
    pub fresh: String,
    pub shows: usize,
    pub researched: usize,
    /// What made the vectors, such as "bge-small-en-v1.5". Two indexes with
    /// other encoders have nothing to do with each other.
    pub encoder: String,
    pub dims: usize,
    pub vocabulary: u32,
}

pub struct Index {
    about: IndexAbout,
    shows: Vec<Show>,
    by_key: HashMap<Key, usize>,
    by_imdb: HashMap<u32, usize>,
    by_name: HashMap<String, Vec<u32>>,
    vectors: Option<Table>,
    features: Features,
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        let size = std::fs::metadata(path)
            .with_context(|| format!("Cannot read {}", path.display()))?
            .len();
        ensure!(size < LARGEST, "This file is too large to be an index");
        Self::read(&std::fs::read(path).context("Cannot read the index")?)
    }

    pub fn read(bytes: &[u8]) -> Result<Self> {
        const OTHER: &str = "This file is not a Torflix index of series";
        let (_, header) = SafeTensors::read_metadata(bytes).context(OTHER)?;
        let facts = header.metadata().clone().unwrap_or_default();
        match facts.get("format").map(String::as_str).unwrap_or_default() {
            FORMAT => {}
            other if other.starts_with("torflix-index-") => {
                bail!("This index is for another version of Torflix")
            }
            _ => bail!(OTHER),
        }
        let about: IndexAbout = facts
            .get("about")
            .and_then(|a| serde_json::from_str(a).ok())
            .context("The index does not say what it is")?;
        let reader = Reader(SafeTensors::deserialize(bytes).context(OTHER)?);
        let shows: Vec<Show> = serde_json::from_slice(reader.bytes("shows", Dtype::U8)?)
            .context("The index cannot be read")?;
        ensure!(shows.len() == about.shows, "The index is not complete");
        let vectors = match about.dims {
            0 => None,
            dims => Some(reader.table("vector", shows.len(), dims)?),
        };
        Ok(Self::of(about, shows, vectors))
    }

    fn of(about: IndexAbout, shows: Vec<Show>, vectors: Option<Table>) -> Self {
        let mut by_name: HashMap<String, Vec<u32>> = HashMap::new();
        for (i, show) in shows.iter().enumerate() {
            let mut names: Vec<String> = std::iter::once(&show.name)
                .chain(&show.aliases)
                .map(|n| plain_name(n))
                .filter(|n| !n.is_empty())
                .collect();
            names.sort_unstable();
            names.dedup();
            for name in names {
                by_name.entry(name).or_default().push(i as u32);
            }
        }
        let numbered = shows.iter().enumerate();
        Self {
            by_key: numbered
                .clone()
                .filter_map(|(i, s)| Some((s.key()?, i)))
                .collect(),
            by_imdb: numbered.filter_map(|(i, s)| Some((s.imdb?, i))).collect(),
            by_name,
            features: Features::of(&shows),
            about,
            shows,
            vectors,
        }
    }

    /// The file of an index. A vector is as long as `about.dims`, or empty
    /// for a series there is nothing to say of. Each is taken from the mean
    /// of all and made one long, so that two are alike by what sets them
    /// apart from the rest.
    pub fn pack(mut about: IndexAbout, shows: &[Show], vectors: &[Vec<f32>]) -> Result<Vec<u8>> {
        ensure!(
            shows.len() == vectors.len(),
            "There is not a vector for each series"
        );
        let dims = about.dims;
        ensure!(
            vectors.iter().all(|v| v.is_empty() || v.len() == dims),
            "The vectors are not all of one encoder"
        );
        about.shows = shows.len();
        about.researched = shows.iter().filter(|s| s.told == Told::Researched).count();
        about.vocabulary = crate::traits::VOCABULARY;
        let mut usual = vec![0f32; dims];
        let some = vectors.iter().filter(|v| !v.is_empty());
        let count = some.clone().count().max(1) as f32;
        for vector in some {
            usual
                .iter_mut()
                .zip(vector)
                .for_each(|(u, v)| *u += v / count);
        }
        let mut value = vec![0u8; shows.len() * dims];
        let mut scale = vec![0f32; shows.len()];
        for (i, vector) in vectors.iter().enumerate().filter(|(_, v)| !v.is_empty()) {
            let apart: Vec<f32> = vector.iter().zip(&usual).map(|(v, u)| v - u).collect();
            let apart = crate::model::unit(apart);
            let most = apart.iter().fold(1e-12f32, |m, v| m.max(v.abs()));
            scale[i] = most / 127.;
            for (at, v) in apart.iter().enumerate() {
                value[i * dims + at] = (v / scale[i]).round() as i8 as u8;
            }
        }
        let scale: Vec<u8> = scale.iter().flat_map(|s| s.to_le_bytes()).collect();
        let text = serde_json::to_vec(shows)?;
        let mut tensors = vec![(
            "shows",
            TensorView::new(Dtype::U8, vec![text.len()], &text)?,
        )];
        if dims > 0 {
            let n = shows.len();
            tensors.push(("vector", TensorView::new(Dtype::I8, vec![n, dims], &value)?));
            tensors.push((
                "vector.scale",
                TensorView::new(Dtype::F32, vec![n], &scale)?,
            ));
        }
        let facts = HashMap::from([
            ("format".to_owned(), FORMAT.to_owned()),
            ("about".to_owned(), serde_json::to_string(&about)?),
        ]);
        Ok(safetensors::serialize(tensors, Some(facts))?)
    }

    pub fn about(&self) -> &IndexAbout {
        &self.about
    }

    pub fn shows(&self) -> &[Show] {
        &self.shows
    }

    pub fn show(&self, at: usize) -> &Show {
        &self.shows[at]
    }

    pub fn find(&self, key: Key) -> Option<usize> {
        self.by_key.get(&key).copied()
    }

    pub fn find_imdb(&self, number: u32) -> Option<usize> {
        self.by_imdb.get(&number).copied()
    }

    /// Series that go by a name. Services disagree on the year by one. More
    /// than one means that nobody can tell which is meant.
    pub fn named(&self, name: &str, year: Option<i32>) -> Vec<usize> {
        let same = self.by_name.get(&plain_name(name)).into_iter().flatten();
        let same: Vec<usize> = same.map(|i| *i as usize).collect();
        let Some(year) = year else { return same };
        let away = |i: &usize| self.shows[*i].year().map_or(9, |y| (y - year).abs());
        let near =
            |most| -> Vec<usize> { same.iter().copied().filter(|i| away(i) <= most).collect() };
        match near(0) {
            exact if exact.is_empty() => near(1),
            exact => exact,
        }
    }

    /// Series whose name has `text` in it, the best known first.
    pub fn search(&self, text: &str, most: usize) -> Vec<usize> {
        let text = plain_name(text);
        if text.is_empty() {
            return Vec::new();
        }
        let named = self.by_name.iter().filter(|(name, _)| name.contains(&text));
        let mut found: Vec<usize> = named
            .flat_map(|(_, at)| at.iter().map(|i| *i as usize))
            .collect();
        found.sort_by_key(|i| (std::cmp::Reverse(self.shows[*i].fame), *i));
        found.dedup();
        found.truncate(most);
        found
    }

    pub(crate) fn features(&self) -> &Features {
        &self.features
    }

    /// Whether it has a vector to be compared by.
    pub fn has_vector(&self, at: usize) -> bool {
        self.vectors.as_ref().is_some_and(|v| v.scale(at) > 0.)
    }

    pub(crate) fn vector(&self, at: usize) -> Vec<f32> {
        let Some(vectors) = &self.vectors else {
            return Vec::new();
        };
        let mut out = vec![0.; self.about.dims];
        vectors.add(at, 1., &mut out);
        out
    }

    /// How alike a series and a direction are, from -1 to 1.
    pub(crate) fn like(&self, at: usize, direction: &[f32]) -> f32 {
        match &self.vectors {
            Some(vectors) if !direction.is_empty() => vectors.dot(at, direction),
            _ => 0.,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn show(maze: u32, name: &str, premiered: &str, genres: &[&str]) -> Show {
        Show {
            maze,
            tmdb: Some(u64::from(maze) + 1000),
            imdb: Some(maze + 5000),
            name: name.into(),
            premiered: Some(premiered.into()),
            status: "Ended".into(),
            language: "en".into(),
            genres: genres.iter().map(|g| (*g).to_owned()).collect(),
            form: "Scripted".into(),
            overview: format!("What {name} is about, in a sentence long enough to be of use."),
            told: Told::Synopsis,
            fame: 50,
            ..Show::default()
        }
    }

    pub fn index(shows: &[Show], vectors: &[Vec<f32>]) -> Index {
        let about = IndexAbout {
            version: 1,
            fresh: "2026-12-01".into(),
            encoder: "made-up".into(),
            dims: vectors.iter().map(Vec::len).max().unwrap_or(0),
            ..IndexAbout::default()
        };
        Index::read(&Index::pack(about, shows, vectors).unwrap()).unwrap()
    }

    #[test]
    fn an_index_reads_as_it_was_written() {
        let mut dark = show(1, "Dark", "2017-12-01", &["Crime", "Mystery"]);
        dark.aliases = vec!["Dunkel".into()];
        let shows = [
            dark,
            show(2, "Coastline", "2019-01-01", &["Drama"]),
            Show::default(),
        ];
        let index = index(&shows, &[vec![1., 0.2], vec![0., 1.], vec![]]);
        assert_eq!(index.shows(), shows);
        assert_eq!((index.about().shows, index.about().dims), (3, 2));
        assert_eq!(index.find((TitleKind::Series, 1001)), Some(0));
        assert_eq!(index.find((TitleKind::Movie, 1001)), None);
        assert_eq!(index.find_imdb(5002), Some(1));
        assert!(index.has_vector(0) && !index.has_vector(2));
        assert!((index.like(0, &index.vector(0)) - 1.).abs() < 0.02);
        assert!(index.like(0, &index.vector(1)) < 0.);
    }

    #[test]
    fn names_that_several_go_by_are_not_guessed_between() {
        let mut other = show(3, "Shameless", "2011-01-09", &["Drama"]);
        other.aliases = vec!["Shameless US".into()];
        let shows = [
            show(1, "Shameless", "2004-01-13", &["Drama"]),
            other,
            show(4, "Ragnarök", "2020-01-31", &["Fantasy"]),
        ];
        let index = index(&shows, &[vec![], vec![], vec![]]);
        assert_eq!(index.named("shameless", None).len(), 2);
        assert_eq!(index.named("Shameless", Some(2012)), [1]);
        assert_eq!(index.named("Shameless", Some(2004)), [0]);
        assert_eq!(index.named("Shameless", Some(2008)), Vec::<usize>::new());
        assert_eq!(index.named("Ragnarok", None), [2]);
        assert_eq!(index.named("Shameless (US)", None), [1]);
    }

    #[test]
    fn a_file_that_is_no_index_is_refused() {
        let why = |bytes: &[u8]| Index::read(bytes).err().unwrap().to_string();
        assert!(why(b"").contains("not a Torflix index"));
        assert!(why(crate::model::tests::TINY).contains("not a Torflix index"));
        let about = IndexAbout {
            dims: 2,
            ..IndexAbout::default()
        };
        let shows = [show(1, "A", "2020-01-01", &[])];
        let good = Index::pack(about.clone(), &shows, &[vec![1., 0.]]).unwrap();
        assert!(why(&good[..good.len() - 3]).contains("not a Torflix index"));
        let at = good
            .windows(15)
            .position(|w| w == b"torflix-index-1")
            .unwrap();
        let mut other = good.clone();
        other[at + 14] = b'7';
        assert!(why(&other).contains("another version"));
        // Vectors of two encoders never end up in one index.
        let two = [shows[0].clone(), show(2, "B", "2020-01-01", &[])];
        let mixed = Index::pack(about, &two, &[vec![1., 0.], vec![1., 0., 0.]]);
        assert!(mixed.unwrap_err().to_string().contains("one encoder"));
    }
}
