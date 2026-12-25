//! Cutting black bars that are part of the picture: the search for them,
//! asked for with B or in the Details panel, and what is said of a cut. The
//! search looks at pictures of what is on this computer already, beside the
//! player that plays (see `torflix_player::find_bars`), and fetches nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, Role, SharedString, Task, div, prelude::*, px, rgb, rgba};
use torflix_player::{Action, Bars, SHAPES, Snapshot, shape_name};

use crate::sources::{self, Keep, Origin};
use crate::ui::card::MUTED;
use crate::ui::controls::{Panel, waiting_pill};
use crate::ui::home::Shell;
use crate::ui::motion;

/// What came of a search stays over the picture this long.
const SAID: Duration = Duration::from_secs(5);
/// A search answers from what it has seen after this long.
const PATIENCE: Duration = Duration::from_secs(20);

/// Where to look.
pub(crate) struct Look {
    origin: Origin,
    keep: Keep,
    duration: f64,
    now: f64,
    frame: (u32, u32),
    stopped: Arc<AtomicBool>,
}

pub(crate) type FindBars = fn(&Look) -> Bars;

/// Blocks for a few seconds.
pub(crate) fn find_bars(look: &Look) -> Bars {
    let began = Instant::now();
    torflix_player::find_bars(
        || sources::on_disk(&look.origin, &look.keep),
        look.duration,
        look.now,
        look.frame,
        || look.stopped.load(Ordering::Acquire) || began.elapsed() > PATIENCE,
    )
}

/// Tells a search that nobody waits for it any more.
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// The search for bars in what plays. Dropping it ends the search.
#[derive(Default)]
pub struct Search {
    looking: Option<(Stop, Task<()>)>,
    came: Option<Bars>,
    /// While what came of it is said over the picture.
    showing: Option<Task<()>>,
}

/// How far a picture is cut at two opposite edges.
fn off((a, b): (u32, u32), names: (&str, &str)) -> Option<String> {
    let (first, second) = names;
    match (a, b) {
        (0, 0) => None,
        (a, b) if a == b => Some(format!("{a} px off the {first} and {second}")),
        (a, 0) => Some(format!("{a} px off the {first}")),
        (0, b) => Some(format!("{b} px off the {second}")),
        (a, b) => Some(format!(
            "{a} px off the {first} and {b} px off the {second}"
        )),
    }
}

/// What is cut from the picture now. None before its size is known.
pub(crate) fn cut_said(state: &Snapshot) -> Option<String> {
    let shape = shape_name(state.shape?);
    let [left, top, right, bottom] = state.framing.edges;
    let cuts: Vec<String> = [
        off((top, bottom), ("top", "bottom")),
        off((left, right), ("left", "right")),
    ]
    .into_iter()
    .flatten()
    .collect();
    Some(match cuts.is_empty() {
        true => format!("Not cut: the whole {shape} picture"),
        false => format!("Cut to {shape}: {}", cuts.join(", ")),
    })
}

/// What came of a search. None when it is not so any more, or not yet: the
/// player's next sample shows what it cut.
fn came_said(came: Bars, state: &Snapshot, file: bool) -> Option<&'static str> {
    Some(match came {
        Bars::Found { edges, .. } if edges != state.framing.edges => return None,
        Bars::Found {
            edges: [left, top, right, bottom],
            frame: (width, height),
        } => {
            // Bars are as wide on one side as on the other.
            let uneven = |a: u32, b: u32, of: u32| a.abs_diff(b) * 50 > of;
            if uneven(top, bottom, height) || uneven(left, right, width) {
                "Black bars cut away. Something in them, such as subtitles, was kept: choose a \
                 shape to cut that too."
            } else {
                "Black bars cut away."
            }
        }
        Bars::None => "No black bars: the picture reaches its edges.",
        Bars::NotHere if file => {
            "Cannot tell: the file gave no pictures to look at. Choose a shape instead."
        }
        Bars::NotHere => {
            "Cannot tell yet: too little of it has arrived. Try again later, or choose a shape."
        }
        Bars::TooDark => {
            "Cannot tell: what was looked at is too dark at the edges. Choose a shape instead."
        }
    })
}

const LOOKING: &str = "Looking for black bars…";

impl Shell {
    /// Look for black bars in what plays, and cut away what is found. Takes
    /// a few seconds while it plays on.
    pub(crate) fn look_for_bars(&mut self, cx: &mut Context<Self>) {
        let look = self.find_bars;
        if self.switching().is_some() {
            return;
        }
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let state = &session.state;
        let (Some(origin), Some(duration), Some(width), Some(height)) = (
            session.switcher.origin.clone(),
            state.duration,
            state.width,
            state.height,
        ) else {
            return;
        };
        if session.bars.looking.is_some() {
            return;
        }
        let stopped = Arc::<AtomicBool>::default();
        let ask = Look {
            origin,
            keep: session.switcher.keep.clone(),
            duration,
            now: state.time.unwrap_or(0.),
            frame: (width, height),
            stopped: stopped.clone(),
        };
        // Dropped with the session, so what came is always this title's.
        let task = cx.spawn(async move |this, cx| {
            let came = cx
                .background_executor()
                .spawn(async move { look(&ask) })
                .await;
            let _ = this.update(cx, |shell, cx| shell.bars_came(came, cx));
        });
        session.bars = Search {
            looking: Some((Stop(stopped), task)),
            ..Search::default()
        };
        cx.notify();
    }

    fn bars_came(&mut self, came: Bars, cx: &mut Context<Self>) {
        // The player takes no cut while it changes files.
        let switching = self.switching().is_some();
        let Some(session) = self.session.as_mut() else {
            return;
        };
        session.bars = Search::default();
        cx.notify();
        if switching {
            return;
        }
        log::info!("Looked for black bars: {came:?}");
        if let Bars::Found { edges, frame } = came {
            let _ = session.actions.send(Action::Cut(edges, frame));
        }
        session.bars.came = Some(came);
        session.bars.showing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID).await;
            let _ = this.update(cx, |shell, cx| {
                if let Some(session) = shell.session.as_mut() {
                    session.bars.showing = None;
                    cx.notify();
                }
            });
        }));
    }

    fn bars_said(&self) -> Option<&'static str> {
        let session = self.session.as_ref()?;
        let file = matches!(session.switcher.origin, Some(Origin::File(_)));
        came_said(session.bars.came?, &session.state, file)
    }

    /// The search and what came of it, over the picture: for B with the
    /// Details panel closed, which says the same.
    pub(crate) fn bars_view(&self) -> Option<AnyElement> {
        let session = self.session.as_ref()?;
        if self.panel == Some(Panel::Details)
            || self.switching().is_some()
            || self.buffering().is_some()
            || session.switcher.came.is_some()
        {
            return None;
        }
        if session.bars.looking.is_some() {
            return Some(waiting_pill("bars-looking", LOOKING.into()).into_any_element());
        }
        session.bars.showing.as_ref()?;
        let said = self.bars_said()?;
        Some(
            motion::fade(
                "bars-came-in",
                div()
                    .id("bars-came")
                    .debug_selector(|| "bars-came".into())
                    .role(Role::Status)
                    .aria_label(said)
                    .min_w_0()
                    .max_w(px(520.))
                    .px_5()
                    .py_3()
                    .rounded_xl()
                    .bg(rgba(0x100f1cd9))
                    .child(said),
            )
            .into_any_element(),
        )
    }

    /// The Details panel's part for bars: the shapes to cut to, and the
    /// search.
    pub(crate) fn bars_section(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let state = &self.session.as_ref()?.state;
        let shape = state.shape.map(shape_name);
        let looking = self.session.as_ref()?.bars.looking.is_some();
        let mut shapes = div()
            .id("shapes")
            .role(Role::RadioGroup)
            .aria_label("Cut the picture to a shape")
            .flex()
            .flex_wrap()
            .gap_2();
        for (width, height, name) in SHAPES {
            shapes = shapes.child(self.button(
                name,
                &format!("Cut to {name}"),
                Action::Shape(*width, *height),
                shape.as_deref() == Some(name),
                cx,
            ));
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(shapes)
                .child(div().flex().child(self.button(
                    if looking {
                        LOOKING
                    } else {
                        "Find and cut black bars"
                    },
                    "Find and cut black bars",
                    Action::Bars,
                    false,
                    cx,
                ))),
        )
    }

    /// What is cut now, and what the search says. It stands outside the
    /// folded part, so B and an earlier cut are answered with it closed.
    pub(crate) fn bars_status(&self, open: bool) -> Option<impl IntoElement + use<>> {
        let session = self.session.as_ref()?;
        let state = &session.state;
        let cut = cut_said(state).filter(|_| open || state.framing.edges != [0; 4]);
        let search = match session.bars.looking {
            Some(_) => Some(LOOKING),
            None => self.bars_said(),
        };
        let lines: Vec<String> = cut.into_iter().chain(search.map(str::to_owned)).collect();
        if lines.is_empty() {
            return None;
        }
        Some(
            div()
                .id("bars-status")
                .debug_selector(|| "bars-status".into())
                .role(Role::Status)
                .aria_label(SharedString::from(lines.join(". ")))
                .flex()
                .flex_col()
                .gap_1()
                .text_xs()
                .text_color(rgb(MUTED))
                .children(lines),
        )
    }
}
