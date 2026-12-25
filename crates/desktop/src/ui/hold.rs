//! Keeps what the viewer looks at where it is while the page around it
//! changes: rows come, go, grow and change places as news arrives, and none
//! of that is a reason to scroll.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, ScrollHandle, SharedString, Styled, Window, div, point, px,
};

use crate::ui::motion::Glide;

/// A part of a scrolled page: what it is, where it starts and where it ends,
/// from the start of the content.
pub(crate) type Placed<K> = (K, f32, f32);

/// How far what was in view has moved along the content, from where it was
/// `before` to where it is `now`. `from` and `room` are the start and the
/// length of the view. None when nothing that was in view kept its place.
///
/// The first part in view stays put, and of one that holds others, the first
/// of those. One that changed places with the others is passed over: it does
/// not take the view with it.
pub(crate) fn moved<K: Eq + Hash>(
    before: &[Placed<K>],
    now: &[Placed<K>],
    from: f32,
    room: f32,
) -> Option<f32> {
    let now: HashMap<&K, f32> = now.iter().map(|(what, start, _)| (what, *start)).collect();
    let mut left: Vec<(f32, f32, f32)> = before
        .iter()
        .filter_map(|(what, start, end)| Some((*start, *end, *now.get(what)?)))
        .collect();
    left.sort_by(|a, b| a.0.total_cmp(&b.0));
    let starts: Vec<f32> = left.iter().map(|part| part.2).collect();
    let mut seen = in_order(&starts)
        .into_iter()
        .map(|i| left[i])
        .filter(|(start, end, _)| *end > from && *start < from + room);
    let mut first = seen.next()?;
    for part in seen {
        if part.1 <= first.1 {
            first = part;
        }
    }
    Some(first.2 - first.0)
}

/// The most of `starts` that follow each other in order, by place: what is
/// not among them moved past the others.
fn in_order(starts: &[f32]) -> Vec<usize> {
    // The last of the best run of each length, and what comes before each.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = Vec::with_capacity(starts.len());
    for (i, start) in starts.iter().enumerate() {
        let length = ends.partition_point(|&end| starts[end] < *start);
        before.push(length.checked_sub(1).map(|last| ends[last]));
        match ends.get_mut(length) {
            Some(end) => *end = i,
            None => ends.push(i),
        }
    }
    let mut run: Vec<usize> =
        std::iter::successors(ends.last().copied(), |&at| before[at]).collect();
    run.reverse();
    run
}

#[derive(Default)]
struct State {
    /// The parts of the frame being laid out.
    asked: Vec<(SharedString, LayoutId)>,
    /// Those of them that only keep a place: see [`Hold::gap`].
    gaps: Vec<SharedString>,
    /// Where they were in the frame before.
    drawn: Vec<Placed<SharedString>>,
    /// Where the scroller was in the window then.
    top: Option<Pixels>,
}

/// Holds a vertical scroller still. Its rows are marked with [`Hold::part`]
/// and the scroller itself is wrapped with [`Hold::over`].
#[derive(Clone, Default)]
pub(crate) struct Hold(Rc<RefCell<State>>);

impl Hold {
    /// `element`, known by `what` it is from one frame to the next.
    pub(crate) fn part(&self, what: impl Into<SharedString>, element: impl IntoElement) -> Held {
        Held {
            child: element.into_any_element(),
            hold: self.clone(),
            role: Part::Row(what.into()),
        }
    }

    /// Keeps the place of the part `what`, `height` high, which [`Far::gap`]
    /// says is out of view. If it is not once the page is laid out, because the page was
    /// put in another order, the window grew or something else went, the
    /// page is drawn again at once, with the part made.
    pub(crate) fn gap(&self, what: impl Into<SharedString>, height: Pixels) -> Held {
        Held {
            child: div().h(height).flex_none().into_any_element(),
            hold: self.clone(),
            role: Part::Gap(what.into()),
        }
    }

    /// The scroller of `scroll`, holding its parts. A glide under way goes on
    /// to where it was going. At its very top it stays at the top, where
    /// what is new shows.
    pub(crate) fn over(
        &self,
        scroll: &ScrollHandle,
        glides: Vec<Rc<Glide>>,
        scroller: impl IntoElement,
    ) -> Held {
        Held {
            child: scroller.into_any_element(),
            hold: self.clone(),
            role: Part::Scroller(scroll.clone(), glides),
        }
    }

    /// What of the page need not be made, as `scroll` stands. `seen` says that
    /// only eyes go through it: Tab and screen readers need all of it.
    pub(crate) fn far(&self, scroll: &ScrollHandle, seen: bool) -> Far {
        let known = seen.then(|| {
            let room = scroll.bounds().size.height;
            let state = self.0.borrow();
            let parts = state.drawn.iter().filter(|_| room > px(0.));
            parts
                .map(|part| {
                    let (what, start, end) = part;
                    let away = away(part, scroll.offset().y, room);
                    (what.clone(), (px(end - start), away))
                })
                .collect()
        });
        Far { known }
    }

    /// Whether something that only keeps its place is in view, or near it.
    fn gaps(&self, room: Pixels, scroll: &ScrollHandle) -> bool {
        let state = self.0.borrow();
        if state.gaps.is_empty() {
            return false;
        }
        let gaps: HashSet<&SharedString> = state.gaps.iter().collect();
        let mut parts = state.drawn.iter();
        parts.any(|part| gaps.contains(&part.0) && !away(part, scroll.offset().y, room))
    }

    /// How many parts in view, or part of them, only keep their place.
    #[cfg(test)]
    pub(crate) fn in_view_and_empty(&self, scroll: &ScrollHandle) -> usize {
        let state = self.0.borrow();
        let from = -f32::from(scroll.offset().y);
        let room = f32::from(scroll.bounds().size.height);
        let seen = |part: &&Placed<SharedString>| part.2 > from && part.1 < from + room;
        let parts = state.drawn.iter().filter(seen);
        parts.filter(|part| state.gaps.contains(&part.0)).count()
    }

    /// How many parts were made in the last frame.
    #[cfg(test)]
    pub(crate) fn made(&self) -> usize {
        let state = self.0.borrow();
        state.drawn.len() - state.gaps.len()
    }

    /// Where the part `what` starts in the scroller, before it is scrolled.
    #[cfg(test)]
    pub(crate) fn start(&self, what: &str) -> Option<f32> {
        let state = self.0.borrow();
        let part = state.drawn.iter().find(|(part, ..)| part == what)?;
        Some(part.1)
    }

    /// The page is laid out and not drawn yet: move the scroller by as much
    /// as what is in view moved.
    fn settle(
        &self,
        view: Bounds<Pixels>,
        scroll: &ScrollHandle,
        glides: &[Rc<Glide>],
        window: &mut Window,
    ) {
        let mut state = self.0.borrow_mut();
        let now: Vec<Placed<SharedString>> = std::mem::take(&mut state.asked)
            .into_iter()
            .map(|(what, id)| {
                let at = window.layout_bounds(id);
                let start = at.top() - view.top();
                (what, start.into(), (start + at.size.height).into())
            })
            .collect();
        let before = std::mem::replace(&mut state.drawn, now);
        let top = state.top.replace(view.top());
        let offset = scroll.offset();
        let Some(top) = top.filter(|_| offset.y < px(0.)) else {
            return;
        };
        let room = f32::from(view.size.height);
        let Some(moved) = moved(&before, &state.drawn, -f32::from(offset.y), room) else {
            return;
        };
        // A notice above the scroller pushes it down: what is in it stays.
        let to = (offset.y - px(moved) - (view.top() - top)).min(px(0.));
        let by = point(px(0.), to - offset.y);
        if by.y.abs() < px(0.5) {
            return;
        }
        scroll.set_offset(offset + by);
        for glide in glides {
            glide.shift(by);
        }
    }
}

/// Rows made of a list that was not laid out yet: more than any window shows.
const FIRST: usize = 60;

/// Which rows of long lists need not be made: those more than half a view out
/// of sight. Each keeps its place with [`Hold::gap`].
pub(crate) struct Far {
    /// How high each part was, and whether it was out of view. None where
    /// all of them are to be made.
    known: Option<HashMap<SharedString, (Pixels, bool)>>,
}

impl Far {
    /// How high a gap to leave for the row `what`, the `at`th of its list,
    /// if it need not be made. One that was never laid out counts as `usual`
    /// until it comes near.
    pub(crate) fn gap(&self, what: &str, at: usize, usual: Pixels) -> Option<Pixels> {
        match self.known.as_ref()?.get(what) {
            Some((height, away)) => away.then_some(*height),
            None => (at >= FIRST).then_some(usual),
        }
    }
}

/// Whether a part is more than half a view away from a view of `room` that
/// is scrolled by `offset`.
fn away<K>((_, start, end): &Placed<K>, offset: Pixels, room: Pixels) -> bool {
    let (from, room) = (-f32::from(offset), f32::from(room));
    *end < from - room / 2. || *start > from + room * 1.5
}

enum Part {
    Row(SharedString),
    Gap(SharedString),
    Scroller(ScrollHandle, Vec<Rc<Glide>>),
}

/// An element laid out and drawn as it is, whose place is noted.
pub(crate) struct Held {
    child: AnyElement,
    hold: Hold,
    role: Part,
}

impl Element for Held {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        if matches!(self.role, Part::Scroller(..)) {
            let mut state = self.hold.0.borrow_mut();
            state.asked.clear();
            state.gaps.clear();
        }
        let id = self.child.request_layout(window, cx);
        if let Part::Row(what) | Part::Gap(what) = &self.role {
            let mut state = self.hold.0.borrow_mut();
            state.asked.push((what.clone(), id));
            if matches!(self.role, Part::Gap(_)) {
                state.gaps.push(what.clone());
            }
        }
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Part::Scroller(scroll, glides) = &self.role {
            self.hold.settle(bounds, scroll, glides, window);
            if self.hold.gaps(bounds.size.height, scroll) {
                let page = window.current_view();
                cx.defer(move |cx| cx.notify(page));
            }
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Placed, moved};

    /// Rows of 100, in this order.
    fn rows(names: &str) -> Vec<Placed<char>> {
        let at = |i: usize| i as f32 * 100.;
        names
            .chars()
            .enumerate()
            .map(|(i, name)| (name, at(i), at(i + 1)))
            .collect()
    }

    #[test]
    fn what_is_in_view_stays_where_it_is() {
        let before = rows("abcdefgh");
        // The view is on d, e and f, with the end of c.
        let moved = |now: &str| moved(&before, &rows(now), 250., 340.);
        assert_eq!(moved("abcdefgh"), Some(0.));
        // One less, and one more, above them.
        assert_eq!(moved("acdefgh"), Some(-100.));
        assert_eq!(moved("xabcdefgh"), Some(100.));
        // Below them, or among them, is no reason to move.
        assert_eq!(moved("abcdefg"), Some(0.));
        assert_eq!(moved("abcdxefgh"), Some(0.));
        // The first of them went: the next one stays.
        assert_eq!(moved("abdefgh"), Some(-100.));
        // One went to the top or came from it: the view does not follow.
        assert_eq!(moved("fabcdegh"), Some(100.));
        assert_eq!(moved("cabdefgh"), Some(0.));
        assert_eq!(moved("eabcdfgh"), Some(100.));
        // Within a part that holds others, the first of those in view stays.
        let inside = |second: f32| [('s', 0., 900.), ('a', 50., 150.), ('b', second, 850.)];
        let held = |now: f32| super::moved(&inside(150.), &inside(now), 250., 340.);
        assert_eq!(held(190.), Some(40.));
        // Nothing in view is left.
        assert_eq!(moved("abxyz"), None);
    }
}
