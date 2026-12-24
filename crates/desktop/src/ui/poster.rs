//! Poster artwork. Each card asks for its poster while rendering. A card
//! with a TMDB poster reads it from the artwork cache, fetching it first
//! when TMDB is set up; other cards get generated art after a simulated
//! network delay. Decoding and painting happen on a background thread,
//! never on the UI thread. Only cards in or near view request art, loads
//! for cards scrolled away are cancelled, and a bounded number of decoded
//! posters stay in memory and in GPUI's texture atlas.
//!
//! A cached file that no longer decodes is stale: it is deleted and
//! fetched again once, and the card keeps its placeholder if that fails.
//!
//! A backdrop is the same art out of focus, to sit behind a page's heading:
//! the catalog keeps posters only, and a blurred poster carries a title's
//! colours without competing with the text over it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use torflix_providers::Http;

use gpui::{AppContext, Context, RenderImage, Task, Window};
use image::{Frame, RgbaImage};

use crate::ui::home::Shell;

/// Decoded posters kept after they scroll out of view.
const KEEP: usize = 160;
/// A poster that could not be read or fetched is tried again after this.
const RETRY: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    id: u64,
    /// The path of its TMDB artwork, hashed: a title matched to the catalog
    /// gets another picture.
    artwork: Option<u64>,
    width: u32,
    height: u32,
    /// Out of focus, for a backdrop.
    soft: bool,
}

/// A backdrop is painted this many times smaller than it is shown, then
/// blurred: detail it would lose anyway.
const SOFT_SCALE: u32 = 8;
/// Backdrop sizes are rounded up to this, so resizing a window does not
/// paint a new one for every pixel.
const SOFT_STEP: u32 = 160;

/// How long a loaded poster counts as new: time for its ease.
const FRESH: Duration = Duration::from_millis(400);

enum Slot {
    Loading(#[allow(dead_code)] Task<()>),
    /// The frame it was last drawn in, and since when it is loaded.
    Ready(Arc<RenderImage>, u64, std::time::Instant),
    /// Since when.
    Missing(std::time::Instant),
}

pub enum Poster {
    Pending,
    /// Whether it has only just loaded: it eases in over its placeholder.
    Ready(Arc<RenderImage>, bool),
    Missing,
}

impl Poster {
    /// The artwork filling its frame, easing in when it has only just
    /// loaded. None while there is none to show.
    pub fn filling(self) -> Option<gpui::AnyElement> {
        use gpui::{IntoElement, Styled, StyledImage};
        let Poster::Ready(image, fresh) = self else {
            return None;
        };
        let art = gpui::img(image)
            .size_full()
            .object_fit(gpui::ObjectFit::Cover);
        Some(match fresh {
            true => crate::ui::motion::fade("art-in", art).into_any_element(),
            false => art.into_any_element(),
        })
    }
}

pub struct Posters {
    slots: HashMap<Key, Slot>,
    seen: HashSet<Key>,
    frame: u64,
    /// The slowest simulated fetch. Each poster waits a stable share of it.
    max_delay: Duration,
    /// The artwork cache.
    folder: Option<PathBuf>,
    /// Fetches missing artwork. None without a TMDB token, or offline.
    fetch: Option<Arc<Http>>,
    /// A title with no artwork gets a generated picture, for the sample
    /// shelves of layout checks. Otherwise it shows its name.
    paint: bool,
}

impl Posters {
    pub fn new(max_delay: Duration) -> Self {
        Self {
            slots: HashMap::new(),
            seen: HashSet::new(),
            frame: 0,
            max_delay,
            folder: None,
            fetch: None,
            paint: false,
        }
    }

    /// Paint a picture for titles with no artwork: generated cards only.
    pub fn painting(mut self, paint: bool) -> Self {
        self.paint = paint;
        self
    }

    /// Fetch missing artwork with `fetch`, or stop. Posters that were
    /// missing are tried again.
    pub fn set_fetch(&mut self, fetch: Option<Arc<Http>>) {
        self.fetch = fetch;
        self.slots
            .retain(|_, slot| !matches!(slot, Slot::Missing(_)));
    }

    /// Read TMDB posters from this artwork cache.
    pub fn with_artwork(mut self, folder: PathBuf) -> Self {
        self.folder = Some(folder);
        self
    }

    /// The poster for a card of `width` × `height` device pixels: its TMDB
    /// `artwork` if it has one, else generated art.
    pub fn get(
        &mut self,
        id: u64,
        artwork: Option<&str>,
        width: u32,
        height: u32,
        cx: &mut Context<Shell>,
    ) -> Poster {
        self.load(
            Key {
                id,
                artwork: artwork.map(hash),
                width,
                height,
                soft: false,
            },
            artwork,
            cx,
        )
    }

    /// The same art out of focus, to fill `width` × `height` device pixels
    /// behind a heading. It is painted small and stretched by the caller.
    pub fn backdrop(
        &mut self,
        id: u64,
        artwork: Option<&str>,
        width: u32,
        height: u32,
        cx: &mut Context<Shell>,
    ) -> Poster {
        let round = |v: u32| v.div_ceil(SOFT_STEP).max(1) * SOFT_STEP / SOFT_SCALE;
        self.load(
            Key {
                id,
                artwork: artwork.map(hash),
                width: round(width),
                height: round(height),
                soft: true,
            },
            artwork,
            cx,
        )
    }

    fn load(&mut self, key: Key, artwork: Option<&str>, cx: &mut Context<Shell>) -> Poster {
        let Key {
            id,
            width,
            height,
            soft,
            ..
        } = key;
        self.seen.insert(key);
        match self.slots.get_mut(&key) {
            Some(Slot::Ready(image, used, since)) => {
                *used = self.frame;
                return Poster::Ready(image.clone(), since.elapsed() < FRESH);
            }
            Some(Slot::Missing(since)) if since.elapsed() < RETRY => return Poster::Missing,
            Some(Slot::Loading(_)) => return Poster::Pending,
            Some(Slot::Missing(_)) | None => {}
        }
        // No artwork to read: the card shows the title's name, unless
        // generated cards want a picture.
        if artwork.is_none() && !self.paint {
            self.slots
                .insert(key, Slot::Missing(std::time::Instant::now()));
            return Poster::Missing;
        }
        let art = match (artwork, &self.folder) {
            (Some(path), Some(folder)) => {
                Some((path.to_owned(), folder.clone(), self.fetch.clone()))
            }
            _ => None,
        };
        let delay = match art {
            Some(_) => Duration::ZERO,
            None => self.max_delay.mul_f64((mix(id) % 1000) as f64 / 1000.),
        };
        let task = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let image = cx
                .background_spawn(async move {
                    let image = match art {
                        Some((path, folder, fetch)) => {
                            artwork_image(&folder, &path, fetch.as_deref(), width, height)
                        }
                        None => paint(id, width, height),
                    };
                    if soft { image.and_then(soften) } else { image }
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let slot = match image {
                    Some(image) => Slot::Ready(
                        Arc::new(image),
                        shell.posters.frame,
                        std::time::Instant::now(),
                    ),
                    None => Slot::Missing(std::time::Instant::now()),
                };
                shell.posters.slots.insert(key, slot);
                cx.notify();
            });
        });
        self.slots.insert(key, Slot::Loading(task));
        Poster::Pending
    }

    /// Call once per frame after every visible card asked for its poster.
    pub fn finish_frame(&mut self, window: &mut Window) {
        let seen = std::mem::take(&mut self.seen);
        // Dropping a task cancels the fetch for a card that left the view,
        // and one that was missing is asked for anew after a while anyway.
        self.slots.retain(|key, slot| match slot {
            Slot::Loading(_) => seen.contains(key),
            Slot::Missing(since) => seen.contains(key) || since.elapsed() < RETRY,
            Slot::Ready(..) => true,
        });
        let mut ready: Vec<(u64, Key)> = self
            .slots
            .iter()
            .filter_map(|(key, slot)| match slot {
                Slot::Ready(_, used, _) if !seen.contains(key) => Some((*used, *key)),
                _ => None,
            })
            .collect();
        // Posters in view are never evicted, even past the limit.
        let excess = self.loaded().saturating_sub(KEEP);
        ready.sort_unstable_by_key(|(used, _)| *used);
        for (_, key) in ready.into_iter().take(excess) {
            if let Some(Slot::Ready(image, ..)) = self.slots.remove(&key) {
                // Frees the texture GPUI uploaded for this image.
                let _ = window.drop_image(image);
            }
        }
        self.frame += 1;
    }

    pub fn loaded(&self) -> usize {
        self.slots
            .values()
            .filter(|s| matches!(s, Slot::Ready(..)))
            .count()
    }
}

/// A TMDB poster from the cache, cropped to fill `width` × `height`.
pub fn artwork_image(
    folder: &Path,
    path: &str,
    fetch: Option<&Http>,
    width: u32,
    height: u32,
) -> Option<RenderImage> {
    let name = crate::ui::discover::artwork_name(path)?;
    let file = folder.join(format!("w342-{name}"));
    for _ in 0..2 {
        if !file.is_file() {
            crate::ui::discover::poster(fetch?, folder, path)?;
        }
        match std::fs::read(&file)
            .map_err(|e| e.to_string())
            .and_then(|bytes| image::load_from_memory(&bytes).map_err(|e| e.to_string()))
        {
            Ok(decoded) => return cover(decoded.to_rgba8(), width, height),
            Err(e) => {
                log::warn!("Cached artwork is unreadable and was removed: {e}");
                let _ = std::fs::remove_file(&file);
                fetch?;
            }
        }
    }
    None
}

/// Crop the middle of `image` to the card's shape and scale it to fill it.
fn cover(image: RgbaImage, width: u32, height: u32) -> Option<RenderImage> {
    if width == 0 || height == 0 || image.width() == 0 || image.height() == 0 {
        return None;
    }
    let (w, h) = (image.width() as f32, image.height() as f32);
    let target = width as f32 / height as f32;
    let (cw, ch) = if w / h > target {
        ((h * target).round().max(1.), h)
    } else {
        (w, (w / target).round().max(1.))
    };
    let (x, y) = (((w - cw) / 2.) as u32, ((h - ch) / 2.) as u32);
    let cropped = image::imageops::crop_imm(&image, x, y, cw as u32, ch as u32).to_image();
    let mut scaled = image::imageops::resize(
        &cropped,
        width,
        height,
        image::imageops::FilterType::Triangle,
    );
    // GPUI expects BGRA.
    for pixel in scaled.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(RenderImage::new(vec![Frame::new(scaled)]))
}

/// Blur a small image until no edge is left in it.
fn soften(image: RenderImage) -> Option<RenderImage> {
    let size = image.size(0);
    let pixels = RgbaImage::from_raw(
        size.width.0 as u32,
        size.height.0 as u32,
        image.as_bytes(0)?.to_vec(),
    )?;
    let blurred = image::imageops::blur(&pixels, 3.);
    Some(RenderImage::new(vec![Frame::new(blurred)]))
}

fn hash(text: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn mix(mut x: u64) -> u64 {
    // SplitMix64: a stable, well-spread hash of the work ID.
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    let c = (1. - (2. * l - 1.).abs()) * s;
    let h = h.rem_euclid(360.) / 60.;
    let x = c * (1. - (h % 2. - 1.).abs());
    let [r, g, b] = match h as u32 {
        0 => [c, x, 0.],
        1 => [x, c, 0.],
        2 => [0., c, x],
        3 => [0., x, c],
        4 => [x, 0., c],
        _ => [c, 0., x],
    };
    let m = l - c / 2.;
    [r + m, g + m, b + m]
}

/// Generated stand-in art: a gradient sky, a sun and a horizon. One work in
/// 37 has no artwork, so the card must keep its placeholder.
pub fn paint(id: u64, width: u32, height: u32) -> Option<RenderImage> {
    let hash = mix(id);
    if hash.is_multiple_of(37) || width == 0 || height == 0 {
        return None;
    }
    let hue = (hash % 360) as f32;
    let top = hsl(hue, 0.55, 0.36);
    let bottom = hsl(hue + 40. + ((hash >> 9) % 120) as f32, 0.6, 0.12);
    let sun = hsl(hue + 180., 0.85, 0.62);
    let ground = hsl(hue + 200., 0.35, 0.08);
    let (w, h) = (width as f32, height as f32);
    let (cx, cy) = (w * (0.3 + ((hash >> 20) % 40) as f32 / 100.), h * 0.4);
    let radius = w * 0.2;
    let horizon = h * (0.62 + ((hash >> 30) % 12) as f32 / 100.);
    let mut bytes = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let fy = y as f32;
        let t = fy / h;
        for x in 0..width {
            let fx = x as f32;
            let mut rgb = [0f32; 3];
            for i in 0..3 {
                rgb[i] = top[i] * (1. - t) + bottom[i] * t;
            }
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let glow = (1. - (d - radius).max(0.) / (radius * 1.5))
                .clamp(0., 1.)
                .powi(2)
                * 0.35;
            let disc = (radius + 1. - d).clamp(0., 1.);
            for i in 0..3 {
                rgb[i] = rgb[i] + (sun[i] - rgb[i]) * disc.max(glow);
            }
            if fy > horizon {
                rgb = ground;
            }
            // GPUI expects BGRA.
            let [r, g, b] = rgb.map(|v| (v.clamp(0., 1.) * 255.) as u8);
            bytes.extend_from_slice(&[b, g, r, 255]);
        }
    }
    let buffer = RgbaImage::from_raw(width, height, bytes)?;
    Some(RenderImage::new(vec![Frame::new(buffer)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn art_is_stable_and_sized() {
        let id = (1..).find(|i| !mix(*i).is_multiple_of(37)).unwrap();
        let a = paint(id, 30, 45).unwrap();
        let b = paint(id, 30, 45).unwrap();
        assert_eq!(a.as_bytes(0).unwrap().len(), 30 * 45 * 4);
        assert_eq!(a.as_bytes(0), b.as_bytes(0));
        assert_ne!(
            paint(id + 1, 30, 45).and_then(|c| c.as_bytes(0).map(<[u8]>::to_vec)),
            a.as_bytes(0).map(<[u8]>::to_vec)
        );
    }

    #[test]
    fn cached_artwork_is_cropped_and_stale_files_are_dropped() {
        let folder = tempfile::tempdir().unwrap();
        // A wide red-and-blue image: the card keeps its middle.
        let mut wide = RgbaImage::new(40, 10);
        for (x, _, pixel) in wide.enumerate_pixels_mut() {
            pixel.0 = if (10..30).contains(&x) {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
        }
        let file = folder.path().join("w342-wide.png");
        wide.save(&file).unwrap();
        let art = artwork_image(folder.path(), "/wide.png", None, 4, 6).unwrap();
        let bytes = art.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), 4 * 6 * 4);
        // BGRA red.
        assert_eq!(&bytes[..4], &[0, 0, 255, 255]);
        // A truncated download no longer decodes: it is removed, and with
        // no way to fetch it again the card keeps its placeholder.
        std::fs::write(&file, b"\x89PNG\r\n").unwrap();
        assert!(artwork_image(folder.path(), "/wide.png", None, 4, 6).is_none());
        assert!(!file.exists());
        // Missing and offline: nothing is fetched.
        assert!(artwork_image(folder.path(), "/other.jpg", None, 4, 6).is_none());
        assert!(artwork_image(folder.path(), "/..", None, 4, 6).is_none());
    }

    #[test]
    fn a_backdrop_keeps_the_colours_and_loses_the_edges() {
        // Left half red, right half blue.
        let mut sharp = RgbaImage::new(40, 20);
        for (x, _, pixel) in sharp.enumerate_pixels_mut() {
            pixel.0 = if x < 20 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
        }
        let soft = soften(RenderImage::new(vec![Frame::new(sharp)])).unwrap();
        let bytes = soft.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), 40 * 20 * 4);
        let at = |x: usize| &bytes[(10 * 40 + x) * 4..][..3];
        // The ends keep their colour; the middle is a mix of both.
        assert!(at(0)[0] > 200 && at(0)[2] < 50, "{:?}", at(0));
        assert!(at(39)[2] > 200 && at(39)[0] < 50, "{:?}", at(39));
        assert!(at(20)[0] > 60 && at(20)[2] > 60, "{:?}", at(20));
    }

    #[test]
    fn some_works_have_no_art() {
        let missing = (1..2000).filter(|i| paint(*i, 2, 3).is_none()).count();
        assert!((20..=90).contains(&missing), "{missing}");
    }
}
