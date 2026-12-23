//! What moves: the ring that turns while something is under way, how
//! things ease into sight, and scrolling that glides to its place. All of
//! it follows the system's reduced-motion setting through GPUI's
//! `reduce_motion`, and none of it holds up a key or a click: what eases in
//! is laid out and takes input from its first frame.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, App, ElementId, IntoElement, PathBuilder, Pixels, Point, ScrollHandle,
    Styled, Window, canvas, div, ease_out_quint, point, prelude::*, px, rgb, rgba,
};

/// How long things take to ease in.
pub const EASE: Duration = Duration::from_millis(180);
/// How long the player's bar takes to leave.
pub const LEAVE: Duration = Duration::from_millis(160);
/// How long a scroll glides.
const GLIDE: Duration = Duration::from_millis(220);
/// One turn of the ring.
const TURN: Duration = Duration::from_millis(900);

/// A ring with a bright arc going round it, `size` pixels wide at 100%
/// text: something is under way. The words beside it say what.
pub fn spinner(id: impl Into<ElementId>, size: f32, color: u32) -> impl IntoElement {
    div()
        .flex_none()
        .size(gpui::rems(size / 16.))
        .with_animation(
            id,
            // Half the frames are plenty for a small ring.
            Animation::new(TURN).repeat_synced().with_max_fps(40.),
            move |ring, turn| ring.child(arc(turn, color)),
        )
}

fn arc(turn: f32, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let size = bounds.size.width;
            let stroke = (size * 0.11).max(px(1.5));
            let radius = (size - stroke) / 2.;
            let center = bounds.center();
            let at = |angle: f32| -> Point<Pixels> {
                point(
                    center.x + radius * angle.cos(),
                    center.y + radius * angle.sin(),
                )
            };
            // The whole ring, faint, in two halves; then the arc on it.
            let start = turn * std::f32::consts::TAU;
            let half = std::f32::consts::PI;
            let track = rgba((color << 8) | 0x33);
            for (from, to, large, ink) in [
                (0., half, false, track),
                (half, 2. * half, false, track),
                (start, start + half * 0.55, false, rgb(color)),
            ] {
                let mut path = PathBuilder::stroke(stroke);
                path.move_to(at(from));
                path.arc_to(point(radius, radius), px(0.), large, true, at(to));
                if let Ok(path) = path.build() {
                    window.paint_path(path, ink);
                }
            }
        },
    )
    .size_full()
}

/// The ring and the words for what it waits on, on one line.
pub fn waiting(id: impl Into<ElementId>, text: impl IntoElement, color: u32) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(spinner(id, 16., color))
        .child(div().min_w_0().child(text))
}

/// `element`, which must be laid out in the flow, eases into sight, rising
/// a few pixels, the first time it is drawn under `id`.
pub fn appear<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    element.with_animation(
        id,
        Animation::new(EASE).with_easing(ease_out_quint()),
        |frame, seen| {
            frame
                .relative()
                .top(px(8. * (1. - seen)))
                .opacity(seen.clamp(0., 1.))
        },
    )
}

/// `element` fades into sight where it stands.
pub fn fade<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    element.with_animation(
        id,
        Animation::new(EASE).with_easing(ease_out_quint()),
        |frame, seen| frame.opacity(seen.clamp(0., 1.)),
    )
}

/// A scroller that glides to where the keys or a button send it. The wheel
/// and the scroll handle's own offset win at once: a glide the viewer
/// scrolls against is over.
#[derive(Default)]
pub struct Glide {
    leg: Cell<Option<Leg>>,
}

#[derive(Clone, Copy)]
struct Leg {
    from: Point<Pixels>,
    to: Point<Pixels>,
    /// Set when it is first drawn.
    began: Option<Instant>,
    /// Where it left the scroller last.
    last: Point<Pixels>,
}

impl Glide {
    /// Send `scroll` to `to`, from where it is now.
    pub fn aim(&self, scroll: &ScrollHandle, to: Point<Pixels>) {
        let from = scroll.offset();
        self.leg.set((from != to).then_some(Leg {
            from,
            to,
            began: None,
            last: from,
        }));
    }

    /// Where `scroll` is, or is going.
    pub fn target(&self, scroll: &ScrollHandle) -> Point<Pixels> {
        self.leg.get().map_or_else(|| scroll.offset(), |leg| leg.to)
    }

    /// What it glides over moved by `by`, and the scroller with it: go on to
    /// the same place in it.
    pub fn shift(&self, by: Point<Pixels>) {
        if let Some(leg) = self.leg.get() {
            self.leg.set(Some(Leg {
                from: leg.from + by,
                to: leg.to + by,
                last: leg.last + by,
                ..leg
            }));
        }
    }

    /// Stay where it is.
    pub fn stop(&self) {
        self.leg.set(None);
    }

    /// Move on, once a frame, while there is somewhere to go.
    pub fn advance(&self, scroll: &ScrollHandle, window: &mut Window, cx: &App) {
        let Some(mut leg) = self.leg.get() else {
            return;
        };
        let now = cx.background_executor().now();
        let done = cx.reduce_motion();
        let began = *leg.began.get_or_insert(now);
        if scroll.offset() != leg.last {
            // Scrolled by hand meanwhile.
            self.leg.set(None);
            return;
        }
        let share = (now - began).as_secs_f32() / GLIDE.as_secs_f32();
        if done || share >= 1. {
            scroll.set_offset(leg.to);
            self.leg.set(None);
            return;
        }
        let eased = 1. - (1. - share).powi(3);
        leg.last = point(
            leg.from.x + (leg.to.x - leg.from.x) * eased,
            leg.from.y + (leg.to.y - leg.from.y) * eased,
        );
        scroll.set_offset(leg.last);
        self.leg.set(Some(leg));
        window.request_animation_frame();
    }

    /// Show child `index` of a vertical scroller with the least movement,
    /// as [`ScrollHandle::scroll_to_item`] does. Before it was laid out,
    /// that is what does it.
    pub fn reveal_item(&self, scroll: &ScrollHandle, index: usize) {
        let Some(item) = scroll.bounds_for_item(index) else {
            self.stop();
            scroll.scroll_to_item(index);
            return;
        };
        let view = scroll.bounds();
        let mut to = self.target(scroll);
        if item.size.height > view.size.height || item.top() + to.y < view.top() {
            to.y = view.top() - item.top();
        } else if item.bottom() + to.y > view.bottom() {
            to.y = view.bottom() - item.bottom();
        }
        to.y = to.y.clamp(-scroll.max_offset().y.max(px(0.)), px(0.));
        self.aim(scroll, to);
    }
}
