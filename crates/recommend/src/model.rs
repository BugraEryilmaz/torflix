//! The recommendation model: a file the viewer chooses, read once and asked
//! what a whole history says of every title it knows.
//!
//! Two models speak in it. The networks read the history as one point among
//! the titles and score all of them from there; the linear one adds up what
//! each title of the history says of each other title, which also tells why
//! a title is suggested. `tools/recommender` trains both and writes the file,
//! in the safetensors layout, with every table in 8 bits.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result, bail, ensure};
use safetensors::Dtype;
use safetensors::tensor::Metadata;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Part, Says, weigh};

use crate::words::{parts, plain_name};

/// The layout this version reads. It changes when an older Torflix could
/// not make sense of a newer file.
const FORMAT: &str = "torflix-recommender-1";
/// No model comes near this. It keeps a wrong file from filling the memory.
const LARGEST: u64 = 1 << 30;
/// The groups a title's features come in: genre, kind, era, language, who
/// made it and who is in it.
const GROUPS: usize = 6;

/// A direction in 8 bits like the rows of a [`Table`], to compare it with
/// many of them: whole numbers are several times as fast.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Small {
    scale: f32,
    value: Vec<i8>,
}

impl Small {
    pub(crate) fn of(x: &[f32]) -> Self {
        let most = x.iter().fold(0f32, |most, v| most.max(v.abs()));
        let scale = (most / 127.).max(1e-12);
        Self {
            scale,
            value: x.iter().map(|v| (v / scale).round() as i8).collect(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.value.iter().all(|v| *v == 0)
    }
}

/// The products of two rows of whole numbers, summed.
fn dot_small(a: &[i8], b: &[i8]) -> f32 {
    let mut sums = [0i32; 16];
    let ((some, rest), (others, last)) = (a.as_chunks::<16>(), b.as_chunks::<16>());
    for (a, b) in some.iter().zip(others) {
        for i in 0..16 {
            sums[i] += i32::from(i16::from(a[i]) * i16::from(b[i]));
        }
    }
    let tail = rest.iter().zip(last);
    let tail: i32 = tail.map(|(a, b)| i32::from(*a) * i32::from(*b)).sum();
    (sums.iter().sum::<i32>() + tail) as f32
}

/// A table in 8 bits, with a scale for each row.
pub(crate) struct Table {
    width: usize,
    scale: Vec<f32>,
    value: Vec<i8>,
}

impl Table {
    pub(crate) fn scale(&self, row: usize) -> f32 {
        self.scale[row]
    }

    fn rows(&self) -> usize {
        self.scale.len()
    }

    fn row(&self, row: usize) -> &[i8] {
        &self.value[row * self.width..(row + 1) * self.width]
    }

    /// Add `weight` times a row to `out`.
    pub(crate) fn add(&self, row: usize, weight: f32, out: &mut [f32]) {
        let weight = weight * self.scale[row];
        for (out, v) in out.iter_mut().zip(self.row(row)) {
            *out += weight * f32::from(*v);
        }
    }

    pub(crate) fn dot(&self, row: usize, x: &[f32]) -> f32 {
        // Eight sums at once, which the compiler turns into one instruction.
        let mut sums = [0f32; 8];
        let row_values = self.row(row);
        let (some, rest) = row_values.as_chunks::<8>();
        let (xs, x_rest) = x.as_chunks::<8>();
        for (v, x) in some.iter().zip(xs) {
            for i in 0..8 {
                sums[i] += f32::from(v[i]) * x[i];
            }
        }
        let tail: f32 = rest
            .iter()
            .zip(x_rest)
            .map(|(v, x)| f32::from(*v) * x)
            .sum();
        (sums.iter().sum::<f32>() + tail) * self.scale[row]
    }

    /// The same for a direction in 8 bits.
    pub(crate) fn dot_small(&self, row: usize, x: &Small) -> f32 {
        dot_small(self.row(row), &x.value) * self.scale[row] * x.scale
    }

    /// The same for two rows of the table.
    pub(crate) fn dot_rows(&self, a: usize, b: usize) -> f32 {
        dot_small(self.row(a), self.row(b)) * self.scale[a] * self.scale[b]
    }

    /// Each row times `x`, plus its bias.
    fn times(&self, x: &[f32], bias: &[f32]) -> Vec<f32> {
        (0..self.rows()).map(|r| self.dot(r, x) + bias[r]).collect()
    }

    /// `x` times the table: its rows, weighed by `x`.
    fn across(&self, x: &[f32]) -> Vec<f32> {
        let mut out = vec![0.; self.width];
        for (row, weight) in x.iter().enumerate() {
            self.add(row, *weight, &mut out);
        }
        out
    }
}

/// A file of tensors in the safetensors layout. Each is read when it is asked
/// for, straight to where it stays, so the file is never held beside what
/// was made of it.
pub(crate) struct Reader<'a> {
    from: RefCell<Box<dyn Source + 'a>>,
    /// Where the tensors begin, after the header.
    start: u64,
    header: Metadata,
}

trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

impl<'a> Reader<'a> {
    pub(crate) fn new(mut from: impl Read + Seek + 'a) -> Result<Self> {
        let size = from.seek(SeekFrom::End(0))?;
        from.rewind()?;
        let mut length = [0; 8];
        from.read_exact(&mut length)?;
        let length = u64::from_le_bytes(length);
        ensure!(length <= size.saturating_sub(8), "The file is cut short");
        let mut header = vec![0; length as usize];
        from.read_exact(&mut header)?;
        // It checks that the tensors follow each other without a gap.
        let header: Metadata = serde_json::from_slice(&header)?;
        let start = 8 + length;
        ensure!(
            start.checked_add(header.data_len() as u64) == Some(size),
            "The file is not as long as it says"
        );
        Ok(Self {
            from: RefCell::new(Box::new(from)),
            start,
            header,
        })
    }

    /// What the file says of itself, or nothing.
    pub(crate) fn fact(&self, name: &str) -> &str {
        let facts = self.header.metadata().as_ref();
        facts
            .and_then(|f| f.get(name))
            .map(String::as_str)
            .unwrap_or_default()
    }

    /// Go to a tensor: how long it is.
    fn find(&self, name: &str, kind: Dtype) -> Result<usize> {
        let tensor = self
            .header
            .info(name)
            .with_context(|| format!("The file has no {name}"))?;
        ensure!(tensor.dtype == kind, "{name} is of the wrong type");
        let (from, to) = tensor.data_offsets;
        let at = SeekFrom::Start(self.start + from as u64);
        self.from.borrow_mut().seek(at)?;
        Ok(to - from)
    }

    pub(crate) fn bytes(&self, name: &str, kind: Dtype) -> Result<Vec<u8>> {
        let mut bytes = vec![0; self.find(name, kind)?];
        let mut file = self.from.borrow_mut();
        file.read_exact(&mut bytes)
            .with_context(|| format!("Cannot read {name}"))?;
        Ok(bytes)
    }

    /// What a tensor of JSON says, made as it is read.
    pub(crate) fn json<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        let length = self.find(name, Dtype::U8)?;
        let mut file = self.from.borrow_mut();
        let text = BufReader::with_capacity(1 << 18, (&mut **file).take(length as u64));
        Ok(serde_json::from_reader(text)?)
    }

    pub(crate) fn floats(&self, name: &str, count: usize) -> Result<Vec<f32>> {
        let bytes = self.bytes(name, Dtype::F32)?;
        let (words, _) = bytes.as_chunks::<4>();
        let values: Vec<f32> = words.iter().map(|b| f32::from_le_bytes(*b)).collect();
        ensure!(values.len() == count, "{name} is of the wrong size");
        ensure!(
            values.iter().all(|v| v.is_finite()),
            "{name} is not made of numbers"
        );
        Ok(values)
    }

    fn numbers(&self, name: &str) -> Result<Vec<u32>> {
        let bytes = self.bytes(name, Dtype::U32)?;
        let (words, _) = bytes.as_chunks::<4>();
        Ok(words.iter().map(|b| u32::from_le_bytes(*b)).collect())
    }

    /// Collected in place: the bytes read are the numbers kept.
    fn signed(&self, name: &str) -> Result<Vec<i8>> {
        let bytes = self.bytes(name, Dtype::I8)?;
        Ok(bytes.into_iter().map(|b| b as i8).collect())
    }

    pub(crate) fn table(&self, name: &str, rows: usize, width: usize) -> Result<Table> {
        let value = self.signed(name)?;
        ensure!(value.len() == rows * width, "{name} is of the wrong size");
        Ok(Table {
            width,
            scale: self.floats(&format!("{name}.scale"), rows)?,
            value,
        })
    }

    /// Texts, one after the other, with where each starts.
    fn texts(&self, name: &str, count: usize) -> Result<Vec<String>> {
        let bytes = self.bytes(name, Dtype::U8)?;
        let all = std::str::from_utf8(&bytes).with_context(|| format!("{name} is not text"))?;
        // Counted before any is copied: a damaged file may have millions.
        ensure!(
            all.split('\n').count() == count,
            "{name} is of the wrong size"
        );
        Ok(all.split('\n').map(str::to_owned).collect())
    }
}

struct Block {
    norm: Vec<f32>,
    wide: Table,
    wide_bias: Vec<f32>,
    back: Table,
    back_bias: Vec<f32>,
}

/// How a network turns a title's content into a point.
struct Teller {
    story: Table,
    feature: Table,
}

struct Net {
    /// Each title as watched, by its rating, and as watched lately.
    read: [Table; 3],
    score: Table,
    bias: Vec<f32>,
    told_in: Teller,
    told_out: Teller,
    /// Content by its rating, and lately.
    turn: [Table; 2],
    bias_content: Vec<f32>,
    bias_kind: Vec<f32>,
    up: Table,
    up_bias: Vec<f32>,
    blocks: Vec<Block>,
    norm: Vec<f32>,
    down: Table,
    down_bias: Vec<f32>,
}

/// Root mean square 1, then a weight for each number.
fn norm(x: &[f32], weight: &[f32]) -> Vec<f32> {
    let mean = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
    let by = 1. / (mean + f32::EPSILON).sqrt();
    x.iter().zip(weight).map(|(v, w)| v * by * w).collect()
}

impl Net {
    fn open(r: &Reader, n: usize, titles: usize, features: usize, sizes: &Sizes) -> Result<Self> {
        let name = |part: &str| format!("net{n}.{part}");
        let (w, h, words) = (sizes.width, sizes.hidden, sizes.words);
        let teller = |way: &str| -> Result<Teller> {
            Ok(Teller {
                story: r.table(&name(&format!("story_{way}")), words, w)?,
                feature: r.table(&name(&format!("feature_{way}")), features, w)?,
            })
        };
        let read = |c: usize| r.table(&name(&format!("read{c}")), titles, w);
        let turn = |c: usize| r.table(&name(&format!("turn{c}")), w, w);
        let blocks = (0..sizes.blocks).map(|b| {
            let part = |part: &str| name(&format!("block{b}.{part}"));
            Ok(Block {
                norm: r.floats(&part("norm"), h)?,
                wide: r.table(&part("wide"), 2 * h, h)?,
                wide_bias: r.floats(&part("wide_bias"), 2 * h)?,
                back: r.table(&part("back"), h, 2 * h)?,
                back_bias: r.floats(&part("back_bias"), h)?,
            })
        });
        Ok(Self {
            read: [read(0)?, read(1)?, read(2)?],
            score: r.table(&name("score"), titles, w)?,
            bias: r.floats(&name("bias"), titles)?,
            told_in: teller("in")?,
            told_out: teller("out")?,
            turn: [turn(0)?, turn(1)?],
            bias_content: r.floats(&name("bias_content"), w)?,
            bias_kind: r.floats(&name("bias_kind"), 2)?,
            up: r.table(&name("up"), h, w + 1)?,
            up_bias: r.floats(&name("up_bias"), h)?,
            blocks: blocks.collect::<Result<_>>()?,
            norm: r.floats(&name("norm"), h)?,
            down: r.table(&name("down"), w, h)?,
            down_bias: r.floats(&name("down_bias"), w)?,
        })
    }

    /// The history `x`, `size` titles long, as a point among the titles.
    fn person(&self, mut x: Vec<f32>, size: f32) -> Vec<f32> {
        x.iter_mut().for_each(|v| *v /= size.sqrt());
        x.push(size.ln() / 5.);
        let mut h = self.up.times(&x, &self.up_bias);
        for block in &self.blocks {
            let mut wide = block.wide.times(&norm(&h, &block.norm), &block.wide_bias);
            wide.iter_mut().for_each(|v| *v /= 1. + (-*v).exp());
            let back = block.back.times(&wide, &block.back_bias);
            h.iter_mut().zip(back).for_each(|(h, b)| *h += b);
        }
        self.down.times(&norm(&h, &self.norm), &self.down_bias)
    }
}

impl Teller {
    /// The point a title's content alone gives it.
    fn tell(&self, content: &Content) -> Vec<f32> {
        let mut out = self.story.across(&content.story);
        for (feature, weight) in &content.features {
            self.feature.add(*feature, *weight, &mut out);
        }
        out
    }
}

struct Sizes {
    width: usize,
    hidden: usize,
    blocks: usize,
    words: usize,
}

/// What a title is, for one the model does not know: as TMDB tells it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Described {
    pub overview: String,
    pub genres: Vec<String>,
    /// Directors of a movie, creators of a series.
    pub makers: Vec<String>,
    /// In billing order.
    pub cast: Vec<String>,
    /// ISO 639-1, such as "en".
    pub language: String,
    pub year: Option<i32>,
}

/// A description as the networks read it.
pub(crate) struct Content {
    pub kind: TitleKind,
    story: Vec<f32>,
    /// Features by number, each with its weight.
    features: Vec<(usize, f32)>,
}

impl Content {
    /// Nothing is known but what kind of title it is.
    pub fn is_empty(&self) -> bool {
        self.features.len() < 3 && self.story.iter().all(|v| *v == 0.)
    }
}

/// One title of a history, as the model counts it.
pub(crate) struct Entry {
    /// Its place among the titles the model knows.
    pub known: Option<usize>,
    /// What it is, for one it does not know.
    pub content: Option<Content>,
    pub part: Part,
}

/// A history read by the model.
pub(crate) struct Person {
    pub says: Vec<Says>,
    /// By network.
    points: Vec<Vec<f32>>,
}

/// What a model file says of itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    /// The day it was trained, "2026-12-22".
    pub trained: String,
    pub films: usize,
    pub series: usize,
}

/// How much the linear model says, by kind: a weight, and the power of the
/// history's length it grows with.
#[derive(Deserialize)]
struct Weights {
    films: (f32, f32),
    series: (f32, f32),
}

pub struct Model {
    about: About,
    keys: Vec<Key>,
    names: Vec<String>,
    years: Vec<Option<i32>>,
    /// How many people of the training data watched each.
    people: Vec<f32>,
    /// By key, by IMDb number, and by kind, plain name and year.
    by_key: HashMap<Key, usize>,
    by_imdb: HashMap<u32, usize>,
    by_name: HashMap<(TitleKind, String), Vec<usize>>,
    /// The linear model: for each title as watched, then for each by its
    /// rating, which titles it speaks for and how much.
    speaks: Vec<u32>,
    target: Vec<u16>,
    value: Vec<i8>,
    target_scale: Vec<f32>,
    weights: Weights,
    nets: Vec<Net>,
    places: HashMap<String, u32>,
    vectors: Table,
    features: HashMap<String, usize>,
    /// What the movies have in common, and the series, once it was asked for.
    usual: OnceLock<[Vec<f32>; 2]>,
}

impl Model {
    /// Read a model file. One that is cut short, damaged in its layout or
    /// something else altogether is refused with the reason.
    pub fn open(path: &Path) -> Result<Self> {
        let size = std::fs::metadata(path)
            .with_context(|| format!("Cannot read {}", path.display()))?
            .len();
        ensure!(size < LARGEST, "This file is too large to be a model");
        Self::read(File::open(path).context("Cannot read the model")?)
    }

    fn read(from: impl Read + Seek) -> Result<Self> {
        const OTHER: &str = "This file is not a Torflix recommendation model";
        let r = Reader::new(from).context(OTHER)?;
        let fact = |name: &str| r.fact(name);
        match fact("format") {
            FORMAT => {}
            other if other.starts_with("torflix-recommender-") => {
                bail!("This model is for another version of Torflix")
            }
            _ => bail!(OTHER),
        }
        let number = |name: &str| -> Result<usize> {
            let value = fact(name).parse::<usize>().ok().filter(|n| *n <= 1 << 20);
            value.with_context(|| format!("The model does not say its {name}"))
        };
        let sizes = Sizes {
            width: number("width")?,
            hidden: number("hidden")?,
            blocks: number("blocks")?.min(16),
            words: number("words")?,
        };
        let (films, series) = (number("films")?, number("series")?);
        let (count, features) = (films + series, number("features")?);
        ensure!(
            count < usize::from(u16::MAX),
            "The model knows too many titles"
        );

        let tmdb = r.numbers("title.tmdb")?;
        ensure!(tmdb.len() == count, "title.tmdb is of the wrong size");
        let keys: Vec<Key> = tmdb
            .iter()
            .enumerate()
            .map(|(i, id)| match i < films {
                true => (TitleKind::Movie, u64::from(*id)),
                false => (TitleKind::Series, u64::from(*id)),
            })
            .collect();
        let names = r.texts("title.name", count)?;
        let years = r.numbers("title.year")?;
        let imdb = r.numbers("title.imdb")?;
        ensure!(
            years.len() == count && imdb.len() == count,
            "The titles are of the wrong size"
        );
        let mut by_name: HashMap<_, Vec<usize>> = HashMap::new();
        for (i, name) in names.iter().enumerate() {
            by_name
                .entry((keys[i].0, plain_name(name)))
                .or_default()
                .push(i);
        }

        let speaks = r.numbers("linear.at")?;
        let pairs = r.bytes("linear.target", Dtype::U16)?;
        let (pairs, _) = pairs.as_chunks::<2>();
        let target: Vec<u16> = pairs.iter().map(|b| u16::from_le_bytes(*b)).collect();
        let value = r.signed("linear.value")?;
        ensure!(
            speaks.len() == 2 * count + 1
                && speaks.is_sorted()
                && speaks[0] == 0
                && speaks[2 * count] as usize == target.len()
                && target.len() == value.len()
                && target.iter().all(|t| usize::from(*t) < count),
            "The linear model does not fit together"
        );

        let known = number("vectors")?;
        let places = r.texts("words.known", known)?;
        let feature_names = r.texts("feature.name", features)?;
        let nets = (0..number("nets")?.min(8))
            .map(|n| Net::open(&r, n, count, features, &sizes))
            .collect::<Result<Vec<_>>>()?;
        ensure!(!nets.is_empty(), "The model has no network");
        Ok(Self {
            about: About {
                trained: fact("trained").to_owned(),
                films,
                series,
            },
            by_key: keys.iter().enumerate().map(|(i, k)| (*k, i)).collect(),
            by_imdb: (0..count)
                .filter(|i| imdb[*i] > 0)
                .map(|i| (imdb[i], i))
                .collect(),
            by_name,
            keys,
            names,
            years: years
                .iter()
                .map(|y| (*y > 0).then_some(*y as i32))
                .collect(),
            people: r.floats("title.people", count)?,
            speaks,
            target,
            value,
            target_scale: r.floats("linear.scale", count)?,
            weights: serde_json::from_str(fact("weights"))
                .context("The model does not say its weights")?,
            nets,
            places: places.into_iter().zip(0..).collect(),
            vectors: r.table("words.vector", known, sizes.words)?,
            features: feature_names.into_iter().zip(0..).collect(),
            usual: OnceLock::new(),
        })
    }

    pub fn about(&self) -> &About {
        &self.about
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn key(&self, title: usize) -> Key {
        self.keys[title]
    }

    pub fn name(&self, title: usize) -> &str {
        &self.names[title]
    }

    pub fn year(&self, title: usize) -> Option<i32> {
        self.years[title]
    }

    /// How well known a title is, against the others of its kind.
    pub(crate) fn people(&self, title: usize) -> f32 {
        self.people[title]
    }

    pub(crate) fn places_of(&self, kind: TitleKind) -> Range<usize> {
        match kind {
            TitleKind::Movie => 0..self.about.films,
            TitleKind::Series => self.about.films..self.keys.len(),
        }
    }

    /// The titles of a kind that most people watched.
    pub fn best_known(&self, kind: TitleKind, count: usize) -> HashSet<Key> {
        let mut all: Vec<usize> = self.places_of(kind).collect();
        all.sort_by(|a, b| self.people(*b).total_cmp(&self.people(*a)));
        all.into_iter().take(count).map(|i| self.key(i)).collect()
    }

    pub fn find(&self, key: Key) -> Option<usize> {
        self.by_key.get(&key).copied()
    }

    /// A title by its IMDb number: 903747 for tt0903747.
    pub fn find_imdb(&self, number: u32) -> Option<usize> {
        self.by_imdb.get(&number).copied()
    }

    /// A title by its name and year. Services disagree on the year by one;
    /// without a year a name must be the only one of its kind.
    pub fn find_name(&self, kind: TitleKind, name: &str, year: Option<i32>) -> Option<usize> {
        let same = self.by_name.get(&(kind, plain_name(name)))?;
        let Some(year) = year else {
            return (same.len() == 1).then(|| same[0]);
        };
        let away = |i: &usize| self.years[*i].map_or(9, |y| (y - year).abs());
        same.iter()
            .copied()
            .min_by_key(away)
            .filter(|i| away(i) <= 1)
    }

    /// What a text is about as the average of its words, which is what the
    /// model itself goes by. For measuring other ways against.
    pub fn words_of(&self, text: &str) -> Vec<f32> {
        let told = Described {
            overview: text.to_owned(),
            ..Described::default()
        };
        self.content(TitleKind::Series, &told).story
    }

    /// A description as features and words the model knows.
    pub(crate) fn content(&self, kind: TitleKind, told: &Described) -> Content {
        let mut story = vec![0.; self.vectors.width];
        let ids = parts(&self.places, &told.overview);
        for id in &ids {
            self.vectors.add(*id as usize, 1., &mut story);
        }
        let length = story.iter().map(|v| v * v).sum::<f32>().sqrt();
        if length > 0. {
            story.iter_mut().for_each(|v| *v /= length);
        }
        let era = match told.year {
            Some(year) => format!("era:{}", year.clamp(1955, 2026) / 5 * 5),
            None => "era:unknown".into(),
        };
        let kind_name = match kind {
            TitleKind::Movie => "kind:m",
            TitleKind::Series => "kind:s",
        };
        let people = |role: &'static str, names: &[String]| -> Vec<String> {
            let name = |n: &String| format!("{role}:{}", plain_name(n));
            names.iter().map(name).collect()
        };
        let groups: [Vec<String>; GROUPS] = [
            told.genres
                .iter()
                .flat_map(|g| genre(g))
                .map(|g| format!("genre:{g}"))
                .collect(),
            vec![kind_name.into()],
            vec![era],
            vec![format!("language:{}", told.language.to_lowercase())],
            people("made", &told.makers),
            people("cast", &told.cast[..told.cast.len().min(8)]),
        ];
        let mut features = Vec::new();
        for group in groups {
            let mut some: Vec<usize> = group
                .iter()
                .filter_map(|f| self.features.get(f).copied())
                .collect();
            some.sort_unstable();
            some.dedup();
            // A long cast must not outweigh the one genre.
            let weight = 1. / (some.len().max(1) as f32).sqrt();
            features.extend(some.into_iter().map(|f| (f, weight)));
        }
        Content {
            kind,
            story,
            features,
        }
    }

    /// Read a whole history at once.
    pub(crate) fn person(&self, entries: &[Entry]) -> Person {
        let parts: Vec<Part> = entries.iter().map(|e| e.part).collect();
        let all = weigh(&parts);
        let size = (entries.len() as f32).max(1.);
        let points = self
            .nets
            .iter()
            .map(|net| {
                let width = net.score.width;
                let mut x = vec![0.; width];
                for (entry, says) in entries.iter().zip(&all) {
                    let says = [says.watched, says.away, says.lately];
                    if let Some(i) = entry.known {
                        for (table, weight) in net.read.iter().zip(says) {
                            table.add(i, weight, &mut x);
                        }
                    } else if let Some(content) = &entry.content {
                        let told = net.told_in.tell(content);
                        let rated = net.turn[0].across(&told);
                        let lately = net.turn[1].across(&told);
                        for (i, x) in x.iter_mut().enumerate() {
                            *x += says[0] * told[i] + says[1] * rated[i] + says[2] * lately[i];
                        }
                    }
                }
                net.person(x, size)
            })
            .collect();
        Person { says: all, points }
    }

    /// How much a history speaks for each title the model knows. Scores
    /// compare within a kind.
    pub(crate) fn scores(&self, entries: &[Entry], person: &Person) -> Vec<f32> {
        let count = self.keys.len();
        let mut linear = vec![0f32; count];
        for (entry, says) in entries.iter().zip(&person.says) {
            let Some(i) = entry.known else { continue };
            for (row, weight) in [(i, says.watched), (count + i, says.away)] {
                if weight != 0. {
                    self.spoken(row, |target, value| linear[target] += weight * value);
                }
            }
        }
        let mut total = vec![0f32; count];
        for (net, point) in self.nets.iter().zip(&person.points) {
            let mut score: Vec<f32> = (0..count)
                .map(|j| net.score.dot(j, point) + net.bias[j])
                .collect();
            for kind in [TitleKind::Movie, TitleKind::Series] {
                log_softmax(&mut score[self.places_of(kind)]);
            }
            total.iter_mut().zip(score).for_each(|(t, s)| *t += s);
        }
        let known = entries.iter().filter(|e| e.known.is_some()).count().max(1) as f32;
        for (kind, (scale, power)) in [
            (TitleKind::Movie, self.weights.films),
            (TitleKind::Series, self.weights.series),
        ] {
            let places = self.places_of(kind);
            let part = &linear[places.clone()];
            let mean = part.iter().sum::<f32>() / part.len().max(1) as f32;
            let spread = part.iter().map(|v| (v - mean).powi(2)).sum::<f32>();
            let spread = (spread / (part.len().max(2) - 1) as f32).sqrt().max(1e-4);
            // It has more to say the longer the history is.
            let weight = scale * (known.ln() / 256f32.ln()).min(1.).powf(power);
            for j in places {
                total[j] = total[j] / self.nets.len() as f32 + weight * (linear[j] - mean) / spread;
            }
        }
        total
    }

    /// How much a history speaks for a title the model does not know, from
    /// what it is. These compare with each other, not with [`Self::scores`].
    pub(crate) fn score_new(&self, person: &Person, content: &Content) -> f32 {
        let each = self.nets.iter().zip(&person.points).map(|(net, point)| {
            let told = net.told_out.tell(content);
            let by = |x: &[f32]| told.iter().zip(x).map(|(a, b)| a * b).sum::<f32>();
            let kind = match content.kind {
                TitleKind::Movie => 0,
                TitleKind::Series => 1,
            };
            by(point) + by(&net.bias_content) + net.bias_kind[kind]
        });
        each.sum::<f32>() / self.nets.len() as f32
    }

    /// Go through what one row of the linear model says.
    fn spoken(&self, row: usize, mut each: impl FnMut(usize, f32)) {
        for at in self.speaks[row] as usize..self.speaks[row + 1] as usize {
            let target = usize::from(self.target[at]);
            each(
                target,
                f32::from(self.value[at]) * self.target_scale[target],
            );
        }
    }

    /// How much each entry of a history speaks for a title it knows, for or
    /// against.
    pub(crate) fn because(&self, entries: &[Entry], person: &Person, title: usize) -> Vec<f32> {
        let count = self.keys.len();
        let each = entries.iter().zip(&person.says).map(|(entry, says)| {
            let Some(i) = entry.known else { return 0. };
            let mut sum = 0.;
            for (row, weight) in [(i, says.watched), (count + i, says.away)] {
                let part = self.speaks[row] as usize..self.speaks[row + 1] as usize;
                // Each row lists its titles in order.
                if weight != 0.
                    && let Ok(at) = self.target[part.clone()].binary_search(&(title as u16))
                {
                    sum +=
                        weight * f32::from(self.value[part.start + at]) * self.target_scale[title];
                }
            }
            sum
        });
        each.collect()
    }

    /// A title as a direction, to tell how alike two are.
    pub(crate) fn direction(&self, title: usize) -> Vec<f32> {
        let mut out = vec![0.; self.nets[0].score.width];
        self.nets[0].score.add(title, 1., &mut out);
        unit(out)
    }

    /// What all titles of a kind have in common, as directions: the movies,
    /// then the series.
    pub(crate) fn usual(&self) -> &[Vec<f32>; 2] {
        self.usual.get_or_init(|| {
            [TitleKind::Movie, TitleKind::Series].map(|kind| {
                let width = self.nets[0].score.width;
                let mut sum = vec![0.; width];
                for title in self.places_of(kind) {
                    let own = self.direction(title);
                    sum.iter_mut().zip(own).for_each(|(s, o)| *s += o);
                }
                let count = self.places_of(kind).len().max(1) as f32;
                sum.iter_mut().for_each(|s| *s /= count);
                sum
            })
        })
    }

    /// The same, from what a title is.
    pub(crate) fn told_direction(&self, content: &Content) -> Vec<f32> {
        unit(self.nets[0].told_out.tell(content))
    }
}

pub(crate) fn dot(a: &[f32], b: &[f32]) -> f32 {
    // Eight sums at once, as in [`Table::dot`].
    let mut sums = [0f32; 8];
    let ((some, rest), (others, last)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (a, b) in some.iter().zip(others) {
        for i in 0..8 {
            sums[i] += a[i] * b[i];
        }
    }
    let tail: f32 = rest.iter().zip(last).map(|(a, b)| a * b).sum();
    sums.iter().sum::<f32>() + tail
}

pub(crate) fn unit(mut x: Vec<f32>) -> Vec<f32> {
    let length = x.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
    x.iter_mut().for_each(|v| *v /= length);
    x
}

fn log_softmax(x: &mut [f32]) {
    let top = x.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum = x.iter().map(|v| (v - top).exp()).sum::<f32>().ln() + top;
    x.iter_mut().for_each(|v| *v -= sum);
}

/// A genre as the model names it. TMDB joins some for series, and IMDb and
/// Letterboxd name a few their own way.
fn genre(name: &str) -> Vec<&'static str> {
    match name.to_lowercase().as_str() {
        "action" => vec!["action"],
        "adventure" => vec!["adventure"],
        "action & adventure" => vec!["action", "adventure"],
        "animation" => vec!["animation"],
        "comedy" => vec!["comedy"],
        "crime" | "film-noir" => vec!["crime"],
        "documentary" => vec!["documentary"],
        "drama" => vec!["drama"],
        "family" | "kids" => vec!["family"],
        "fantasy" => vec!["fantasy"],
        "history" => vec!["history"],
        "horror" => vec!["horror"],
        "music" | "musical" => vec!["music"],
        "mystery" => vec!["mystery"],
        "romance" => vec!["romance"],
        "science fiction" | "sci-fi" => vec!["science fiction"],
        "sci-fi & fantasy" => vec!["science fiction", "fantasy"],
        "thriller" => vec!["thriller"],
        "war" | "war & politics" => vec!["war"],
        "western" => vec!["western"],
        "reality" | "reality-tv" | "game-show" => vec!["reality"],
        "talk" | "talk-show" | "news" => vec!["talk"],
        "soap" => vec!["soap"],
        _ => Vec::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Cursor;

    use torflix_core::policy::taste::Verdict;

    use super::*;

    /// Made by `tools/recommender/fixture.py`, along with what the training
    /// code scores with it.
    pub const TINY: &[u8] = include_bytes!("../tests/tiny/model.safetensors");
    const SCORES: &str = include_str!("../tests/tiny/scores.json");

    #[derive(Deserialize)]
    pub struct Told {
        overview: String,
        genres: Vec<String>,
        makers: Vec<String>,
        cast: Vec<String>,
        language: String,
        year: i32,
    }

    #[derive(Deserialize)]
    struct Unknown {
        rating: f32,
        age: f32,
    }

    #[derive(Deserialize)]
    struct Case {
        items: Vec<usize>,
        ratings: Vec<f32>,
        ages: Vec<f32>,
        unknown: Option<Unknown>,
        scores: Vec<f32>,
        new: f32,
    }

    #[derive(Deserialize)]
    struct Expected {
        told: Told,
        cases: Vec<Case>,
    }

    pub fn tiny() -> Model {
        Model::read(Cursor::new(TINY)).unwrap()
    }

    #[test]
    fn a_history_scores_as_it_does_in_training() {
        let model = tiny();
        let Expected { told, cases } = serde_json::from_str(SCORES).unwrap();
        let told = Described {
            overview: told.overview,
            genres: told.genres,
            makers: told.makers,
            cast: told.cast,
            language: told.language,
            year: Some(told.year),
        };
        for (n, case) in cases.iter().enumerate() {
            let mut entries: Vec<Entry> = (0..case.items.len())
                .map(|i| Entry {
                    known: Some(case.items[i]),
                    content: None,
                    part: Part {
                        verdict: Some(Verdict::Watched(
                            (case.ratings[i] > 0.).then_some(case.ratings[i]),
                        )),
                        age_days: (case.ages[i] >= 0.).then_some(case.ages[i]),
                    },
                })
                .collect();
            if let Some(unknown) = &case.unknown {
                entries.push(Entry {
                    known: None,
                    content: Some(model.content(TitleKind::Series, &told)),
                    part: Part {
                        verdict: Some(Verdict::Watched(Some(unknown.rating))),
                        age_days: Some(unknown.age),
                    },
                });
            }
            let person = model.person(&entries);
            let scores = model.scores(&entries, &person);
            assert_eq!(scores.len(), case.scores.len());
            for (i, (ours, theirs)) in scores.iter().zip(&case.scores).enumerate() {
                assert!(
                    (ours - theirs).abs() < 2e-3,
                    "case {n}, title {i}: {ours} is not {theirs}"
                );
            }
            let new = model.score_new(&person, &model.content(TitleKind::Series, &told));
            assert!(
                (new - case.new).abs() < 2e-3,
                "case {n}: {new} is not {}",
                case.new
            );
        }
    }

    #[test]
    fn a_title_is_found_by_every_name_it_goes_by() {
        let model = tiny();
        assert_eq!(model.about().films, 40);
        assert_eq!(model.about().trained, "2026-01-02");
        assert_eq!(model.find((TitleKind::Movie, 103)), Some(3));
        assert_eq!(model.find((TitleKind::Series, 103)), None);
        assert_eq!(model.find_imdb(7004), Some(4));
        assert_eq!(model.find_imdb(0), None, "an unknown number is no number");
        let year = model.year(45).unwrap();
        let named = |name, year| model.find_name(TitleKind::Series, name, year);
        assert_eq!(named("serie 45", Some(year + 1)), Some(45));
        assert_eq!(named("serie 45", Some(year + 2)), None);
        assert_eq!(named("Série 45", None), Some(45));
        assert_eq!(model.find_name(TitleKind::Movie, "Série 45", None), None);
    }

    /// The file with one of its facts changed, at the same length.
    fn with(from: &str, to: &str) -> Vec<u8> {
        assert_eq!(from.len(), to.len());
        let at = TINY
            .windows(from.len())
            .position(|w| w == from.as_bytes())
            .unwrap();
        let mut bytes = TINY.to_vec();
        bytes[at..at + to.len()].copy_from_slice(to.as_bytes());
        bytes
    }

    #[test]
    fn a_file_that_is_no_model_is_refused() {
        let why = |bytes: &[u8]| Model::read(Cursor::new(bytes)).err().unwrap().to_string();
        assert!(why(b"").contains("not a Torflix recommendation model"));
        assert!(why(&[7; 4000]).contains("not a Torflix recommendation model"));
        assert!(why(&TINY[..TINY.len() / 2]).contains("not a Torflix"));
        assert!(why(&with("recommender-1", "recommender-9")).contains("another version"));
        // A layout that says one thing and holds another.
        assert!(why(&with("\"films\":\"40\"", "\"films\":\"41\"")).contains("wrong size"));
        assert!(why(&with("\"width\":\"24\"", "\"width\":\"25\"")).contains("wrong size"));
        assert!(why(&with("\"nets\":\"2\"", "\"nets\":\"3\"")).contains("net2"));
        assert!(why(&with("\"nets\":\"2\"", "\"nets\":\"0\"")).contains("no network"));
    }

    #[test]
    fn numbers_that_are_none_are_refused() {
        let (start, header) = safetensors::SafeTensors::read_metadata(TINY).unwrap();
        let at = 8 + start + header.info("title.people").unwrap().data_offsets.0;
        let mut bytes = TINY.to_vec();
        bytes[at..at + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        let why = Model::read(Cursor::new(&bytes)).err().unwrap().to_string();
        assert!(why.contains("not made of numbers"), "{why}");
    }
}
