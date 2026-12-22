//! Pictures of a file at chosen times, from the player that has no window.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use torflix_player::{NoPicture, Picture, Pictures, Source};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// How far apart two pictures are, from 0 to 255 for each colour of a pixel.
fn apart(a: &Picture, b: &Picture) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let sum: u64 = a
        .bgra
        .iter()
        .zip(&b.bgra)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    sum as f64 / a.bgra.len() as f64
}

/// A file whose second half has not arrived until `here` is set.
struct Arriving {
    file: std::fs::File,
    size: u64,
    at: u64,
    here: Arc<AtomicBool>,
}

impl Read for Arriving {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let half = self.size / 2;
        let whole = self.here.load(Ordering::Acquire);
        if !whole && self.at >= half && self.at < self.size {
            return Err(io::Error::other("not here yet"));
        }
        let most = if whole {
            buf.len()
        } else {
            buf.len().min(half.saturating_sub(self.at) as usize)
        };
        let read = self.file.read(&mut buf[..most])?;
        self.at += read as u64;
        Ok(read)
    }
}

impl Seek for Arriving {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.at = self.file.seek(to)?;
        Ok(self.at)
    }
}

#[test]
fn pictures_follow_the_time_asked_for() {
    let open = |at| Pictures::open(Source::file(&fixture("pattern-b.mkv")).unwrap(), at);
    let mut pictures = open(3.5).unwrap();
    let early = pictures.at(3.5).unwrap();
    // 640 by 360, scaled to the most a picture is wide.
    assert_eq!((early.width, early.height), (400, 224));
    assert_eq!(early.bgra.len(), 400 * 224 * 4);
    assert!(early.bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    // The pattern is full of colour, so this is no blank frame.
    let (least, most) = (early.bgra.iter().min(), early.bgra.iter().max());
    assert!(least < Some(&40) && most > Some(&200), "{least:?} {most:?}");

    let late = pictures.at(25.5).unwrap();
    assert!(apart(&early, &late) > 3., "{}", apart(&early, &late));
    // Back, and from a file opened there: the same picture either way.
    assert_eq!(pictures.at(3.5).unwrap(), early);
    assert_eq!(open(25.5).unwrap().at(25.5).unwrap(), late);
    // The end has one too, and a picture is not made larger than it was.
    pictures.at(29.9).unwrap();
    let small = Source::file(&fixture("languages.mkv")).unwrap();
    let small = Pictures::open(small, 1.).unwrap().at(1.).unwrap();
    assert_eq!((small.width, small.height), (160, 90));
}

#[test]
fn a_part_that_is_not_here_has_no_picture_until_it_comes() {
    let here = Arc::new(AtomicBool::new(false));
    let source = || {
        let whole = Source::file(&fixture("pattern-a.mkv")).unwrap();
        Source {
            reader: Box::new(Arriving {
                file: std::fs::File::open(fixture("pattern-a.mkv")).unwrap(),
                size: whole.size,
                at: 0,
                here: here.clone(),
            }),
            ..whole
        }
    };
    let missing = |result: Result<Picture, NoPicture>| match result {
        Err(NoPicture::Now(why)) => assert_eq!(why, "not here yet"),
        other => panic!("{:?}", other.map(|p| (p.width, p.height))),
    };
    missing(Pictures::open(source(), 28.).and_then(|mut p| p.at(28.)));
    here.store(true, Ordering::Release);
    Pictures::open(source(), 28.).unwrap().at(28.).unwrap();
}

#[test]
fn a_file_that_is_no_video_never_has_one() {
    let source = Source::file(&Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    let source = Source {
        name: "clip.mkv".into(),
        ..source
    };
    assert!(matches!(
        Pictures::open(source, 0.),
        Err(NoPicture::Ever(_))
    ));
}

/// Times the pictures of a file: `TORFLIX_PICTURES_OF=film.mkv cargo test -p
/// torflix-player --test pictures -- --ignored --nocapture`. With
/// `TORFLIX_PICTURES_TO` it writes them there as PPM files.
#[test]
#[ignore = "measures a file of your own"]
fn time_the_pictures_of_a_file() {
    let path = PathBuf::from(std::env::var_os("TORFLIX_PICTURES_OF").expect("a file"));
    let began = std::time::Instant::now();
    let mut pictures = Pictures::open(Source::file(&path).unwrap(), 1.).unwrap();
    for (n, at) in [1., 40., 12., 55., 21., 33.].into_iter().enumerate() {
        let picture = pictures.at(at).unwrap();
        println!("{at:>5} s: {:?} since opening", began.elapsed());
        if let Some(folder) = std::env::var_os("TORFLIX_PICTURES_TO") {
            let mut ppm = format!("P6 {} {} 255\n", picture.width, picture.height).into_bytes();
            for [b, g, r, _] in picture.bgra.as_chunks::<4>().0 {
                ppm.extend([r, g, b]);
            }
            std::fs::write(Path::new(&folder).join(format!("{n}.ppm")), ppm).unwrap();
        }
    }
}
