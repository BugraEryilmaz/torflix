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
    Seek(i32),
    Fullscreen,
    Windowed,
    Fit,
    Fill,
    Bars,
    Crop(Edge, i32),
    Zoom(i32),
    Pan(i32, i32),
    Subtitle(i32),
    /// Select an audio track by player ID.
    Audio(i32),
    /// Select a subtitle track by player ID, or 0 for none.
    Subtitles(i32),
    /// Show subtitles this many milliseconds later (negative: earlier).
    SubtitleDelay(i32),
    /// Set the subtitle delay to this many milliseconds.
    SubtitleDelayTo(i32),
    Reset,
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Framing {
    pub edges: [u32; 4],
    pub fill: bool,
    pub zoom: i32,
    pub pan: [i32; 2],
    pub subtitle_lift: i32,
}

impl Framing {
    pub fn scale(&self) -> f32 {
        2f32.powf(self.zoom as f32 / 10.)
    }

    pub(crate) fn adjust(&mut self, action: Action, width: u32, height: u32) -> Result<(), String> {
        let mut next = *self;
        match action {
            Action::Fit | Action::Fill => {
                next.fill = action == Action::Fill;
                next.zoom = 0;
                next.pan = [0, 0];
            }
            Action::Bars => {
                if (width, height) != (3840, 2160) {
                    return Err("The 276 px preset requires a 3840 × 2160 source".into());
                }
                next.edges = [0, 276, 0, 276];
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
            Action::Subtitle(delta) => {
                next.subtitle_lift = (next.subtitle_lift + delta).clamp(0, 90);
            }
            Action::Reset => next = Self::default(),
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
        if self.edges == [0; 4] {
            return String::new();
        }
        let [left, top, right, bottom] = self.edges;
        format!(
            "{}x{}+{left}+{top}",
            width - left - right,
            height - top - bottom
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_are_removed_before_fit() {
        let mut f = Framing::default();
        assert_eq!(f.crop(3840, 2160), "");
        f.adjust(Action::Bars, 3840, 2160).unwrap();
        assert_eq!(f.crop(3840, 2160), "3840x1608+0+276");
        f.adjust(Action::Fill, 3840, 2160).unwrap();
        f.adjust(Action::Zoom(2), 3840, 2160).unwrap();
        f.adjust(Action::Pan(1, -1), 3840, 2160).unwrap();
        f.adjust(Action::Subtitle(5), 3840, 2160).unwrap();
        f.adjust(Action::Fit, 3840, 2160).unwrap();
        assert_eq!((f.fill, f.zoom, f.pan), (false, 0, [0, 0]));
        assert_eq!(f.edges, [0, 276, 0, 276]);
        assert_eq!(f.subtitle_lift, 5);
        f.adjust(Action::Reset, 3840, 2160).unwrap();
        assert_eq!(f, Framing::default());
    }

    #[test]
    fn crop_is_bounded_by_the_opposing_edge() {
        let mut f = Framing::default();
        assert!(f.adjust(Action::Bars, 1920, 1080).is_err());
        f.adjust(Action::Crop(Edge::Right, 12), 20, 10).unwrap();
        assert!(f.adjust(Action::Crop(Edge::Left, 8), 20, 10).is_err());
        f.adjust(Action::Crop(Edge::Bottom, 4), 20, 10).unwrap();
        f.adjust(Action::Crop(Edge::Top, 2), 20, 10).unwrap();
        assert_eq!(f.crop(20, 10), "8x4+0+2");
    }
}
