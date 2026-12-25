//! The index of series: every series the catalog knows, with what each is
//! and a vector of what it is about. `torflix-catalog` writes the file, and
//! the app only reads it, so nothing here needs a network or an encoder.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result, bail, ensure};
use safetensors::Dtype;
use safetensors::tensor::TensorView;
use serde::{Deserialize, Serialize};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::date_ms;
use torflix_core::policy::suggest::Key;

use crate::Described;
use crate::blend::side_by_side;
use crate::features::Features;
use crate::kinds;
use crate::likeness::{self, Common};
use crate::model::{Reader, Small, Table};
use crate::subjects::KINDS;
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
    /// What series of a term that may be said aloud have in common.
    typical: HashMap<&'static str, Small>,
    /// Per series, how much it is like what most people look at.
    hubs: Vec<f32>,
    /// Per series, of what finer kinds it is.
    finer: Vec<&'static [kinds::Kind]>,
    /// Per series, which of [`KINDS`] it is about for certain, by their
    /// places as bits, once that was asked for: see [`Self::sure`].
    sure: Vec<AtomicU32>,
    /// Per series: when it began, in milliseconds.
    pub(crate) began: Vec<Option<i64>>,
    pub(crate) languages: Kinds,
    pub(crate) forms: Kinds,
    /// How many of the well-known series are of each genre.
    pub(crate) of_genre: HashMap<String, usize>,
}

/// Something each series has one of, by number: its language, or its form.
pub(crate) struct Kinds {
    pub names: Vec<String>,
    /// Per series.
    pub of: Vec<u16>,
    /// Per kind, how much of what most people watch is of it, all of them 1
    /// together.
    pub usual: Vec<f32>,
}

impl Kinds {
    fn of(shows: &[Show], own: impl Fn(&Show) -> &str) -> Self {
        let mut numbers: HashMap<&str, u16> = HashMap::new();
        let of: Vec<u16> = shows
            .iter()
            .map(|show| {
                let next = numbers.len() as u16;
                *numbers.entry(own(show)).or_insert(next)
            })
            .collect();
        let mut names = vec![String::new(); numbers.len()];
        for (name, number) in &numbers {
            names[usize::from(*number)] = (*name).to_owned();
        }
        let mut usual = vec![0f32; numbers.len()];
        let known = || shows.iter().zip(&of).filter(|(show, _)| show.fame >= 90);
        let all = known().count().max(1) as f32;
        known().for_each(|(_, kind)| usual[usize::from(*kind)] += 1. / all);
        Self { names, of, usual }
    }
}

/// How near a series is at least to what is typical of a term for the term
/// to be what it is about, and not a word in passing. Half of the series
/// whose synopsis has the word are not.
const TYPICAL: f32 = 0.38;

/// From how much on a series is one that nearly everybody knows of.
const FAMOUS: u8 = 97;

/// The middle of the series that each term is told of.
fn typical(shows: &[Show], vectors: &Table, dims: usize) -> HashMap<&'static str, Small> {
    let mut sums: HashMap<&'static str, Vec<f32>> = crate::traits::said_aloud()
        .map(|term| (term, vec![0.; dims]))
        .collect();
    for (at, show) in shows.iter().enumerate() {
        for term in &show.traits {
            if let Some(sum) = sums.get_mut(term.as_str()) {
                vectors.add(at, 1., sum);
            }
        }
    }
    let one = |(term, sum)| (term, Small::of(&crate::model::unit(sum)));
    sums.into_iter().map(one).collect()
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        let size = std::fs::metadata(path)
            .with_context(|| format!("Cannot read {}", path.display()))?
            .len();
        ensure!(size < LARGEST, "This file is too large to be an index");
        Self::parse(File::open(path).context("Cannot read the index")?)
    }

    pub fn read(bytes: &[u8]) -> Result<Self> {
        Self::parse(Cursor::new(bytes))
    }

    fn parse(from: impl Read + Seek) -> Result<Self> {
        const OTHER: &str = "This file is not a Torflix index of series";
        let reader = Reader::new(from).context(OTHER)?;
        match reader.fact("format") {
            FORMAT => {}
            other if other.starts_with("torflix-index-") => {
                bail!("This index is for another version of Torflix")
            }
            _ => bail!(OTHER),
        }
        let about: IndexAbout = serde_json::from_str(reader.fact("about"))
            .ok()
            .context("The index does not say what it is")?;
        let shows: Vec<Show> = reader.json("shows").context("The index cannot be read")?;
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
        let mut of_genre: HashMap<String, usize> = HashMap::new();
        for genre in shows
            .iter()
            .filter(|s| s.fame >= 80)
            .flat_map(|s| &s.genres)
        {
            *of_genre.entry(genre.clone()).or_default() += 1;
        }
        let numbered = shows.iter().enumerate();
        let mut famous = vec![0.; about.dims];
        if let Some(vectors) = &vectors {
            let some = shows.iter().enumerate().filter(|(_, s)| s.fame >= FAMOUS);
            some.for_each(|(at, _)| vectors.add(at, 1., &mut famous));
        }
        let famous = Small::of(&crate::model::unit(famous));
        let hubs = match &vectors {
            Some(vectors) if !famous.is_empty() => {
                side_by_side(shows.len(), |at| vectors.dot_small(at, &famous))
            }
            _ => vec![0.; shows.len()],
        };
        let typical = match &vectors {
            Some(vectors) => typical(&shows, vectors, about.dims),
            None => HashMap::new(),
        };
        Self {
            by_key: numbered
                .clone()
                .filter_map(|(i, s)| Some((s.key()?, i)))
                .collect(),
            by_imdb: numbered.filter_map(|(i, s)| Some((s.imdb?, i))).collect(),
            by_name,
            began: shows
                .iter()
                .map(|s| s.premiered.as_deref().and_then(date_ms))
                .collect(),
            languages: Kinds::of(&shows, |s| &s.language),
            forms: Kinds::of(&shows, |s| &s.form),
            of_genre,
            features: Features::of(&shows),
            about,
            sure: shows.iter().map(|_| AtomicU32::new(0)).collect(),
            finer: shows.iter().map(likeness::kinds_of).collect(),
            shows,
            vectors,
            typical,
            hubs,
        }
    }

    /// The series of a name that is spelled as [`plain_name`] does.
    pub(crate) fn of_name<'a>(&'a self, plain: &str) -> impl Iterator<Item = usize> + use<'a> {
        let same = self.by_name.get(plain).into_iter().flatten();
        same.map(|i| *i as usize)
    }

    /// How alike two series are by all that is known of what they are: 1 is
    /// enough to say so.
    pub fn alike(&self, a: usize, b: usize) -> f32 {
        let (one, two) = (&self.shows[a], &self.shows[b]);
        let common = Common {
            about: self.near(a, b) - 0.45 * (self.like_most(a) + self.like_most(b)),
            sure: (self.sure(a) & self.sure(b)).count_ones() as usize,
            kinds: kinds::common(self.finer[a], self.finer[b]),
        };
        likeness::series(&common, one, two)
    }

    /// What a series is about for certain.
    pub(crate) fn subjects(&self, at: usize) -> Vec<&'static str> {
        let written = self.shows[at].key().map_or(&[][..], crate::subjects::of);
        let known = |t: &String| Some(crate::traits::TERMS[crate::traits::find(t)?].id);
        let own = self.shows[at].traits.iter().filter_map(known);
        let own = own.filter(|t| !written.contains(t) && self.is_about(at, t));
        written.iter().copied().chain(own).collect()
    }

    /// Whether a series is told with a term, and not only in passing.
    pub(crate) fn leans_to(&self, at: usize, term: &str) -> bool {
        const NEAR: f32 = 0.25;
        let near = self.typical.get(term).map(|typical| self.like(at, typical));
        let said = self.shows[at].traits.iter().any(|t| t == term);
        said && near.is_none_or(|near| near >= NEAR)
    }

    /// Which of [`KINDS`] a series is about for certain, as bits. Two series
    /// are compared thousands of times for one Home, so it is kept.
    fn sure(&self, at: usize) -> u32 {
        const TOLD: u32 = 1 << 31;
        let known = self.sure[at].load(Ordering::Relaxed);
        if known & TOLD != 0 {
            return known & !TOLD;
        }
        let own = &self.shows[at].traits;
        let kinds = KINDS.iter().enumerate();
        let kinds = kinds.filter(|(_, t)| own.iter().any(|o| o == *t) && self.is_about(at, t));
        let sure = kinds.fold(0, |sure, (bit, _)| sure | 1 << bit);
        self.sure[at].store(sure | TOLD, Ordering::Relaxed);
        sure
    }

    /// Whether a term is certain enough to be said of a series: it was
    /// researched, or its synopsis is all about it.
    pub(crate) fn is_about(&self, at: usize, term: &str) -> bool {
        /// Terms of a researched series that are central to it.
        const CENTRAL: usize = 6;
        let show = &self.shows[at];
        if show.told == Told::Researched {
            return show.traits.iter().take(CENTRAL).any(|t| t == term);
        }
        let near = |term: &str| self.typical.get(term).map_or(0., |v| self.like(at, v));
        let own = near(term);
        let others = show.traits.iter().filter(|t| *t != term);
        show.traits.iter().any(|t| t == term)
            && crate::traits::plain(term, &show.genres)
            && own >= TYPICAL
            // What it is about most, of all that its synopsis has words for.
            && others.map(|t| near(t)).all(|other| own >= other - 0.05)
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
        let same: Vec<usize> = self.of_name(&plain_name(name)).collect();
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

    /// How much a series is like what most people look at. Some are a little
    /// like everything, and no taste in particular speaks for those.
    pub(crate) fn like_most(&self, at: usize) -> f32 {
        self.hubs[at]
    }

    /// How alike a series and a direction are, from -1 to 1.
    pub(crate) fn like(&self, at: usize, direction: &Small) -> f32 {
        let vectors = self.vectors.as_ref();
        vectors.map_or(0., |vectors| vectors.dot_small(at, direction))
    }

    /// How alike two series are by what they are about, from -1 to 1. One
    /// without a description is like none.
    pub(crate) fn near(&self, a: usize, b: usize) -> f32 {
        let vectors = self.vectors.as_ref();
        vectors.map_or(0., |vectors| vectors.dot_rows(a, b))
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
        assert!((index.near(0, 0) - 1.).abs() < 0.02);
        assert!((index.like(0, &Small::of(&index.vector(0))) - 1.).abs() < 0.02);
        assert!(index.near(0, 1) < 0. && index.near(0, 2) == 0.);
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
