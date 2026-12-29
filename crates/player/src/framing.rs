#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Top,
    Right,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Toggle pause.
    Pause,
    /// Pause (true) or play (false), whatever it does now: a media key's
    /// discrete Play or Pause, which pressing twice does not undo.
    Paused(bool),
    Seek(i32),
    /// Jump to this many milliseconds from the start.
    SeekTo(u64),
    Fullscreen,
    Windowed,
    Fit,
    Fill,
    /// Find black bars in the picture and cut them away. The host looks for
    /// them, with [`crate::find_bars`], and answers with a [`Action::Cut`].
    Bars,
    /// Cut the whole frame to this shape, width to height, around its middle.
    Shape(u32, u32),
    /// Cut this many pixels from the left, top, right and bottom edge of a
    /// frame of this size.
    Cut([u32; 4], (u32, u32)),
    Crop(Edge, i32),
    Zoom(i32),
    Pan(i32, i32),
    /// Raise or lower the subtitles by this many percent of the picture's
    /// height. The host keeps where they stand, and answers with a
    /// [`Action::SubtitleLift`].
    Subtitle(i32),
    /// Raise the subtitles this many percent of the picture's height.
    SubtitleLift(u8),
    /// The host's controls cover this many percent of the window's height,
    /// from the bottom: the subtitles stand above them meanwhile.
    Covered(u8),
    /// Select an audio track by player ID.
    Audio(i32),
    /// Select a subtitle track by player ID, or 0 for none.
    Subtitles(i32),
    /// Show subtitles this many milliseconds later (negative: earlier).
    SubtitleDelay(i32),
    /// Set the subtitle delay to this many milliseconds.
    SubtitleDelayTo(i32),
    /// Draw subtitles at this many percent of their usual size.
    SubtitleSize(u8),
    /// Louder or quieter by this many percent.
    Volume(i32),
    /// Set how loud it plays, in percent.
    VolumeTo(u8),
    /// The sound off, or back on.
    Mute,
    Reset,
    Quit,
}

/// The picture shapes films and series come in, width to height, and what
/// each is called.
pub const SHAPES: &[(u32, u32, &str)] = &[
    (4, 3, "4:3"),
    (16, 9, "16:9"),
    (185, 100, "1.85:1"),
    (2, 1, "2:1"),
    (220, 100, "2.20:1"),
    (235, 100, "2.35:1"),
    (239, 100, "2.39:1"),
];

/// Shapes closer than this are one shape: 2.40:1 is 2.39:1.
const SAME_SHAPE: f64 = 0.008;

/// What a shape is called: one of [`SHAPES`], or its own number.
pub fn shape_name(shape: f64) -> String {
    SHAPES
        .iter()
        .find(|(w, h, _)| same_shape(shape, f64::from(*w) / f64::from(*h)))
        .map_or_else(|| format!("{shape:.2}:1"), |(_, _, name)| (*name).into())
}

fn same_shape(a: f64, b: f64) -> bool {
    (a / b - 1.).abs() < SAME_SHAPE
}

/// What to cut from each edge of a frame to give it a shape. `pixel` is how
/// wide its pixels are for their height.
pub(crate) fn cut_to(shape: f64, (width, height): (u32, u32), pixel: f64) -> [u32; 4] {
    let (w, h) = (f64::from(width) * pixel, f64::from(height));
    if same_shape(shape, w / h) {
        return [0; 4];
    }
    // Colour is stored for pairs of lines. Rounded to keep more, not less,
    // with a little for sums that fall just short of a whole number.
    let each = |extra: f64| (extra / 4. + 0.001).floor() as u32 * 2;
    if shape > w / h {
        let bar = each(h - w / shape);
        [0, bar, 0, bar]
    } else {
        let bar = each((w - h * shape) / pixel);
        [bar, 0, bar, 0]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Framing {
    pub edges: [u32; 4],
    pub fill: bool,
    pub zoom: i32,
    pub pan: [i32; 2],
    pub subtitle_lift: i32,
    /// What the host's controls cover at the bottom, in percent.
    pub covered: i32,
}

impl Framing {
    pub fn scale(&self) -> f32 {
        2f32.powf(self.zoom as f32 / 10.)
    }

    /// Where the subtitles stand, as mpv's `sub-pos`: 100 is the bottom.
    pub(crate) fn subtitle_position(&self) -> i32 {
        100 - (self.subtitle_lift + self.covered).clamp(0, 90)
    }

    pub(crate) fn adjust(&mut self, action: Action, width: u32, height: u32) -> Result<(), String> {
        let mut next = *self;
        match action {
            Action::Fit | Action::Fill => {
                next.fill = action == Action::Fill;
                next.zoom = 0;
                next.pan = [0, 0];
            }
            Action::Cut(edges, frame) => {
                if (width, height) != frame {
                    return Err("The picture changed, so it was not cut".into());
                }
                next.edges = edges;
            }
            Action::Crop(edge, delta) => {
                let value = &mut next.edges[edge as usize];
                *value = value.saturating_add_signed(delta);
            }
            Action::Zoom(delta) => next.zoom = (next.zoom + delta).clamp(-10, 20),
            Action::Pan(x, y) => {
                next.pan[0] = (next.pan[0] + x).clamp(-10, 10);
                next.pan[1] = (next.pan[1] + y).clamp(-10, 10);
            }
            // The picture's framing: the subtitles stay where they are.
            Action::Reset => {
                next = Self {
                    subtitle_lift: self.subtitle_lift,
                    covered: self.covered,
                    ..Self::default()
                }
            }
            _ => return Ok(()),
        }
        let [left, top, right, bottom] = next.edges;
        if left.saturating_add(right) >= width || top.saturating_add(bottom) >= height {
            return Err("Crop must leave a visible picture".into());
        }
        *self = next;
        Ok(())
    }

    pub(crate) fn crop(&self, width: u32, height: u32) -> String {
        let [left, top, right, bottom] = self.edges;
        if self.edges == [0; 4]
            || left.saturating_add(right) >= width
            || top.saturating_add(bottom) >= height
        {
            return String::new();
        }
        format!(
            "{}x{}+{left}+{top}",
            width - left - right,
            height - top - bottom
        )
    }

    /// The shape of what is left of a frame, width to height.
    pub(crate) fn shape(&self, (width, height): (u32, u32), pixel: f64) -> Option<f64> {
        let [left, top, right, bottom] = self.edges;
        let width = width.checked_sub(left.saturating_add(right))?;
        let height = height.checked_sub(top.saturating_add(bottom))?;
        (width > 0 && height > 0).then(|| f64::from(width) * pixel / f64::from(height))
    }

    /// Follow the frame size. A crop belongs to the size it was made for:
    /// when the picture changes shape mid-stream, as a broadcast moving
    /// between 4:3 and 16:9 can, the crop is dropped rather than cutting
    /// into the new picture. Returns whether it was.
    pub(crate) fn follow_size(
        &mut self,
        cropped: &mut Option<(u32, u32)>,
        now: (u32, u32),
    ) -> bool {
        if self.edges == [0; 4] {
            *cropped = None;
            return false;
        }
        match *cropped {
            None => {
                *cropped = Some(now);
                false
            }
            Some(size) if size == now => false,
            Some(_) => {
                self.edges = [0; 4];
                *cropped = None;
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bars of a 2.39:1 film in a 4K frame.
    const CUT: Action = Action::Cut([0, 276, 0, 276], (3840, 2160));

    #[test]
    fn a_shape_is_cut_from_the_middle_of_the_whole_frame() {
        let cut = |w: u32, h: u32, frame| cut_to(f64::from(w) / f64::from(h), frame, 1.);
        assert_eq!(cut(239, 100, (3840, 2160)), [0, 276, 0, 276]);
        assert_eq!(cut(239, 100, (1920, 1080)), [0, 138, 0, 138]);
        assert_eq!(cut(185, 100, (1920, 1080)), [0, 20, 0, 20]);
        assert_eq!(cut(4, 3, (1920, 1080)), [240, 0, 240, 0]);
        // The frame's own shape cuts nothing.
        assert_eq!(cut(16, 9, (1920, 1080)), [0; 4]);
        assert_eq!(cut(16, 9, (720, 404)), [0; 4]);
        // A widescreen DVD: 720 × 480 shown at 16:9.
        let pixel = 32. / 27.;
        assert_eq!(cut_to(16. / 9., (720, 480), pixel), [0; 4]);
        assert_eq!(cut_to(2.39, (720, 480), pixel), [0, 60, 0, 60]);
        assert_eq!(cut_to(4. / 3., (720, 480), pixel), [90, 0, 90, 0]);
        // What is left has the shape, and its name.
        for frame in [(3840, 2160), (1920, 1080), (1280, 720), (1440, 1080)] {
            for (w, h, name) in SHAPES {
                let edges = cut(*w, *h, frame);
                let framing = Framing {
                    edges,
                    ..Framing::default()
                };
                let shape = framing.shape(frame, 1.).unwrap();
                assert_eq!(shape_name(shape), *name, "{frame:?} {edges:?}");
            }
        }
        assert_eq!(shape_name(2.4), "2.39:1");
        assert_eq!(shape_name(2.76), "2.76:1");
    }

    #[test]
    fn bars_are_removed_before_fit() {
        let mut f = Framing::default();
        assert_eq!(f.crop(3840, 2160), "");
        f.adjust(CUT, 3840, 2160).unwrap();
        assert_eq!(f.crop(3840, 2160), "3840x1608+0+276");
        f.adjust(Action::Fill, 3840, 2160).unwrap();
        f.adjust(Action::Zoom(2), 3840, 2160).unwrap();
        f.adjust(Action::Pan(1, -1), 3840, 2160).unwrap();
        f.subtitle_lift = 5;
        f.adjust(Action::Fit, 3840, 2160).unwrap();
        assert_eq!((f.fill, f.zoom, f.pan), (false, 0, [0, 0]));
        assert_eq!(f.edges, [0, 276, 0, 276]);
        f.adjust(Action::Reset, 3840, 2160).unwrap();
        let kept = Framing {
            subtitle_lift: 5,
            ..Framing::default()
        };
        assert_eq!(f, kept, "the subtitles stay where they are");
    }

    #[test]
    fn subtitles_stand_above_the_controls_and_as_high_as_asked() {
        let at = |subtitle_lift, covered| {
            Framing {
                subtitle_lift,
                covered,
                ..Framing::default()
            }
            .subtitle_position()
        };
        assert_eq!(at(0, 0), 100);
        assert_eq!(at(5, 0), 95);
        assert_eq!(at(0, 11), 89);
        // Raising them shows while the controls are up too.
        assert_eq!(at(5, 11), 84);
        assert_eq!(at(90, 11), 10, "never off the top");
    }

    #[test]
    fn a_crop_is_dropped_when_the_picture_changes_shape() {
        let mut f = Framing::default();
        let mut cropped = None;
        assert!(!f.follow_size(&mut cropped, (3840, 2160)));
        f.adjust(CUT, 3840, 2160).unwrap();
        f.adjust(Action::Fill, 3840, 2160).unwrap();
        assert!(!f.follow_size(&mut cropped, (3840, 2160)));
        assert!(!f.follow_size(&mut cropped, (3840, 2160)));
        // A 4:3 segment: the bars preset would cut into it.
        assert_eq!(f.crop(1440, 1080), "1440x528+0+276");
        assert!(f.follow_size(&mut cropped, (1440, 1080)));
        assert_eq!(f.edges, [0; 4]);
        assert!(f.fill, "fill, zoom and pan stay");
        assert_eq!(f.crop(1440, 1080), "");
        assert!(!f.follow_size(&mut cropped, (3840, 2160)));
        // A crop larger than a smaller frame never underflows.
        let big = Framing {
            edges: [0, 600, 0, 600],
            ..Framing::default()
        };
        assert_eq!(big.crop(1920, 1080), "");
    }

    #[test]
    fn crop_is_bounded_by_the_opposing_edge() {
        let mut f = Framing::default();
        assert!(f.adjust(CUT, 1920, 1080).is_err());
        f.adjust(Action::Crop(Edge::Right, 12), 20, 10).unwrap();
        assert!(f.adjust(Action::Crop(Edge::Left, 8), 20, 10).is_err());
        f.adjust(Action::Crop(Edge::Bottom, 4), 20, 10).unwrap();
        f.adjust(Action::Crop(Edge::Top, 2), 20, 10).unwrap();
        assert_eq!(f.crop(20, 10), "8x4+0+2");
    }
}
