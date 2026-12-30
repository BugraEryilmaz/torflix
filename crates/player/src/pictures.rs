//! Small pictures of a file at chosen times, for the seek bar. They come from
//! a second libmpv, which has no window, sound or subtitles and decodes only
//! the one picture it is asked for, so the one that plays is not disturbed.
use std::time::{Duration, Instant};

use crate::Source;
use crate::ffi::{Mpv, Update};
use crate::stream::{self, Input, ReadFailure};

/// Pictures are at most this wide, in pixels.
const WIDTH: u32 = 400;

/// A picture that takes longer than this is given up.
const PATIENCE: Duration = Duration::from_secs(5);

/// One frame, scaled down, with square pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Blue, green, red and an opaque alpha for each pixel, in rows from the
    /// top.
    pub bgra: Vec<u8>,
}

/// Why there is no picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoPicture {
    /// Not of this place, for now: that part of the file is not here, or it
    /// took too long. Open the file again before asking for another.
    Now(String),
    /// Not of any place in this file.
    Ever(String),
}

/// A file opened for its pictures. Dropping it closes the file.
pub struct Pictures {
    mpv: Mpv,
    failed: ReadFailure,
    /// Its colours are for an HDR display.
    pq: bool,
    /// Opening it brought the first picture's frame already.
    first: Option<f64>,
}

// SAFETY: libmpv's calls may come from any thread, one at a time for those
// that wait for events, and nothing here is shared: every use but opening
// takes `&mut self`. There is no window that belongs to a thread, and what it
// reads from is `Send`.
unsafe impl Send for Pictures {}

impl Pictures {
    /// Open `source`, ready to give its picture at `at` seconds. The reader
    /// must not wait for data: a read that fails gives up the picture.
    pub fn open(source: Source, at: f64) -> Result<Self, NoPicture> {
        // The scaled picture is a small part of a 4K frame, which saves
        // converting and copying that.
        let scale = format!(
            "scale=w='min({WIDTH},iw*sar)':h='max(2,trunc(ow/dar/2)*2)':flags=bilinear,setsar=1"
        );
        let mut pictures = Self::with(
            source,
            at,
            &scale,
            // Frame threads need as many frames before the first comes out.
            &[("vd-lavc-threads", "1"), ("vd-lavc-skiploopfilter", "all")],
        )?;
        // Its base layer is in colours nothing else can read.
        if pictures
            .mpv
            .get("current-tracks/video/dolby-vision-profile")
            == "5"
        {
            return Err(NoPicture::Ever("the file is in Dolby Vision only".into()));
        }
        pictures.pq = pictures.mpv.get("video-params/gamma") == "pq";
        Ok(pictures)
    }

    /// Open `source` as [`Self::open`] does, for whole frames, pixel for
    /// pixel as they are stored and in the file's own colours.
    pub(crate) fn whole(source: Source, at: f64) -> Result<Self, NoPicture> {
        // Threads that share a frame, where the encode allows it: threads
        // with a frame each need as many before the first comes out.
        let decoder = [("vd-lavc-threads", "4"), ("vd-lavc-o", "thread_type=slice")];
        Self::with(source, at, "setsar=1", &decoder)
    }

    /// `filter` is libavfilter's, for each picture, and `decoder` how one is
    /// decoded.
    fn with(
        source: Source,
        at: f64,
        filter: &str,
        decoder: &[(&str, &str)],
    ) -> Result<Self, NoPicture> {
        let format = super::format_of(&source.name).map_err(NoPicture::Ever)?;
        let failed = ReadFailure::default();
        let start = format!("{:.3}", at.max(0.));
        // Dolby Vision's own metadata goes first: without it the base layer
        // is ordinary HDR.
        let filter = format!("format=dolbyvision=no,lavfi=[{filter}]");
        let mut settings = vec![
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("access-references", "no"),
            ("sub-auto", "no"),
            ("audio-file-auto", "no"),
            ("input-default-bindings", "no"),
            ("idle", "yes"),
            ("keep-open", "yes"),
            ("pause", "yes"),
            ("vo", "null"),
            ("ao", "null"),
            ("aid", "no"),
            ("sid", "no"),
            // The display and its decoder belong to the film.
            ("hwdec", "no"),
            // To the frame that needs no other. Exact places would decode
            // seconds of film for each picture.
            ("hr-seek", "no"),
            ("start", &start),
            ("demuxer", "lavf"),
            ("demuxer-lavf-format", format),
            ("cache", "no"),
            ("demuxer-readahead-secs", "0"),
            ("demuxer-max-bytes", "16MiB"),
            ("demuxer-max-back-bytes", "0"),
            ("vf", &filter),
        ];
        settings.extend(decoder);
        let input = Input {
            size: source.size,
            reader: source.reader,
            interrupt: source.interrupt,
            failed: failed.clone(),
        };
        let mpv = Mpv::new(Some(input), &settings).map_err(NoPicture::Ever)?;
        mpv.command(&["loadfile", stream::URI])
            .map_err(NoPicture::Ever)?;
        let mut pictures = Self {
            mpv,
            failed,
            pq: false,
            first: Some(at),
        };
        pictures.wait(|update| matches!(update, Update::Loaded))?;
        if pictures.mpv.get("current-tracks/video/id") == "—" {
            return Err(NoPicture::Ever("the file has no picture".into()));
        }
        pictures.wait(|update| matches!(update, Update::Restart))?;
        Ok(pictures)
    }

    /// Where the last picture is from, in seconds.
    pub(crate) fn place(&self) -> f64 {
        self.mpv.get("time-pos").parse().unwrap_or(-1.)
    }

    /// The picture at `at` seconds, or the nearest before it that needs no
    /// other to be decoded.
    pub fn at(&mut self, at: f64) -> Result<Picture, NoPicture> {
        if self.first.take() != Some(at) {
            self.mpv
                .command(&["seek", &format!("{:.3}", at.max(0.)), "absolute+keyframes"])
                .map_err(NoPicture::Now)?;
            // A restart from before the seek is not this picture's.
            self.wait(|update| matches!(update, Update::Seek))?;
            self.wait(|update| matches!(update, Update::Restart))?;
        }
        let mut picture = self.mpv.frame().map_err(NoPicture::Now)?;
        if self.pq {
            to_sdr(&mut picture.bgra);
        }
        Ok(picture)
    }

    /// Until `wanted` comes. A read that fails on the way ends it: libmpv
    /// takes that for the end of the file, and goes on with what it has.
    fn wait(&mut self, wanted: impl Fn(&Update) -> bool) -> Result<(), NoPicture> {
        let until = Instant::now() + PATIENCE;
        loop {
            let update = self.mpv.poll();
            let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(why) = failed.clone() {
                return Err(NoPicture::Now(why));
            }
            drop(failed);
            match update {
                update if wanted(&update) => return Ok(()),
                Update::Close => return Err(NoPicture::Ever("libmpv closed".into())),
                // With nothing wrong with the reading, it is the file.
                Update::End { error, .. } => {
                    return Err(NoPicture::Ever(
                        error.unwrap_or_else(|| "the file ended".into()),
                    ));
                }
                _ if Instant::now() >= until => {
                    return Err(NoPicture::Now("it took too long".into()));
                }
                _ => {}
            }
        }
    }
}

/// Light of this many nits is white in SDR.
const WHITE: f32 = 203.;

/// The light, in SDR whites, that a PQ code from 0 to 1 stands for.
fn pq_light(code: f32) -> f32 {
    const M1: f32 = 2610. / 16384.;
    const M2: f32 = 2523. / 4096. * 128.;
    const C1: f32 = 3424. / 4096.;
    const C2: f32 = 2413. / 4096. * 32.;
    const C3: f32 = 2392. / 4096. * 32.;
    let p = code.powf(1. / M2);
    let light = ((p - C1).max(0.) / (C2 - C3 * p)).powf(1. / M1);
    light * 10_000. / WHITE
}

/// Bring a BT.2020 PQ picture into SDR's colours, near enough to tell one
/// scene from another. Shown as it is, it would be flat and grey.
fn to_sdr(bgra: &mut [u8]) {
    // Highlights above this fold into what is left below white.
    const KNEE: f32 = 0.6;
    let light: Vec<f32> = (0..=255).map(|c| pq_light(c as f32 / 255.)).collect();
    let encode = |v: f32| (v.clamp(0., 1.).powf(1. / 2.2) * 255.).round() as u8;
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let [b, g, r, _] = pixel.map(|c| light[c as usize]);
        let peak = r.max(g).max(b);
        let scale = if peak > KNEE {
            (KNEE + (1. - KNEE) * (1. - (-(peak - KNEE) / (1. - KNEE)).exp())) / peak
        } else {
            1.
        };
        let [r, g, b] = [r * scale, g * scale, b * scale];
        *pixel = [
            encode(-0.0182 * r - 0.1006 * g + 1.1187 * b),
            encode(-0.1246 * r + 1.1329 * g - 0.0083 * b),
            encode(1.6605 * r - 0.5876 * g - 0.0728 * b),
            255,
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_pictures_keep_their_blacks_and_whites() {
        // Published PQ codes: SDR white at 203 nits, and 10,000 nits.
        assert!((pq_light(0.5807) - 1.).abs() < 0.01);
        assert!((pq_light(1.) - 10_000. / WHITE).abs() < 0.01);
        let grey = |code: u8| {
            let mut pixel = [code, code, code, 0];
            to_sdr(&mut pixel);
            assert!(pixel[0].abs_diff(pixel[2]) <= 1, "{pixel:?} is not grey");
            assert_eq!(pixel[3], 255);
            pixel[1]
        };
        assert_eq!(grey(0), 0);
        // 203 nits is bright, and brighter light is told from it.
        let (white, highlight) = (grey(148), grey(192));
        assert!((205..=245).contains(&white), "{white}");
        assert!(highlight > white, "{highlight} after {white}");
        assert!((0..255).all(|code| grey(code) <= grey(code + 1)));
    }
}
