//! The app's icons, drawn as paths on a 24 unit grid: no image files and no
//! font that may lack the glyph. Each takes the colour and size it is given
//! and scales with the text size.

use gpui::{IntoElement, PathBuilder, Pixels, Point, Styled, canvas, point, px, rgb};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Stop,
    /// An arrow to the left: back to the page before.
    Back,
    /// A turn backwards, for a number inside it.
    Replay,
    /// A turn forwards, for a number inside it.
    Forward,
    Fullscreen,
    Windowed,
    Subtitles,
    /// Sound waves side by side: which audio track plays.
    Audio,
    Sources,
    Details,
    /// A speaker that sounds: how loud it plays.
    Volume,
    /// A speaker crossed out: the sound is off.
    Muted,
    /// On to the next episode.
    Next,
    /// A star in outline: not a favorite yet.
    Star,
    /// A star filled in: a favorite.
    Starred,
    /// Bars that rise: how good it was.
    Rating,
    /// Add something.
    Plus,
    /// It is on: followed.
    Check,
    /// More below: unfold.
    Down,
    /// Fold away again.
    Up,
    /// More to the left.
    Left,
    /// More to the right.
    Right,
    /// Three dots: what else there is to do.
    More,
}

/// A five-pointed star.
const STAR: &[(f32, f32)] = &[
    (12., 3.5),
    (14.29, 9.34),
    (20.56, 9.72),
    (15.71, 13.71),
    (17.29, 19.78),
    (12., 16.4),
    (6.71, 19.78),
    (8.29, 13.71),
    (3.44, 9.72),
    (9.71, 9.34),
];
/// The star's outline: around once, and past its first corner to close it.
const STAR_LINE: &[(f32, f32)] = &[
    (12., 3.5),
    (14.29, 9.34),
    (20.56, 9.72),
    (15.71, 13.71),
    (17.29, 19.78),
    (12., 16.4),
    (6.71, 19.78),
    (8.29, 13.71),
    (3.44, 9.72),
    (9.71, 9.34),
    (12., 3.5),
    (14.29, 9.34),
];

/// A speaker seen from the side.
const SPEAKER: &[(f32, f32)] = &[
    (3.5, 9.),
    (7.5, 9.),
    (12.5, 4.5),
    (12.5, 19.5),
    (7.5, 15.),
    (3.5, 15.),
];

/// What an icon is made of, in grid units.
enum Shape {
    Fill(&'static [(f32, f32)]),
    /// An open line through the points.
    Line(&'static [(f32, f32)]),
    /// Part of a circle, clockwise from `from` to `to` by the long way.
    Arc {
        from: (f32, f32),
        to: (f32, f32),
        radius: f32,
    },
    /// A curve from the first point to the last, bent towards the middle.
    Curve([(f32, f32); 3]),
}

fn shapes(icon: Icon) -> &'static [Shape] {
    use Shape::*;
    match icon {
        Icon::Play => &[Fill(&[(7.5, 4.5), (19.5, 12.), (7.5, 19.5)])],
        Icon::Pause => &[
            Fill(&[(6., 5.), (10.5, 5.), (10.5, 19.), (6., 19.)]),
            Fill(&[(13.5, 5.), (18., 5.), (18., 19.), (13.5, 19.)]),
        ],
        Icon::Stop => &[Fill(&[(6., 6.), (18., 6.), (18., 18.), (6., 18.)])],
        Icon::Back => &[
            Line(&[(20., 12.), (5., 12.)]),
            Line(&[(11.5, 5.5), (5., 12.), (11.5, 18.5)]),
        ],
        Icon::Replay => &[
            Arc {
                from: (12., 5.),
                to: (5.07, 9.),
                radius: 8.,
            },
            Fill(&[(12., 1.5), (7.5, 5.), (12., 8.5)]),
        ],
        Icon::Forward => &[
            Arc {
                from: (18.93, 9.),
                to: (12., 5.),
                radius: 8.,
            },
            Fill(&[(12., 1.5), (16.5, 5.), (12., 8.5)]),
        ],
        Icon::Fullscreen => &[
            Line(&[(4., 9.5), (4., 4.), (9.5, 4.)]),
            Line(&[(14.5, 4.), (20., 4.), (20., 9.5)]),
            Line(&[(20., 14.5), (20., 20.), (14.5, 20.)]),
            Line(&[(9.5, 20.), (4., 20.), (4., 14.5)]),
        ],
        Icon::Windowed => &[
            Line(&[(4., 9.5), (9.5, 9.5), (9.5, 4.)]),
            Line(&[(14.5, 4.), (14.5, 9.5), (20., 9.5)]),
            Line(&[(20., 14.5), (14.5, 14.5), (14.5, 20.)]),
            Line(&[(9.5, 20.), (9.5, 14.5), (4., 14.5)]),
        ],
        Icon::Subtitles => &[
            Line(&[
                (3., 5.),
                (21., 5.),
                (21., 19.),
                (3., 19.),
                (3., 5.),
                (21., 5.),
            ]),
            Line(&[(6.5, 10.5), (10.5, 10.5)]),
            Line(&[(13., 10.5), (17.5, 10.5)]),
            Line(&[(6.5, 14.5), (13., 14.5)]),
            Line(&[(15.5, 14.5), (17.5, 14.5)]),
        ],
        Icon::Audio => &[
            Line(&[(4., 10.), (4., 14.)]),
            Line(&[(8., 6.5), (8., 17.5)]),
            Line(&[(12., 9.), (12., 15.)]),
            Line(&[(16., 4.5), (16., 19.5)]),
            Line(&[(20., 10.), (20., 14.)]),
        ],
        Icon::Volume => &[
            Fill(SPEAKER),
            Curve([(15.5, 8.5), (18.5, 12.), (15.5, 15.5)]),
            Curve([(18., 5.5), (23.5, 12.), (18., 18.5)]),
        ],
        Icon::Muted => &[
            Fill(SPEAKER),
            Line(&[(16., 9.), (22., 15.)]),
            Line(&[(22., 9.), (16., 15.)]),
        ],
        Icon::Next => &[
            Fill(&[(5., 5.), (15.5, 12.), (5., 19.)]),
            Fill(&[(17., 5.), (19.5, 5.), (19.5, 19.), (17., 19.)]),
        ],
        Icon::Star => &[Line(STAR_LINE)],
        Icon::Starred => &[Fill(STAR), Line(STAR_LINE)],
        Icon::Rating => &[
            Fill(&[(4., 13.5), (8., 13.5), (8., 19.5), (4., 19.5)]),
            Fill(&[(10., 9.), (14., 9.), (14., 19.5), (10., 19.5)]),
            Fill(&[(16., 4.5), (20., 4.5), (20., 19.5), (16., 19.5)]),
        ],
        Icon::Plus => &[
            Line(&[(12., 5.), (12., 19.)]),
            Line(&[(5., 12.), (19., 12.)]),
        ],
        Icon::More => &[
            Fill(&[
                (6.94, 12.80),
                (5.80, 13.94),
                (4.20, 13.94),
                (3.06, 12.80),
                (3.06, 11.20),
                (4.20, 10.06),
                (5.80, 10.06),
                (6.94, 11.20),
            ]),
            Fill(&[
                (13.94, 12.80),
                (12.80, 13.94),
                (11.20, 13.94),
                (10.06, 12.80),
                (10.06, 11.20),
                (11.20, 10.06),
                (12.80, 10.06),
                (13.94, 11.20),
            ]),
            Fill(&[
                (20.94, 12.80),
                (19.80, 13.94),
                (18.20, 13.94),
                (17.06, 12.80),
                (17.06, 11.20),
                (18.20, 10.06),
                (19.80, 10.06),
                (20.94, 11.20),
            ]),
        ],
        Icon::Check => &[Line(&[(4.5, 12.5), (9.5, 17.5), (19.5, 6.5)])],
        Icon::Down => &[Line(&[(6., 9.5), (12., 15.5), (18., 9.5)])],
        Icon::Up => &[Line(&[(6., 14.5), (12., 8.5), (18., 14.5)])],
        Icon::Left => &[Line(&[(14.5, 6.), (8.5, 12.), (14.5, 18.)])],
        Icon::Right => &[Line(&[(9.5, 6.), (15.5, 12.), (9.5, 18.)])],
        Icon::Sources => &[
            Line(&[(9., 6.5), (20.5, 6.5)]),
            Line(&[(9., 12.), (20.5, 12.)]),
            Line(&[(9., 17.5), (20.5, 17.5)]),
            Fill(&[(3.5, 5.), (6.5, 5.), (6.5, 8.), (3.5, 8.)]),
            Fill(&[(3.5, 10.5), (6.5, 10.5), (6.5, 13.5), (3.5, 13.5)]),
            Fill(&[(3.5, 16.), (6.5, 16.), (6.5, 19.), (3.5, 19.)]),
        ],
        Icon::Details => &[
            Arc {
                from: (12., 3.5),
                to: (11.9, 3.5),
                radius: 8.5,
            },
            Line(&[(12., 11.), (12., 17.)]),
            Fill(&[(10.8, 6.6), (13.2, 6.6), (13.2, 9.), (10.8, 9.)]),
        ],
    }
}

/// `icon` in a square of `size` pixels at 100% text.
pub fn icon(icon: Icon, size: f32, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 24.;
            let at = |(x, y): (f32, f32)| -> Point<Pixels> {
                point(bounds.origin.x + unit * x, bounds.origin.y + unit * y)
            };
            let stroke = || PathBuilder::stroke(unit * 2.);
            for shape in shapes(icon) {
                let path = match shape {
                    Shape::Fill(points) => {
                        let mut path = PathBuilder::fill();
                        let points: Vec<_> = points.iter().copied().map(at).collect();
                        path.add_polygon(&points, true);
                        path
                    }
                    Shape::Line(points) => {
                        let mut path = stroke();
                        path.move_to(at(points[0]));
                        for p in &points[1..] {
                            path.line_to(at(*p));
                        }
                        path
                    }
                    Shape::Arc { from, to, radius } => {
                        let mut path = stroke();
                        path.move_to(at(*from));
                        let radius = unit * *radius;
                        path.arc_to(point(radius, radius), px(0.), true, true, at(*to));
                        path
                    }
                    Shape::Curve([from, bend, to]) => {
                        let mut path = stroke();
                        path.move_to(at(*from));
                        path.curve_to(at(*to), at(*bend));
                        path
                    }
                };
                // Nothing is drawn for a path that cannot be built.
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(color));
                }
            }
        },
    )
    .size(gpui::rems(size / 16.))
    .flex_none()
}
