//! Finds black bars that are part of the picture itself, by looking at
//! pictures from all over the film. They come from a second libmpv (see
//! [`Pictures`]), so the one that plays is not disturbed, and a part of a
//! stream that is not here is passed over.
//!
//! One picture proves little: a night scene, a fade and a studio's logo are
//! black to the edge too. So what any picture shows is kept, and an edge is
//! only cut where enough of the pictures end at the same line.

use crate::pictures::{NoPicture, Picture, Pictures};
use crate::stream::Source;

/// Pictures looked at from all over the film. Of a film of two hours that
/// is one every four minutes, enough to meet the sequences some films show
/// in a taller shape.
const SPREAD: usize = 30;
/// Around the place it plays at, looked at when little else is here.
const NEAR: usize = 12;
/// Seconds between those: further apart than most shots are long.
const NEAR_STEP: f64 = 15.;
/// An edge needs this many pictures that end at the same line, and one in
/// four of those seen.
const AGREE: usize = 4;
/// Colours up to this, of 255, are black: encoders leave bars a little noisy.
const BLACK: u8 = 16;
/// Colours above this are surely picture. Between the two, an encoder's
/// ripples next to a bright edge look the same as a dark scene.
const BRIGHT: u8 = 48;
/// Those ripples reach this many pixels into the bar: a block of the encoder.
const RIPPLE: u32 = 16;
/// Bars thinner than one part in this many of the frame are not worth a cut.
const THIN: u32 = 100;
/// One edge's bar takes no more than one part in this many of the frame:
/// 2.76:1 in a 16:9 frame leaves 18% at each, a title on black far more.
const WIDEST: u32 = 4;

/// What the pictures showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bars {
    /// Pixels of black at the left, top, right and bottom edge of a frame of
    /// this size.
    Found { edges: [u32; 4], frame: (u32, u32) },
    /// The picture reaches its edges.
    None,
    /// Too little of the film is here to tell.
    NotHere,
    /// What was seen was too dark at the edges to tell.
    TooDark,
}

/// Look for black bars in a film of `duration` seconds that plays at `now`,
/// in frames of the size `frame`. `open` gives what is on this computer of
/// it: its reads must not wait for data. Blocks for a few seconds. Once
/// `enough` says so it takes no more pictures and answers from those it has.
pub fn find_bars(
    mut open: impl FnMut() -> Result<Source, String>,
    duration: f64,
    now: f64,
    frame: (u32, u32),
    enough: impl Fn() -> bool,
) -> Bars {
    let mut pictures: Option<Pictures> = None;
    // Several places can have the same picture. It counts once.
    let mut places: Vec<f64> = Vec::new();
    let mut seen: Vec<Black> = Vec::new();
    let mut missing = 0;
    let mut wanted = spread(duration, now);
    let mut near = false;
    loop {
        for at in std::mem::take(&mut wanted) {
            if enough() {
                break;
            }
            let taken = match pictures.take() {
                Some(open) => Ok(open),
                None => open()
                    .map_err(NoPicture::Now)
                    .and_then(|source| Pictures::whole(source, at)),
            }
            .and_then(|mut open| {
                let picture = open.at(at)?;
                Ok((open, picture))
            });
            let (open, picture) = match taken {
                Ok(taken) => taken,
                Err(NoPicture::Ever(_)) if places.is_empty() => return Bars::NotHere,
                Err(_) => {
                    missing += 1;
                    continue;
                }
            };
            let place = open.place();
            pictures = Some(open);
            if places.contains(&place) {
                continue;
            }
            places.push(place);
            // A crop belongs to one size of frame, so others say nothing.
            if (picture.width, picture.height) != frame {
                continue;
            }
            seen.extend(black(&picture));
            // Something shows at each edge: nothing is left to find.
            if !seen.is_empty() && least(&seen, |b| b.bright) == [0; 4] {
                return Bars::None;
            }
        }
        if near || missing == 0 || seen.len() >= NEAR {
            break;
        }
        near = true;
        wanted = around(duration, now);
    }
    judge(&seen, frame, missing)
}

/// Where the film is looked at: what plays now, which must not be cut into,
/// and places from its start to its end, without the first moments' logos
/// and the end credits. Not in their order, so that the first few are from
/// all over it too.
fn spread(duration: f64, now: f64) -> Vec<f64> {
    let (from, to) = (duration * 0.03, duration * 0.93);
    let step = (to - from) / (SPREAD - 1) as f64;
    std::iter::once(now)
        .chain((0..SPREAD).map(|i| from + step * (i * 11 % SPREAD) as f64))
        .collect()
}

/// Places a stream is likely to have: what was just played, and a little
/// that was read ahead.
fn around(duration: f64, now: f64) -> Vec<f64> {
    (0..NEAR)
        .map(|i| now + (3. - i as f64) * NEAR_STEP)
        .filter(|at| (0. ..duration).contains(at))
        .collect()
}

/// How much of a picture is black at its left, top, right and bottom edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Black {
    /// Up to the first line with anything in it.
    any: [u32; 4],
    /// Up to the first line that is surely picture.
    bright: [u32; 4],
}

/// None when all of it is black.
fn black(picture: &Picture) -> Option<Black> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let mut columns = vec![[0; 2]; width];
    let mut rows = vec![[0; 2]; height];
    for (row, line) in rows.iter_mut().zip(picture.bgra.chunks_exact(width * 4)) {
        for (column, [b, g, r, _]) in columns.iter_mut().zip(line.as_chunks::<4>().0) {
            let light = (*b).max(*g).max(*r);
            for (level, above) in [BLACK, BRIGHT].into_iter().enumerate() {
                let lit = usize::from(light > above);
                row[level] += lit;
                column[level] += lit;
            }
        }
    }
    let edges = |level: usize| {
        // A few specks in a line do not make it part of the picture.
        let ends = |lines: &[[usize; 2]], of: usize| {
            let lit = |count: &[usize; 2]| count[level] * 500 > of;
            let first = lines.iter().position(lit)?;
            let last = lines.iter().rposition(lit)?;
            Some((first as u32, (lines.len() - 1 - last) as u32))
        };
        let (left, right) = ends(&columns, height)?;
        let (top, bottom) = ends(&rows, width)?;
        Some([left, top, right, bottom])
    };
    let any = edges(0)?;
    Some(Black {
        any,
        bright: edges(1).unwrap_or(any),
    })
}

/// The least black any picture has at each edge: the largest picture seen
/// stays whole.
fn least(seen: &[Black], edges: impl Fn(&Black) -> [u32; 4]) -> [u32; 4] {
    std::array::from_fn(|edge| seen.iter().map(|b| edges(b)[edge]).min().unwrap_or(0))
}

fn judge(seen: &[Black], (width, height): (u32, u32), missing: usize) -> Bars {
    let sizes = [width, height, width, height];
    let (any, bright) = (least(seen, |b| b.any), least(seen, |b| b.bright));
    let least: [u32; 4] = std::array::from_fn(|edge| {
        if bright[edge].saturating_sub(any[edge]) <= RIPPLE {
            bright[edge]
        } else {
            any[edge]
        }
    });
    let needed = AGREE.max(seen.len().div_ceil(4));
    // Dark scenes end anywhere, bars at one line.
    let agreed = |edge: usize| {
        let near = sizes[edge] / 400 + 1;
        seen.iter().any(|one| {
            seen.iter()
                .filter(|other| other.bright[edge].abs_diff(one.bright[edge]) <= near)
                .count()
                >= needed
        })
    };
    let bar = |edges: [u32; 4], edge: usize| edges[edge] * THIN >= sizes[edge];
    // One edge in doubt puts the others in doubt too. A film's pictures
    // reach the edges that have no bar. A title that stands still on black
    // ends at the same lines above and below in each picture, but not at the
    // sides.
    let doubt =
        |edge: usize| bar(least, edge) && (!agreed(edge) || least[edge] * WIDEST > sizes[edge]);
    if !seen.is_empty() && !(0..4).any(|edge| bar(least, edge)) {
        Bars::None
    } else if !seen.is_empty() && !(0..4).any(doubt) {
        Bars::Found {
            edges: std::array::from_fn(|edge| if agreed(edge) { least[edge] } else { 0 }),
            frame: (width, height),
        }
    } else if missing > 0 && seen.len() < NEAR {
        Bars::NotHere
    } else {
        Bars::TooDark
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: (u32, u32) = (3840, 2160);
    const BARRED: [u32; 4] = [0, 276, 0, 276];

    fn found(edges: [u32; 4]) -> Bars {
        Bars::Found {
            edges,
            frame: FRAME,
        }
    }

    fn judge(seen: &[[u32; 4]], missing: usize) -> Bars {
        let seen: Vec<Black> = seen
            .iter()
            .map(|&edges| Black {
                any: edges,
                bright: edges,
            })
            .collect();
        super::judge(&seen, FRAME, missing)
    }

    #[test]
    fn the_largest_picture_seen_stays_whole() {
        let mut seen = vec![BARRED; 20];
        assert_eq!(judge(&seen, 0), found(BARRED));
        // Dark scenes seem to have larger bars.
        seen.extend([[900, 700, 40, 1000]; 6]);
        assert_eq!(judge(&seen, 0), found(BARRED));
        // One sequence in a taller shape.
        seen.push([0, 60, 0, 60]);
        assert_eq!(judge(&seen, 0), found([0, 60, 0, 60]));
        // A line of burned-in subtitles in the lower bar.
        seen.push([800, 1900, 800, 20]);
        assert_eq!(judge(&seen, 0), found([0, 60, 0, 20]));
        // And one that fills the frame.
        seen.push([0; 4]);
        assert_eq!(judge(&seen, 0), Bars::None);
    }

    #[test]
    fn dark_scenes_alone_are_no_bars() {
        // Black to the edge, but never to the same line.
        let dark: Vec<[u32; 4]> = (1..=16).map(|i| [i * 40, i * 60, i * 50, i * 55]).collect();
        assert_eq!(judge(&dark, 0), Bars::TooDark);
        // Nor are a few pictures, however well they agree.
        assert_eq!(judge(&[BARRED; 3], 0), Bars::TooDark);
        assert_eq!(judge(&[BARRED; 3], 20), Bars::NotHere);
        assert_eq!(judge(&[], 0), Bars::TooDark);
        assert_eq!(judge(&[], 9), Bars::NotHere);
        // Real bars above and below, and one side that is often dark.
        let sides: Vec<[u32; 4]> = (0..16).map(|i| [i * 40, 276, 0, 276]).collect();
        assert_eq!(judge(&sides, 0), found(BARRED));
        // Titles on black at the start of a stream: lines of one height and
        // many widths, and one that does not move.
        let titles: Vec<[u32; 4]> = (1..=8).map(|i| [i * 90, 400, i * 80, 400]).collect();
        assert_eq!(judge(&titles, 20), Bars::NotHere);
        assert_eq!(judge(&[[900, 800, 900, 800]; 8], 20), Bars::NotHere);
        // A bar above, and pictures that never say where the one below ends.
        let above: Vec<[u32; 4]> = (1..=16).map(|i| [0, 276, 0, 276 + i * 40]).collect();
        assert_eq!(judge(&above, 0), Bars::TooDark);
    }

    #[test]
    fn a_dirty_edge_is_not_a_bar() {
        assert_eq!(judge(&[[2, 0, 4, 0]; 20], 0), Bars::None);
        assert_eq!(judge(&[[2, 276, 4, 276]; 20], 0), found([2, 276, 4, 276]));
    }

    #[test]
    fn an_encoders_ripples_are_not_picture_and_a_dark_scene_is() {
        let black = |any| Black {
            any,
            bright: BARRED,
        };
        let ripples = [black([0, 268, 0, 262]); 20];
        assert_eq!(super::judge(&ripples, FRAME, 0), found(BARRED));
        // A taller sequence with nothing bright in it.
        let mut dark = ripples.to_vec();
        dark.push(black([0, 60, 0, 60]));
        assert_eq!(super::judge(&dark, FRAME, 0), found([0, 60, 0, 60]));
    }

    #[test]
    fn black_is_measured_from_each_edge() {
        let picture = |lit: &dyn Fn(usize, usize) -> u8| Picture {
            width: 600,
            height: 400,
            bgra: (0..400)
                .flat_map(|y| (0..600).map(move |x| (x, y)))
                .flat_map(|(x, y)| [lit(x, y), 0, 0, 255])
                .collect(),
        };
        let boxed = |x: usize, y: usize| (30..580).contains(&x) && (50..340).contains(&y);
        let bars = |any, bright| Some(Black { any, bright });
        let edges = [30, 50, 20, 60];
        let seen = black(&picture(&|x, y| if boxed(x, y) { 90 } else { 9 }));
        assert_eq!(seen, bars(edges, edges));
        // Only dim, or dim around what is bright.
        let seen = black(&picture(&|x, y| if boxed(x, y) { 30 } else { 9 }));
        assert_eq!(seen, bars(edges, edges));
        let seen = black(&picture(&|x, y| if boxed(x, y) { 90 } else { 30 }));
        assert_eq!(seen, bars([0; 4], edges));
        assert_eq!(black(&picture(&|_, _| BLACK)), None);
        // One bright speck in the bar.
        let speck = |x, y| {
            if boxed(x, y) || (x, y) == (300, 5) {
                90
            } else {
                0
            }
        };
        assert_eq!(black(&picture(&speck)), bars(edges, edges));
    }

    #[test]
    fn it_looks_all_over_the_film_and_then_near_the_place() {
        let places = spread(7200., 100.);
        assert_eq!((places.len(), places[0]), (SPREAD + 1, 100.));
        let mut places = places[1..].to_vec();
        assert!(places[..4].iter().any(|at| *at > 5000.), "{places:?}");
        places.sort_by(f64::total_cmp);
        assert!((places[0] - 216.).abs() < 1. && (places[SPREAD - 1] - 6696.).abs() < 1.);
        assert!(places.windows(2).all(|p| p[1] - p[0] > 100.));
        let near = around(7200., 100.);
        assert_eq!((near[0], *near.last().unwrap()), (145., 10.));
        assert_eq!(around(50., 40.), [40., 25., 10.]);
    }
}
