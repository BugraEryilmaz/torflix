//! Descriptions as vectors, by a small sentence encoder that runs on the
//! processor. Only whoever builds an index needs one; the app does not.
//!
//! Both encoders known here are BERT models of the same layout, read from
//! the files their makers publish.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail, ensure};
use safetensors::{Dtype, SafeTensors};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use torflix_recommend::words;

/// An encoder whose files can be had.
pub struct Known {
    pub name: &'static str,
    /// Where on huggingface.co, at which revision.
    pub from: &'static str,
    pub revision: &'static str,
    pub licence: &'static str,
    /// SHA-256 of each of [`FILES`], as they were when they were tried.
    sums: [&'static str; 3],
    /// Whether the first part's vector stands for the text, or the mean.
    first: bool,
}

pub const KNOWN: &[Known] = &[
    Known {
        name: "all-MiniLM-L6-v2",
        from: "sentence-transformers/all-MiniLM-L6-v2",
        revision: "1110a243fdf4706b3f48f1d95db1a4f5529b4d41",
        licence: "Apache-2.0",
        sums: [
            "953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41",
            "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
            "53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db",
        ],
        first: false,
    },
    Known {
        name: "bge-small-en-v1.5",
        from: "BAAI/bge-small-en-v1.5",
        revision: "5c38ec7c405ec4b44b94cc5a9bb96e735b38267a",
        licence: "MIT",
        sums: [
            "094f8e891b932f2000c92cfc663bac4c62069f5d8af5b5278c4306aef3084750",
            "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
            "3c9f31665447c8911517620762200d2245a2518d6e7208acc78cd9db317e21ad",
        ],
        first: true,
    },
];

pub const FILES: [&str; 3] = ["config.json", "vocab.txt", "model.safetensors"];

impl Known {
    /// Download its files, and keep only what is what it was.
    pub fn fetch(&self, folder: &Path, agent: &str) -> Result<()> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(agent)
            .timeout(std::time::Duration::from_secs(1200))
            .build()?;
        for (file, sum) in FILES.iter().zip(self.sums) {
            let url = format!(
                "https://huggingface.co/{}/resolve/{}/{file}",
                self.from, self.revision
            );
            let bytes = client.get(url).send()?.error_for_status()?.bytes()?;
            let own: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            ensure!(own == sum, "{file} is not the file that was tried");
            crate::Folder::write(&folder.join(file), &bytes)?;
        }
        Ok(())
    }
}

/// How the text of a series is cut and put together. Part of an encoder's
/// name in the index, as another way would make other vectors.
const WAY: u32 = 1;
/// Parts of a text read. Descriptions are shorter.
const MOST: usize = 160;

#[derive(Deserialize)]
struct Config {
    hidden_size: usize,
    intermediate_size: usize,
    num_attention_heads: usize,
    num_hidden_layers: usize,
    layer_norm_eps: f32,
}

/// Rows of numbers.
struct Matrix {
    width: usize,
    values: Vec<f32>,
}

impl Matrix {
    fn row(&self, at: usize) -> &[f32] {
        &self.values[at * self.width..][..self.width]
    }
}

struct Linear {
    /// Outputs by inputs.
    weight: Matrix,
    bias: Vec<f32>,
}

impl Linear {
    fn of(&self, x: &Matrix) -> Matrix {
        let (rows, out) = (x.values.len() / x.width, self.bias.len());
        let mut values = self.bias.repeat(rows);
        multiply(
            (&x.values, rows, x.width, x.width, 1),
            (&self.weight.values, out, 1, self.weight.width),
            1.,
            &mut values,
        );
        Matrix { width: out, values }
    }
}

struct Norm {
    weight: Vec<f32>,
    bias: Vec<f32>,
    least: f32,
}

impl Norm {
    fn apply(&self, x: &mut Matrix) {
        for row in x.values.chunks_exact_mut(x.width) {
            let n = row.len() as f32;
            let mean = row.iter().sum::<f32>() / n;
            let spread = row.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n;
            let by = (spread + self.least).sqrt().recip();
            for (v, (w, b)) in row.iter_mut().zip(self.weight.iter().zip(&self.bias)) {
                *v = (*v - mean) * by * w + b;
            }
        }
    }
}

struct Layer {
    query: Linear,
    key: Linear,
    value: Linear,
    mixed: Linear,
    mixed_norm: Norm,
    wide: Linear,
    narrow: Linear,
    norm: Norm,
}

/// `out += a * b`. `a` is given with its rows, columns and steps, `b` with
/// its columns and steps.
fn multiply(
    a: (&[f32], usize, usize, usize, usize),
    b: (&[f32], usize, usize, usize),
    keep: f32,
    out: &mut [f32],
) {
    let (a, rows, inner, a_row, a_col) = a;
    let (b, cols, b_row, b_col) = b;
    assert!(rows > 0 && inner > 0 && cols > 0 && out.len() == rows * cols);
    assert!((rows - 1) * a_row + (inner - 1) * a_col < a.len());
    assert!((inner - 1) * b_row + (cols - 1) * b_col < b.len());
    // SAFETY: the furthest places read of both, checked above, are inside
    // them, and `out` holds every row and column written.
    unsafe {
        matrixmultiply::sgemm(
            rows,
            inner,
            cols,
            1.,
            a.as_ptr(),
            a_row as isize,
            a_col as isize,
            b.as_ptr(),
            b_row as isize,
            b_col as isize,
            keep,
            out.as_mut_ptr(),
            cols as isize,
            1,
        );
    }
}

/// The error function, to 1.5e-7 (Abramowitz and Stegun 7.1.26).
fn erf(x: f32) -> f32 {
    let (sign, x) = (x.signum(), x.abs());
    let t = 1. / (1. + 0.327_591_1 * x);
    let sum = ((((1.061_405_4 * t - 1.453_152) * t + 1.421_413_8) * t - 0.284_496_74) * t
        + 0.254_829_6)
        * t;
    sign * (1. - sum * (-x * x).exp())
}

pub struct Encoder {
    name: String,
    first: bool,
    heads: usize,
    dims: usize,
    places: HashMap<String, u32>,
    ends: (u32, u32),
    word: Matrix,
    place: Matrix,
    side: Vec<f32>,
    start: Norm,
    layers: Vec<Layer>,
}

/// The tensors of a file, with whatever stands before their names.
struct Files<'a>(SafeTensors<'a>, &'static str);

impl Files<'_> {
    fn values(&self, name: &str, count: usize) -> Result<Vec<f32>> {
        let tensor = self
            .0
            .tensor(&format!("{}{name}", self.1))
            .with_context(|| format!("The encoder has no {name}"))?;
        ensure!(
            tensor.dtype() == Dtype::F32 && tensor.data().len() == count * 4,
            "{name} of the encoder is not as expected"
        );
        let floats = tensor.data().as_chunks::<4>().0.iter();
        Ok(floats.map(|b| f32::from_le_bytes(*b)).collect())
    }

    fn linear(&self, name: &str, out: usize, width: usize) -> Result<Linear> {
        Ok(Linear {
            weight: Matrix {
                width,
                values: self.values(&format!("{name}.weight"), out * width)?,
            },
            bias: self.values(&format!("{name}.bias"), out)?,
        })
    }

    fn norm(&self, name: &str, width: usize, least: f32) -> Result<Norm> {
        Ok(Norm {
            weight: self.values(&format!("{name}.weight"), width)?,
            bias: self.values(&format!("{name}.bias"), width)?,
            least,
        })
    }
}

impl Encoder {
    /// Read an encoder from a folder with its published files.
    pub fn open(folder: &Path, name: &str) -> Result<Self> {
        let known = KNOWN
            .iter()
            .find(|k| k.name == name)
            .with_context(|| format!("There is no encoder {name} here"))?;
        let read = |file: &str| {
            let path = folder.join(file);
            std::fs::read(&path).with_context(|| format!("Cannot read {}", path.display()))
        };
        let config = read("config.json")?;
        let vocabulary = String::from_utf8(read("vocab.txt")?)?;
        let made = Self::read(
            &config,
            &vocabulary,
            &read("model.safetensors")?,
            known.first,
        )?;
        Ok(Self {
            name: format!("{name}/{WAY}"),
            ..made
        })
    }

    pub(crate) fn read(config: &[u8], vocabulary: &str, model: &[u8], first: bool) -> Result<Self> {
        let config: Config = serde_json::from_slice(config).context("The encoder's config")?;
        let (dims, eps) = (config.hidden_size, config.layer_norm_eps);
        ensure!(
            dims > 0 && config.num_attention_heads > 0 && dims % config.num_attention_heads == 0,
            "The encoder's config makes no sense"
        );
        let tensors = SafeTensors::deserialize(model).context("The encoder cannot be read")?;
        let before = match tensors.tensor("bert.embeddings.word_embeddings.weight") {
            Ok(_) => "bert.",
            Err(_) => "",
        };
        let files = Files(tensors, before);
        let places: HashMap<String, u32> = vocabulary
            .lines()
            .enumerate()
            .map(|(i, w)| (w.to_owned(), i as u32))
            .collect();
        let (Some(start), Some(end)) = (places.get("[CLS]"), places.get("[SEP]")) else {
            bail!("The encoder's vocabulary is of another kind");
        };
        let count = vocabulary.lines().count();
        let table = |name: &str, rows: usize| -> Result<Matrix> {
            Ok(Matrix {
                width: dims,
                values: files.values(&format!("embeddings.{name}.weight"), rows * dims)?,
            })
        };
        let wide = config.intermediate_size;
        let layers = (0..config.num_hidden_layers).map(|i| {
            let at = |name: &str| format!("encoder.layer.{i}.{name}");
            Ok(Layer {
                query: files.linear(&at("attention.self.query"), dims, dims)?,
                key: files.linear(&at("attention.self.key"), dims, dims)?,
                value: files.linear(&at("attention.self.value"), dims, dims)?,
                mixed: files.linear(&at("attention.output.dense"), dims, dims)?,
                mixed_norm: files.norm(&at("attention.output.LayerNorm"), dims, eps)?,
                wide: files.linear(&at("intermediate.dense"), wide, dims)?,
                narrow: files.linear(&at("output.dense"), dims, wide)?,
                norm: files.norm(&at("output.LayerNorm"), dims, eps)?,
            })
        });
        Ok(Self {
            name: String::new(),
            first,
            heads: config.num_attention_heads,
            dims,
            ends: (*start, *end),
            word: table("word_embeddings", count)?,
            place: table("position_embeddings", 512)?,
            side: files.values("embeddings.token_type_embeddings.weight", 2 * dims)?[..dims].into(),
            start: files.norm("embeddings.LayerNorm", dims, eps)?,
            layers: layers.collect::<Result<_>>()?,
            places,
        })
    }

    /// Its name in an index, with the way texts are prepared for it.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn dims(&self) -> usize {
        self.dims
    }

    /// The direction a text points in, one long.
    pub fn encode(&self, text: &str) -> Vec<f32> {
        let mut parts = words::parts(&self.places, text);
        parts.truncate(MOST - 2);
        parts.insert(0, self.ends.0);
        parts.push(self.ends.1);
        let (rows, dims) = (parts.len(), self.dims);
        let mut x = Matrix {
            width: dims,
            values: Vec::with_capacity(rows * dims),
        };
        for (at, part) in parts.iter().enumerate() {
            let own = self.word.row(*part as usize).iter();
            let place = self.place.row(at).iter().zip(&self.side);
            x.values.extend(own.zip(place).map(|(w, (p, s))| w + p + s));
        }
        self.start.apply(&mut x);
        for layer in &self.layers {
            let mixed = layer.mixed.of(&self.attend(layer, &x));
            add(&mut x, &mixed);
            layer.mixed_norm.apply(&mut x);
            let mut wide = layer.wide.of(&x);
            for v in &mut wide.values {
                *v *= 0.5 * (1. + erf(*v * std::f32::consts::FRAC_1_SQRT_2));
            }
            add(&mut x, &layer.narrow.of(&wide));
            layer.norm.apply(&mut x);
        }
        let mut out = vec![0.; dims];
        for row in x
            .values
            .chunks_exact(dims)
            .take(if self.first { 1 } else { rows })
        {
            out.iter_mut().zip(row).for_each(|(o, v)| *o += v);
        }
        let long = out.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
        out.iter_mut().for_each(|v| *v /= long);
        out
    }

    fn attend(&self, layer: &Layer, x: &Matrix) -> Matrix {
        let (rows, dims) = (x.values.len() / x.width, self.dims);
        let each = dims / self.heads;
        let (query, key, value) = (layer.query.of(x), layer.key.of(x), layer.value.of(x));
        let mut out = vec![0.; rows * dims];
        let mut look = vec![0.; rows * rows];
        let mut got = vec![0.; rows * each];
        for head in 0..self.heads {
            let from = head * each;
            multiply(
                (&query.values[from..], rows, each, dims, 1),
                (&key.values[from..], rows, 1, dims),
                0.,
                &mut look,
            );
            for row in look.chunks_exact_mut(rows) {
                let by = (each as f32).sqrt().recip();
                let most = row.iter().fold(f32::MIN, |m, v| m.max(*v));
                row.iter_mut().for_each(|v| *v = ((*v - most) * by).exp());
                let sum: f32 = row.iter().sum();
                row.iter_mut().for_each(|v| *v /= sum);
            }
            multiply(
                (&look, rows, rows, rows, 1),
                (&value.values[from..], each, dims, 1),
                0.,
                &mut got,
            );
            for (to, got) in out.chunks_exact_mut(dims).zip(got.chunks_exact(each)) {
                to[from..from + each].copy_from_slice(got);
            }
        }
        Matrix {
            width: dims,
            values: out,
        }
    }

    /// Many texts at once, on `threads` threads.
    pub fn encode_all(&self, texts: &[String], threads: usize) -> Vec<Vec<f32>> {
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(text) = texts.get(at) else {
                    return done;
                };
                done.push((at, self.encode(text)));
            }
        };
        let mut all: Vec<(usize, Vec<f32>)> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..threads.max(1)).map(|_| scope.spawn(work)).collect();
            let done = threads.into_iter();
            done.flat_map(|t| t.join().expect("an encoder thread panicked"))
                .collect()
        });
        all.sort_by_key(|(at, _)| *at);
        all.into_iter().map(|(_, vector)| vector).collect()
    }
}

fn add(to: &mut Matrix, what: &Matrix) {
    to.values
        .iter_mut()
        .zip(&what.values)
        .for_each(|(t, w)| *t += w);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn tiny(first: bool) -> Encoder {
        let read = Encoder::read(
            include_bytes!("../tests/tiny-encoder/config.json"),
            include_str!("../tests/tiny-encoder/vocab.txt"),
            include_bytes!("../tests/tiny-encoder/model.safetensors"),
            first,
        );
        let mut tiny = read.unwrap();
        tiny.name = "tiny/1".into();
        tiny
    }

    /// Expected values are from tools/catalog/tiny_encoder.py.
    #[test]
    fn a_text_is_encoded_as_the_makers_do() {
        let near = |got: Vec<f32>, want: [f32; 8]| {
            let close = got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-4);
            assert!(close, "{got:?}");
        };
        let text = "A chemistry teacher, dark village secrets";
        near(
            tiny(true).encode(text),
            [
                0.41362, -0.14457, -0.02363, 0.0344, -0.16783, 0.6876, -0.40779, -0.37285,
            ],
        );
        near(
            tiny(false).encode(text),
            [
                0.39041, -0.14746, -0.03472, 0.05909, -0.17166, 0.70709, -0.38849, -0.37518,
            ],
        );
    }

    #[test]
    fn many_texts_come_back_in_order() {
        let encoder = tiny(false);
        let texts: Vec<String> = ["dark", "village", "", "a teacher"]
            .map(str::to_owned)
            .into();
        let made = encoder.encode_all(&texts, 3);
        let alone: Vec<Vec<f32>> = texts.iter().map(|t| encoder.encode(t)).collect();
        assert_eq!(made, alone);
        let long = vec!["dark"; 5000].join(" ");
        assert_eq!(encoder.encode(&long).len(), 8);
    }

    #[test]
    fn half_an_encoder_is_refused() {
        let model = include_bytes!("../tests/tiny-encoder/model.safetensors");
        let config = include_bytes!("../tests/tiny-encoder/config.json");
        let few = "[CLS]\n[SEP]\ndark\n";
        assert!(Encoder::read(config, few, model, true).is_err());
        let words = include_str!("../tests/tiny-encoder/vocab.txt");
        assert!(Encoder::read(config, words, &model[..900], true).is_err());
    }
}
