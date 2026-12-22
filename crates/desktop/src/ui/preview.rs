//! The picture over the seek bar: what the film shows at the place under the
//! pointer. A second player without a window takes it from what is on this
//! computer already (see `torflix_player::Pictures`), so a part of a stream
//! that has not arrived shows its time only, and nothing is fetched for it.
//!
//! One picture is taken at a time, and always of the place asked for last:
//! where the pointer has been on its way there does not matter any more.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{Context, RenderImage, Task, Window};
use torflix_player::{NoPicture, Picture, Pictures};

use crate::sources::{self, Keep, Origin};
use crate::ui::home::Shell;

/// Pictures kept, each about a third of a megabyte.
const KEEP: usize = 64;
/// A place that had none is tried again after this long: a stream may have
/// got there.
const AGAIN: Duration = Duration::from_secs(5);
/// The file is closed this long after the last picture was looked at.
const IDLE: Duration = Duration::from_secs(10);

/// The file the pictures come from, while it is open.
type Open = Arc<Mutex<Option<Pictures>>>;

/// A picture to take.
pub(crate) struct Ask {
    pub origin: Origin,
    keep: Keep,
    /// Seconds into the file.
    pub at: f64,
    open: Open,
}

pub(crate) type TakePicture = fn(&Ask) -> Result<Picture, NoPicture>;

/// Take a picture, opening the file when it is not. Blocks for about a tenth
/// of a second.
pub(crate) fn take_picture(ask: &Ask) -> Result<Picture, NoPicture> {
    let mut open = ask.open.lock().unwrap_or_else(|e| e.into_inner());
    let mut pictures = match open.take() {
        Some(pictures) => pictures,
        None => {
            let source = sources::on_disk(&ask.origin, &ask.keep).map_err(NoPicture::Now)?;
            Pictures::open(source, ask.at)?
        }
    };
    let picture = pictures.at(ask.at)?;
    // Kept open only when it worked: a read that failed leaves libmpv at
    // what it takes for the end of the file.
    *open = Some(pictures);
    Ok(picture)
}

/// Which file `origin` is, to tell when another one plays.
fn name(origin: &Origin) -> String {
    match origin {
        Origin::File(path) => path.to_string_lossy().into_owned(),
        Origin::Torrent {
            info_hash, file, ..
        } => format!("{info_hash}/{file}"),
    }
}

/// How far apart the places are that have a picture of their own, in
/// seconds: about a pixel of the bar, and no further than most films have
/// frames to take one from.
fn step(duration: f64) -> f64 {
    (duration / 1000.).clamp(1., 5.)
}

/// What is known of a place.
enum Place {
    Picture(Arc<RenderImage>, u64),
    /// It had none when it was asked for.
    Missing(Instant),
}

/// The pictures of what plays.
#[derive(Default)]
pub struct Previews {
    of: Option<String>,
    open: Open,
    places: HashMap<u32, Place>,
    /// The last place asked for, until its picture is being taken.
    wanted: Option<u32>,
    /// The place whose picture is being taken.
    taking: Option<(u32, Task<()>)>,
    /// The place whose picture is up. It stays there while the next one is
    /// taken.
    shown: Option<u32>,
    /// This file has none.
    never: bool,
    /// The seek bar asked for one in this frame.
    asked: bool,
    /// Closes the file once nobody has looked for a while. It stays when it
    /// has, until somebody looks again.
    closing: Option<Task<()>>,
    /// Images GPUI may still hold a texture of.
    retired: Vec<Arc<RenderImage>>,
    /// Counts what was asked for, to tell which picture was used last.
    asks: u64,
}

impl Previews {
    /// Start over with another file, or with none.
    fn become_of(&mut self, of: Option<String>, cx: &Context<Shell>) {
        self.close(cx);
        let retired = self.places.drain().filter_map(|(_, place)| match place {
            Place::Picture(image, _) => Some(image),
            Place::Missing(_) => None,
        });
        self.retired.extend(retired);
        self.of = of;
        (self.wanted, self.taking, self.shown) = (None, None, None);
        (self.never, self.closing) = (false, None);
    }

    /// Let go of the file, away from the window: libmpv takes a moment.
    fn close(&mut self, cx: &Context<Shell>) {
        let open = std::mem::take(&mut self.open);
        cx.background_executor()
            .spawn(async move { drop(open) })
            .detach();
    }

    /// The picture that is up, if one is.
    fn up(&mut self) -> Option<Arc<RenderImage>> {
        self.asks += 1;
        match self.places.get_mut(&self.shown?)? {
            Place::Picture(image, used) => {
                *used = self.asks;
                Some(image.clone())
            }
            Place::Missing(_) => None,
        }
    }

    /// Forget the pictures that were looked at longest ago.
    fn trim(&mut self) {
        let mut used: Vec<(u64, u32)> = self
            .places
            .iter()
            .filter_map(|(place, known)| match known {
                Place::Picture(_, used) if self.shown != Some(*place) => Some((*used, *place)),
                _ => None,
            })
            .collect();
        used.sort_unstable();
        let excess = used.len().saturating_sub(KEEP);
        for (_, place) in used.into_iter().take(excess) {
            if let Some(Place::Picture(image, _)) = self.places.remove(&place) {
                self.retired.push(image);
            }
        }
    }
}

impl Shell {
    /// The picture to show for `at` seconds of what plays, which is
    /// `duration` long. When it has to be taken first, the one before stays
    /// up meanwhile. None when there is none to show. Called while the seek
    /// bar is drawn with the pointer on it.
    pub(crate) fn preview(
        &mut self,
        at: f64,
        duration: f64,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let origin = self.session.as_ref()?.switcher.origin.as_ref()?;
        let of = name(origin);
        if self.previews.of.as_ref() != Some(&of) {
            self.previews.become_of(Some(of), cx);
        }
        let previews = &mut self.previews;
        if previews.never {
            return None;
        }
        previews.asked = true;
        previews.closing = None;
        let place = (at / step(duration)) as u32;
        let now = cx.background_executor().now();
        match previews.places.get(&place) {
            Some(Place::Picture(..)) => {
                (previews.shown, previews.wanted) = (Some(place), None);
            }
            Some(Place::Missing(since)) if now.duration_since(*since) < AGAIN => {
                (previews.shown, previews.wanted) = (None, None);
            }
            _ if previews.taking.as_ref().is_some_and(|(p, _)| *p == place) => {
                previews.wanted = None;
            }
            _ => {
                previews.wanted = Some(place);
                self.take_wanted(duration, cx);
            }
        }
        self.previews.up()
    }

    /// Take the picture that is wanted now, unless one is being taken: then
    /// it is next.
    fn take_wanted(&mut self, duration: f64, cx: &mut Context<Self>) {
        let previews = &mut self.previews;
        if previews.taking.is_some() {
            return;
        }
        let Some(switcher) = self.session.as_ref().map(|s| &s.switcher) else {
            return;
        };
        let (Some(origin), Some(place)) = (switcher.origin.clone(), previews.wanted.take()) else {
            return;
        };
        let step = step(duration);
        let ask = Ask {
            origin,
            keep: switcher.keep.clone(),
            // In the middle of the places it stands for.
            at: ((f64::from(place) + 0.5) * step).min(duration),
            open: previews.open.clone(),
        };
        let take = self.take_picture;
        let task = cx.spawn(async move |this, cx| {
            let taken = cx
                .background_executor()
                .spawn(async move { take(&ask) })
                .await;
            // Another file by now has dropped this task.
            let _ = this.update(cx, |shell, cx| {
                let previews = &mut shell.previews;
                previews.taking = None;
                match taken {
                    Ok(picture) => {
                        previews.asks += 1;
                        let known = match image(picture) {
                            Some(image) => Place::Picture(image, previews.asks),
                            None => Place::Missing(cx.background_executor().now()),
                        };
                        previews.places.insert(place, known);
                        previews.trim();
                    }
                    Err(NoPicture::Now(why)) => {
                        log::debug!("No picture at {place}: {why}");
                        let since = cx.background_executor().now();
                        previews.places.insert(place, Place::Missing(since));
                    }
                    Err(NoPicture::Ever(why)) => {
                        log::info!("No pictures over the seek bar: {why}");
                        previews.never = true;
                        previews.close(cx);
                    }
                }
                shell.take_wanted(duration, cx);
                cx.notify();
            });
        });
        previews.taking = Some((place, task));
    }

    /// Call once per frame after the player was drawn.
    pub(crate) fn finish_previews(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previews = &mut self.previews;
        if self.session.is_none() && previews.of.is_some() {
            previews.become_of(None, cx);
        }
        if !std::mem::take(&mut previews.asked) && previews.of.is_some() {
            // The pointer left the bar: the next picture is not for here.
            (previews.wanted, previews.shown) = (None, None);
            if previews.closing.is_none() {
                previews.closing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(IDLE).await;
                    let _ = this.update(cx, |shell, cx| shell.previews.close(cx));
                }));
            }
        }
        for image in previews.retired.drain(..) {
            // Frees the texture GPUI uploaded for this image.
            let _ = window.drop_image(image);
        }
    }
}

fn image(picture: Picture) -> Option<Arc<RenderImage>> {
    // GPUI takes blue first, whatever the type says.
    let buffer = image::RgbaImage::from_raw(picture.width, picture.height, picture.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_on_this_computer_gives_its_pictures() {
        let film = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../player/tests/fixtures/pattern-b.mkv"
        );
        let ask = |path: &str, at| Ask {
            origin: Origin::File(path.into()),
            keep: Keep::default(),
            at,
            open: Open::default(),
        };
        let mut early = ask(film, 2.5);
        let first = take_picture(&early).unwrap();
        assert!(early.open.lock().unwrap().is_some(), "open for the next");
        early.at = 20.5;
        assert_ne!(take_picture(&early).unwrap(), first);
        assert_eq!(take_picture(&ask(film, 2.5)).unwrap(), first);

        let gone = ask("gone.mkv", 1.);
        assert!(matches!(take_picture(&gone), Err(NoPicture::Now(_))));
        assert!(gone.open.lock().unwrap().is_none());
    }

    #[test]
    fn places_are_about_a_pixel_of_the_bar_apart() {
        assert_eq!(step(30.), 1.);
        assert_eq!(step(2700.), 2.7);
        assert_eq!(step(9000.), 5.);
    }
}
