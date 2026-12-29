//! The player page. The video fills the page and never resizes for the
//! controls: the bar and the side panels float over it. The bar shows while
//! the pointer is in the bottom of the page, for a few seconds after a key,
//! and while a panel is open. In fullscreen the pointer hides after a few
//! seconds without moving, and the bar with it. Subtitles stand above the
//! bar while it is there.
//!
//! On Windows GPUI draws above the window's child windows (see
//! `vendor/gpui_renderer_d3d11`), and the window is transparent where the
//! player draws nothing, so the video shows through. On macOS the video's
//! view sits beneath GPUI's content.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnimationExt, AnyElement, App, Bounds, ClickEvent, Context, DispatchPhase, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, RenderImage, Role, SharedString, Size, Task, Toggled, Window, canvas, deferred,
    div, img, linear_color_stop, linear_gradient, prelude::*, px, relative, rgb, rgba, size,
};
use torflix_core::policy::tracks::SubtitleControl;
use torflix_core::settings::SUBTITLE_LIFT_MAX;
use torflix_player::{Action, Edge, TrackKind, clock, shortcut};

use crate::ui::card::{ACCENT, MUTED};
use crate::ui::home::{Shell, button_style};
use crate::ui::icons::{Icon, icon};
use crate::ui::motion;
use crate::ui::style;
use crate::ui::style::tip;

/// The bar shows this long after a key.
const BAR_TIMEOUT: Duration = Duration::from_secs(3);
/// In fullscreen the pointer hides after this long without moving.
const CURSOR_TIMEOUT: Duration = Duration::from_secs(3);
/// The bottom of the page that shows the bar when the pointer is in it, at
/// 100% text. It grows with the text size, as the bar does.
pub const BAR_ZONE: f32 = 150.;
/// What the bar's title, slider and buttons take of that: above them is only
/// its shade.
const BAR_ROWS: f32 = 110.;

/// The time over the seek bar is this wide.
const TIP: Pixels = px(56.);

/// A picture over the seek bar and the size it is shown at: 200 pixels wide
/// for a film, less for one that is taller than it is wide.
fn framed(picture: Arc<RenderImage>) -> (Size<Pixels>, Arc<RenderImage>) {
    let pixels = picture.size(0);
    let (width, height) = (pixels.width.0 as f32, pixels.height.0 as f32);
    let scale = (200. / width).min(150. / height);
    (size(px(width * scale), px(height * scale)), picture)
}

fn bar_zone(window: &Window) -> Pixels {
    window.rem_size() * (BAR_ZONE / 16.)
}

/// How much of the window the bar's rows cover, in percent.
fn bar_covers(window: &Window) -> u8 {
    let rows = window.rem_size() * (BAR_ROWS / 16.);
    let share = rows / window.viewport_size().height.max(px(1.));
    (share * 100.).ceil().clamp(0., 90.) as u8
}

/// The side panel over the video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Details,
    Audio,
    Subtitles,
    Sources,
}

impl Panel {
    fn width(self) -> f32 {
        match self {
            Panel::Details => DETAILS_WIDTH,
            Panel::Sources => SOURCES_WIDTH,
            Panel::Audio | Panel::Subtitles => TRACKS_WIDTH,
        }
    }
}

/// The pointer and the seek bar on the player page.
#[derive(Default)]
pub struct Chrome {
    /// The Details panel's parts that were asked for: cutting black bars,
    /// the finer framing controls, and what the renderer says of itself.
    pub cutting: bool,
    pub adjusting: bool,
    pub technical: bool,
    /// The pointer is in the bottom zone.
    pub pointer_in_bar: bool,
    /// The pointer was over the window in the last frame.
    pub over_window: bool,
    /// The last click on the picture closed a panel rather than pausing.
    pub click_closed_panel: bool,
    /// Where the seek bar was laid out.
    pub seek_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The fraction of the file under the pointer over the seek bar.
    pub hover: Option<f32>,
    /// While dragging the seek bar: where it will seek on release.
    pub scrub: Option<f32>,
    /// Where the volume track was laid out.
    pub volume_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// While dragging along the volume track: the level set last.
    pub volume_drag: Option<u8>,
    /// Hides the pointer after a quiet spell in fullscreen.
    pub cursor_task: Option<Task<()>>,
    /// The panel option Up and Down last moved to. None until they are
    /// used, when the current option is the starting point.
    pub panel_on: Option<PanelRow>,
    /// How many times the pointer was hidden, for tests.
    pub cursor_hides: usize,
    /// The open panel's scroll, so the keyed option stays in view.
    pub panel_scroll: gpui::ScrollHandle,
    pub panel_rows: crate::ui::discover::Rows,
    /// The bar was drawn in the last frame.
    pub bar_was: bool,
    /// The bar is leaving: drawn fading until this is done.
    pub bar_leaving: Option<Task<()>>,
    /// The panel drawn in the last frame.
    pub panel_was: Option<Panel>,
    /// A panel that was closed: drawn fading, out of the pointer's way,
    /// until this is done.
    pub panel_leaving: Option<(Panel, Task<()>)>,
    /// The next episode's card as last drawn, and once it was sent away,
    /// until it has faded.
    pub(crate) credits_was: Option<crate::ui::autoplay::CreditsCard>,
    pub(crate) credits_leaving: Option<(crate::ui::autoplay::CreditsCard, Task<()>)>,
}

/// What a row of a panel is, however the rows move about it: the keys stay
/// on it, and Enter chooses that and nothing that came in its place.
#[derive(Clone)]
pub enum PanelRow {
    Track(Action),
    Saved(String, usize),
    Found(Box<torflix_core::policy::release::Candidate>),
}

/// What choosing a panel option does.
#[derive(Clone, Copy)]
enum PanelOption {
    Track(Action),
    Source(usize),
    /// A source just found for the title playing, by candidate.
    Found(usize),
}

/// A line that shows or hides a part of a panel.
fn fold(
    id: &'static str,
    text: &str,
    open: bool,
    pressed: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    div().flex().child(
        style::quiet(id, &format!("{text} {}", if open { "▴" } else { "▾" }))
            .debug_selector(move || id.to_owned())
            .aria_label(SharedString::from(text.to_owned()))
            .aria_expanded(open)
            .px_0()
            .py_1()
            .text_sm()
            .on_click(pressed),
    )
}

fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_2()
}

/// A name, then its value between the buttons that lower and raise it.
fn stepper(name: &str, value: &str, less: impl IntoElement, more: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .child(label(name).w(gpui::rems(4.25)))
        .child(less)
        .child(
            div()
                .w(gpui::rems(3.))
                .flex()
                .justify_center()
                .child(value.to_owned()),
        )
        .child(more)
}

fn label(text: &str) -> gpui::Div {
    div().text_color(rgb(MUTED)).child(text.to_owned())
}

/// There is more of a list than fits, further down.
fn more_below(scroll: &gpui::ScrollHandle) -> bool {
    scroll.max_offset().y + scroll.offset().y > px(8.)
}

/// How long a list is, is known once it is laid out: when that is not what
/// was `drawn`, it is drawn again. Goes after the list.
fn drawn_as(
    scroll: &gpui::ScrollHandle,
    drawn: bool,
    cx: &Context<Shell>,
) -> impl IntoElement + use<> {
    let (scroll, shell) = (scroll.clone(), cx.entity_id());
    gpui::canvas(
        move |_, window, _| {
            if more_below(&scroll) != drawn {
                window.on_next_frame(move |_, cx| cx.notify(shell));
            }
        },
        |_, _, _, _| {},
    )
    .size_0()
}

impl Chrome {
    /// The pointer is over no part of the bar any more, though nothing moved
    /// it off. Whether it was.
    pub(crate) fn pointer_left(&mut self) -> bool {
        self.hover = None;
        std::mem::take(&mut self.pointer_in_bar)
    }

    /// The player's page is left or come to: the pointer is not seen leaving
    /// the bar or letting go of a slider there, and may be elsewhere now.
    pub(crate) fn page_changed(&mut self) {
        self.pointer_left();
        self.scrub = None;
        self.volume_drag = None;
    }

    /// Under a list on the opening card: its keys, and whether there is
    /// more of it than is seen.
    pub(crate) fn list_hint(&self, cx: &Context<Shell>) -> gpui::Div {
        let more = more_below(&self.panel_scroll);
        div()
            .debug_selector(move || match more {
                true => "handoff-more".into(),
                false => "handoff-all".into(),
            })
            .flex_none()
            .text_xs()
            .text_color(rgb(if more { 0xcfcde6 } else { style::FAINT }))
            .child(match more {
                true => "Scroll for more ↓  ·  ↑ ↓ to move  ·  Enter to play",
                false => "↑ ↓ to move · Enter to play",
            })
            .child(drawn_as(&self.panel_scroll, more, cx))
    }
}

/// How wide each panel is: what stands beside one keeps clear of it.
const TRACKS_WIDTH: f32 = 340.;
const DETAILS_WIDTH: f32 = 460.;
pub(crate) const SOURCES_WIDTH: f32 = 360.;

/// A panel over the video: translucent, scrolling and above the bar.
pub(crate) fn panel_frame(
    id: &'static str,
    title: &'static str,
    width: f32,
    scroll: &gpui::ScrollHandle,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .track_scroll(scroll)
        .role(Role::Region)
        .aria_label(title)
        .w(px(width))
        // Narrower in a window without that room.
        .max_w_full()
        // Shrinks to the room above the bar, and scrolls there.
        .flex_shrink_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_lg()
        .bg(rgba(style::PANEL_GLASS))
}

/// The key that does what a framing button does.
fn framing_key(action: Action) -> Option<&'static str> {
    Some(match action {
        Action::Fit => "1",
        Action::Fill => "2",
        Action::Bars => "B",
        Action::Reset => "R",
        Action::Zoom(by) if by > 0 => "=",
        Action::Zoom(_) => "−",
        Action::Pan(-1, _) => "A",
        Action::Pan(1, _) => "D",
        Action::Pan(_, -1) => "W",
        Action::Pan(..) => "S",
        Action::Subtitle(by) if by > 0 => "Shift+↑",
        Action::Subtitle(_) => "Shift+↓",
        _ => return None,
    })
}

/// How a panel with options is used from the keyboard.
const PANEL_KEYS: &str = "↑ ↓ to move · Enter or Space to choose · Esc to close";

/// A button on the bar: an icon, and its name beside it where one is
/// given. No fill until the pointer is over it.
fn bar_button(
    id: impl Into<gpui::ElementId>,
    glyph: Icon,
    text: Option<&str>,
    on: bool,
) -> gpui::Stateful<gpui::Div> {
    // Tab reaches it, ringed while it has the keys.
    crate::ui::style::tabbable(div().id(id).border_1().border_color(rgba(0)))
        .role(Role::Button)
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px(px(10.))
        .py_2()
        .rounded_md()
        .cursor_pointer()
        .text_sm()
        .text_color(rgb(0xffffff))
        .when(on, |b| b.bg(rgba(0xffffff33)))
        .hover(|s| s.bg(rgba(0xffffff26)))
        .active(|s| s.bg(rgba(0xffffff40)))
        .child(icon(glyph, 20., 0xffffff))
        .when_some(text, |b, text| b.child(text.to_owned()))
}

/// Ten seconds back or on: a turn with the number inside, as players show it.
fn skip_glyph(glyph: Icon) -> gpui::Div {
    div()
        .relative()
        .flex_none()
        .size(gpui::rems(1.5))
        .child(icon(glyph, 24., 0xffffff))
        .child(
            div()
                .absolute()
                .top(gpui::rems(0.5))
                .left_0()
                .w_full()
                .text_center()
                .text_size(gpui::rems(0.5))
                .line_height(gpui::rems(0.75))
                .font_weight(FontWeight::BOLD)
                .child("10"),
        )
}

/// A series' episode in a saved title, apart from the series' name:
/// "Bosch S04E01 · Ask the Dust" is "Bosch" and "S4 E1 · Ask the Dust".
pub(crate) fn episode_in(title: &str) -> Option<(&str, String)> {
    let (head, name) = match title.split_once(" · ") {
        Some((head, name)) => (head, Some(name)),
        None => (title, None),
    };
    let (series, code) = head.rsplit_once(' ')?;
    let (season, number) = code.strip_prefix('S')?.split_once('E')?;
    let (season, number): (u32, u32) = (season.parse().ok()?, number.parse().ok()?);
    let code = format!("S{season} E{number}");
    Some((
        series,
        match name {
            Some(name) => format!("{code} · {name}"),
            None => code,
        },
    ))
}

/// Where along the seek bar a pointer at `x` points, from 0 to 1.
pub fn fraction(bounds: Bounds<Pixels>, x: Pixels) -> f32 {
    let width = f32::from(bounds.size.width);
    if width <= 0. {
        return 0.;
    }
    (f32::from(x - bounds.left()) / width).clamp(0., 1.)
}

impl Shell {
    pub(crate) fn button(
        &self,
        name: &str,
        description: &str,
        action: Action,
        active: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // Fit and Fill are a choice of two, and so are the shapes one of
        // several: the chosen one says so.
        let choice = matches!(action, Action::Fit | Action::Fill | Action::Shape(..));
        // The chosen one looks as a chosen value does anywhere.
        match choice {
            true => style::tabbable(style::chip_style(active)),
            false => button_style(active),
        }
        .id(SharedString::from(format!("{action:?}")))
        .debug_selector(move || format!("{action:?}"))
        .role(if choice {
            Role::RadioButton
        } else {
            Role::Button
        })
        .when(choice, |b| {
            b.aria_toggled(if active {
                Toggled::True
            } else {
                Toggled::False
            })
        })
        .aria_label(SharedString::from(description.to_owned()))
        // What a sign does, and its key, for the pointer resting on it.
        .tooltip(tip(match framing_key(action) {
            Some(key) => format!("{description} ({key})"),
            None => description.to_owned(),
        }))
        .on_click(cx.listener(move |this, _, window, cx| this.perform(action, window, cx)))
        .child(name.to_owned())
    }

    fn bar_action(
        &self,
        glyph: Icon,
        description: &str,
        action: Action,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        bar_button(
            SharedString::from(format!("{action:?}")),
            glyph,
            None,
            false,
        )
        .debug_selector(move || format!("{action:?}"))
        .aria_label(SharedString::from(description.to_owned()))
        .on_click(cx.listener(move |this, _, window, cx| this.perform(action, window, cx)))
    }

    /// Fullscreen belongs to the app window. Everything else goes to libmpv.
    pub(crate) fn perform(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Fullscreen => {
                window.toggle_fullscreen();
                // Entering fullscreen starts the quiet spell too.
                self.arm_cursor_timer(window, cx);
            }
            Action::Windowed if window.is_fullscreen() => window.toggle_fullscreen(),
            Action::Windowed => {}
            Action::Bars => self.look_for_bars(cx),
            // Where they stand is the profile's, so the next title has it too.
            Action::Subtitle(by) => {
                let lift = i32::from(self.settings.subtitle_lift) + by;
                let lift = lift.clamp(0, SUBTITLE_LIFT_MAX.into()) as u8;
                self.change_profile(move |s| s.subtitle_lift = lift, window, cx);
                self.send(Action::SubtitleLift(lift));
            }
            action => {
                let starting = self.settings.volume;
                if let Some(session) = self.session.as_mut() {
                    let level = session.state.volume.unwrap_or(starting);
                    match action {
                        // Samples cannot tell a seek clamped at the end
                        // from playback.
                        Action::Seek(_) | Action::SeekTo(_) => session.watch.seeked(),
                        // Shown at once: the player's next sample confirms
                        // it. Changing the volume turns the sound back on.
                        Action::Volume(step) => {
                            let level = (i32::from(level) + step).clamp(0, 100);
                            session.state.volume = Some(level as u8);
                            session.state.muted = false;
                        }
                        Action::VolumeTo(level) => {
                            session.state.volume = Some(level.min(100));
                            session.state.muted = false;
                        }
                        Action::Mute => session.state.muted = !session.state.muted,
                        Action::Paused(on) => session.state.paused = on,
                        // The viewer cuts it otherwise: a search still
                        // going must not cut it again.
                        Action::Shape(..) | Action::Crop(..) | Action::Reset => {
                            session.bars = Default::default()
                        }
                        _ => {}
                    }
                }
                self.send(action)
            }
        }
        self.activity(window, cx);
    }

    /// Playback has not shown a picture yet: the stream is still opening,
    /// so Stop stays in reach and the page says what is happening.
    ///
    /// Once it has played, a source taking over from another is a switch,
    /// never an opening again.
    pub(crate) fn opening(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| !s.opened && !crate::ui::playback::pictured(&s.state))
    }

    /// Another source is taking over from the one that played: what the
    /// switch is doing.
    pub(crate) fn switching(&self) -> Option<SharedString> {
        let session = self.session.as_ref().filter(|s| s.opened)?;
        let switcher = &session.switcher;
        if switcher.pending.is_some() {
            return Some(match switcher.status.is_empty() {
                true => "Switching source".into(),
                false => switcher.status.clone(),
            });
        }
        // Between the two files the player reports no time.
        session
            .state
            .time
            .is_none()
            .then(|| "Switching source".into())
    }

    /// `stage`, and how long ago Play was pressed once that is worth saying.
    fn counted(&self, stage: String, cx: &App) -> String {
        match self.opening_wait(cx) {
            wait if wait >= 2. => format!("{stage} · {} s", wait as u64),
            _ => stage,
        }
    }

    /// What the opening waits on, in plain words, and for how long.
    pub(crate) fn opening_stage(&self, cx: &App) -> String {
        let Some(state) = self.session.as_ref().map(|s| &s.state) else {
            return String::new();
        };
        let stage = if !state.notice.is_empty() {
            state.notice.clone()
        } else if !state.summary.is_empty() {
            format!("Buffering · {}", state.summary)
        } else {
            "Starting".to_owned()
        };
        self.counted(stage, cx)
    }

    /// Playing, and waiting for data: what it waits on.
    pub(crate) fn buffering(&self) -> Option<String> {
        let session = self.session.as_ref()?;
        let state = &session.state;
        let still = state.paused && !session.stuck();
        if !state.starving || still || state.time.is_none() || self.opening() {
            return None;
        }
        Some(if state.summary.is_empty() {
            "Buffering".to_owned()
        } else {
            format!("Buffering · {}", state.summary)
        })
    }

    pub(crate) fn bar_visible(&self, window: &Window, cx: &App) -> bool {
        let now = cx.background_executor().now();
        self.panel.is_some()
            || self.control_focused(window, cx)
            || self.chrome.pointer_in_bar
            || self.chrome.scrub.is_some()
            || self.chrome.volume_drag.is_some()
            // Before the picture there is nothing to seek or pause: the
            // opening card has the screen until the pointer or Tab asks.
            || (!self.opening() && self.bar_until.is_some_and(|until| now < until))
    }

    /// Show the bar for a few seconds, after a key or a button.
    pub(crate) fn activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hidden = !self.bar_visible(window, cx);
        self.bar_until = Some(cx.background_executor().now() + BAR_TIMEOUT);
        if hidden {
            cx.notify();
        }
        if self.bar_task.is_some() {
            return;
        }
        self.bar_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let wait = this
                    .update(cx, |shell, cx| {
                        let now = cx.background_executor().now();
                        shell
                            .bar_until
                            .map(|until| until.saturating_duration_since(now))
                    })
                    .ok()
                    .flatten();
                match wait {
                    Some(wait) if !wait.is_zero() => cx.background_executor().timer(wait).await,
                    _ => break,
                }
            }
            let _ = this.update(cx, |shell, cx| {
                shell.bar_task = None;
                cx.notify();
            });
        }));
    }

    /// The pointer moved on the player page: over the bottom zone or not.
    fn pointer_moved(&mut self, in_bar: bool, cx: &mut Context<Self>) {
        if self.chrome.pointer_in_bar != in_bar {
            self.chrome.pointer_in_bar = in_bar;
            // Moved off the bar it goes at once, also after a press on it.
            if !in_bar {
                self.bar_until = None;
            }
            cx.notify();
        }
    }

    /// The mouse was moved to or pressed at `position` on the player page.
    fn pointer_at(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let zone = window.viewport_size().height - bar_zone(window);
        self.pointer_moved(position.y >= zone, cx);
        self.pointer_stirred(window, cx);
    }

    /// The mouse was moved, pressed or let go on the player page: in
    /// fullscreen the quiet spell before the pointer hides starts again.
    fn pointer_stirred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !window.is_fullscreen() {
            self.chrome.cursor_task = None;
            return;
        }
        self.arm_cursor_timer(window, cx);
    }

    /// Hide the pointer after a quiet spell, if the player is still
    /// fullscreen by then.
    fn arm_cursor_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chrome.cursor_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(CURSOR_TIMEOUT).await;
            let _ = this.update_in(cx, |shell, window, cx| {
                // Over the bar and panels too: three quiet seconds hide it
                // anywhere, and the next movement brings it back. Not while
                // a button is held on the seek bar or the volume.
                let idle = window.is_fullscreen()
                    && shell.chrome.scrub.is_none()
                    && shell.chrome.volume_drag.is_none()
                    && shell.page == crate::ui::home::Page::Player;
                if idle {
                    shell.chrome.cursor_hides += 1;
                    crate::platform::cursor::hide_until_moved();
                    // A bar it rested on goes with it.
                    if shell.chrome.pointer_left() {
                        cx.notify();
                    }
                }
                shell.chrome.cursor_task = None;
            });
        }));
    }

    pub(crate) fn toggle_panel(
        &mut self,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A trailer has one source, and the tracks it came with.
        if self.trailer_plays() && panel != Panel::Details {
            self.activity(window, cx);
            return;
        }
        self.panel = (self.panel != Some(panel)).then_some(panel);
        self.chrome.panel_on = None;
        // A panel just opened has the arrows for its list.
        if self.panel.is_some() && self.volume_focus.is_focused(window) {
            self.player_focus.focus(window, cx);
        }
        if self.panel == Some(Panel::Sources) {
            self.load_sources(window, cx);
        }
        self.activity(window, cx);
        cx.notify();
    }

    /// The viewer's choice replaces the profile's preference for this session.
    /// A subtitle choice, Off included, then stays when the audio changes.
    pub(crate) fn choose_track(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = &mut self.session {
            session.tracks_chosen = true;
            if matches!(action, Action::Subtitles(_)) {
                session.captions.control = SubtitleControl::Manual;
            }
        }
        self.perform(action, window, cx);
    }

    /// The open panel's options in the order listed, and whether each is
    /// the current one.
    fn panel_options(&self) -> Vec<(PanelOption, bool)> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let tracks = |kind: TrackKind| session.state.tracks.iter().filter(move |t| t.kind == kind);
        match self.panel {
            Some(Panel::Audio) => tracks(TrackKind::Audio)
                .map(|t| (PanelOption::Track(Action::Audio(t.id as i32)), t.selected))
                .collect(),
            Some(Panel::Subtitles) => {
                let off = !tracks(TrackKind::Subtitle).any(|t| t.selected);
                std::iter::once((PanelOption::Track(Action::Subtitles(0)), off))
                    .chain(tracks(TrackKind::Subtitle).map(|t| {
                        (
                            PanelOption::Track(Action::Subtitles(t.id as i32)),
                            t.selected,
                        )
                    }))
                    .collect()
            }
            Some(Panel::Sources) => session
                .switcher
                .sources
                .iter()
                .enumerate()
                .map(|(i, s)| (PanelOption::Source(i), s.current))
                .chain(
                    self.found_in_player()
                        .into_iter()
                        .map(|i| (PanelOption::Found(i), false)),
                )
                .collect(),
            _ => Vec::new(),
        }
    }

    /// What option `at` of the open panel is.
    fn panel_row(&self, option: PanelOption) -> Option<PanelRow> {
        Some(match option {
            PanelOption::Track(action) => PanelRow::Track(action),
            PanelOption::Source(at) => {
                let source = self.session.as_ref()?.switcher.sources.get(at)?;
                PanelRow::Saved(source.info_hash.clone(), source.file)
            }
            PanelOption::Found(at) => PanelRow::Found(Box::new(self.found(at)?.clone())),
        })
    }

    /// Where the row the keys are on stands in the open panel now. None once
    /// it is not there any more.
    pub(crate) fn panel_at(&self) -> Option<usize> {
        let on = self.chrome.panel_on.as_ref()?;
        self.panel_options().iter().position(|(option, _)| {
            match (on, option) {
                (PanelRow::Track(a), PanelOption::Track(b)) => a == b,
                (PanelRow::Saved(hash, file), PanelOption::Source(_)) => {
                    matches!(self.panel_row(*option), Some(PanelRow::Saved(h, f))
                        if h.eq_ignore_ascii_case(hash) && f == *file)
                }
                // One that was found and is saved since is still that one.
                (PanelRow::Found(on), PanelOption::Source(_)) => {
                    matches!(self.panel_row(*option), Some(PanelRow::Saved(h, _))
                        if on.info_hash.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(&h)))
                }
                (PanelRow::Found(on), PanelOption::Found(at)) => {
                    self.found(*at).is_some_and(|c| c.same_release(on))
                }
                _ => false,
            }
        })
    }

    /// Up, Down and Enter in a panel with options. False when the key is
    /// not the panel's.
    fn panel_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // A source that cannot continue here asks first.
        let confirm = self
            .session
            .as_ref()
            .and_then(|s| s.switcher.confirm.as_ref())
            .map(|(index, _)| *index);
        if let Some(index) = confirm.filter(|_| self.panel == Some(Panel::Sources)) {
            match key {
                "enter" | "space" => self.switch_to(index, true, window, cx),
                _ => return false,
            }
            cx.notify();
            return true;
        }
        let options = self.panel_options();
        if options.is_empty() {
            return false;
        }
        let last = options.len() - 1;
        let at = self
            .panel_at()
            .unwrap_or_else(|| options.iter().position(|(_, on)| *on).unwrap_or(0))
            .min(last);
        let reveal = |this: &mut Self, to: usize, window: &mut Window| {
            this.chrome.panel_on = this.panel_row(options[to].0);
            if to == 0 {
                // The first option: the panel's heading shows with it.
                this.chrome.panel_scroll.set_offset(Point::default());
            } else {
                this.chrome
                    .panel_rows
                    .reveal(&this.chrome.panel_scroll, to, window);
            }
        };
        match key {
            "up" => reveal(self, at.saturating_sub(1), window),
            "down" => reveal(self, (at + 1).min(last), window),
            "home" => reveal(self, 0, window),
            "end" => reveal(self, last, window),
            // Space chooses too, as in every list: it is not Pause while
            // the list has the keys.
            "enter" | "space" => {
                self.chrome.panel_on = self.panel_row(options[at].0);
                match options[at] {
                    (PanelOption::Track(action), _) => self.choose_track(action, window, cx),
                    (PanelOption::Found(index), _) => self.take_found(index, window, cx),
                    (PanelOption::Source(_), true) => {}
                    (PanelOption::Source(index), false) => {
                        let busy = self
                            .session
                            .as_ref()
                            .is_some_and(|s| s.switcher.pending.is_some());
                        if !busy {
                            self.switch_to(index, false, window, cx);
                        }
                    }
                }
            }
            _ => return false,
        }
        self.activity(window, cx);
        cx.notify();
        true
    }

    /// The keys of an open panel. The next episode's card, the topmost
    /// thing, takes the first Escape while it is there.
    /// `rows`: there is something in it to choose.
    pub(crate) fn panel_keys(&self, rows: bool) -> &'static str {
        match (rows, self.credits_card().is_some()) {
            (true, true) => {
                "↑ ↓ to move · Enter or Space to choose · Esc hides the next episode's card, then \
                 closes this"
            }
            (true, false) => PANEL_KEYS,
            (false, true) => "Esc hides the next episode's card, then closes this",
            (false, false) => "Esc to close",
        }
    }

    /// A control in the player has the keys, reached with Tab: the bar
    /// stays, and Enter and Space press that control.
    pub(crate) fn control_focused(&self, window: &Window, cx: &App) -> bool {
        self.player_focus.contains_focused(window, cx) && !self.player_focus.is_focused(window)
    }

    /// Close what lies over the picture, the topmost first: the next
    /// episode's card, a panel's question, then the panel. False when there
    /// is nothing of the kind.
    fn close_topmost(&mut self, cx: &mut Context<Self>) -> bool {
        if self.credits_card().is_some() {
            self.watch_credits(cx);
            return true;
        }
        if self.panel == Some(Panel::Sources)
            && let Some(session) = self.session.as_mut()
            && session.switcher.confirm.take().is_some()
        {
            cx.notify();
            return true;
        }
        let closed = self.panel.take().is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    /// The seek or volume slider has the keys.
    fn slider_focused(&self, window: &Window) -> bool {
        self.bar_ends.0.is_focused(window) || self.volume_focus.is_focused(window)
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // While it opens, Escape gives up in one press, whatever has the
        // keys and whatever is open.
        if event.keystroke.key == "escape" && self.opening() {
            self.perform(Action::Quit, window, cx);
            return;
        }
        if self.control_focused(window, cx) && !event.keystroke.modifiers.modified() {
            match event.keystroke.key.as_str() {
                // The focused control acts on the key's release; a slider
                // has no press of its own, so Space still pauses there.
                "enter" | "space" if !self.slider_focused(window) => return,
                // Back to the picture's own keys, and what is open closes
                // with it.
                "escape" => {
                    self.close_topmost(cx);
                    self.player_focus.focus(window, cx);
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        let credits = self.credits_card().is_some();
        // One thing at a time, fullscreen or not, before Escape is for the
        // window or the page.
        if event.keystroke.key == "escape" && self.close_topmost(cx) {
            return;
        }
        // The volume slider's arrows are its own while it has the keys.
        let sliding = matches!(event.keystroke.key.as_str(), "up" | "down")
            && self.volume_focus.is_focused(window);
        if self.panel.is_some()
            && !sliding
            && !event.keystroke.modifiers.modified()
            && self.panel_key(event.keystroke.key.as_str(), window, cx)
        {
            return;
        }
        match event.keystroke.key.as_str() {
            // An open panel keeps Enter, choices or not.
            "enter" if credits && self.panel.is_some() => {}
            "enter" if credits && !event.keystroke.modifiers.modified() => {
                self.play_next(window, cx)
            }
            "enter"
                if self.panel.is_none()
                    && !event.keystroke.modifiers.modified()
                    && self.intro_offered(window, cx).is_some() =>
            {
                self.skip_intro(window, cx)
            }
            "h" => self.show_home(window, cx),
            "backspace" => self.go_back(window, cx),
            "escape" if !window.is_fullscreen() => self.go_back(window, cx),
            "i" => self.toggle_panel(Panel::Details, window, cx),
            "l" => self.toggle_panel(Panel::Audio, window, cx),
            "v" => self.toggle_panel(Panel::Subtitles, window, cx),
            "o" => self.toggle_panel(Panel::Sources, window, cx),
            "n" => self.play_next(window, cx),
            "up" if event.keystroke.modifiers.shift => {
                self.perform(Action::Subtitle(5), window, cx)
            }
            "down" if event.keystroke.modifiers.shift => {
                self.perform(Action::Subtitle(-5), window, cx)
            }
            "home" => self.perform(Action::SeekTo(0), window, cx),
            "left" if event.keystroke.modifiers.shift => {
                self.perform(Action::Seek(-60), window, cx)
            }
            "right" if event.keystroke.modifiers.shift => {
                self.perform(Action::Seek(60), window, cx)
            }
            "pageup" | "pagedown" => {
                // A tenth of the file at a time.
                let time = self.session.as_ref().and_then(|s| s.state.time);
                if let (Some(duration), Some(time)) = (self.duration(), time) {
                    let step = duration / 10.;
                    let to = if event.keystroke.key == "pageup" {
                        time - step
                    } else {
                        time + step
                    };
                    let ms = (to.clamp(0., duration) * 1000.).round() as u64;
                    self.perform(Action::SeekTo(ms), window, cx);
                }
            }
            key => match shortcut(key) {
                Some(action) => self.perform(action, window, cx),
                None => self.activity(window, cx),
            },
        }
    }

    /// Where the seek bar points for a pointer at `position`.
    fn seek_fraction(&self, position: Point<Pixels>) -> Option<f32> {
        let bounds = self.chrome.seek_bounds.get()?;
        Some(fraction(bounds, position.x))
    }

    fn duration(&self) -> Option<f64> {
        self.session
            .as_ref()
            .and_then(|s| s.state.duration)
            .filter(|d| *d > 0.)
    }

    /// The pointer went down on the seek bar: start scrubbing there.
    pub(crate) fn scrub_start(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.duration().is_none() {
            return;
        }
        self.chrome.scrub = self.seek_fraction(position);
        cx.notify();
    }

    pub(crate) fn scrub_move(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.chrome.scrub.is_some() {
            self.chrome.scrub = self.seek_fraction(position);
            self.chrome.hover = self.chrome.scrub;
            cx.notify();
        }
    }

    /// The pointer came up: seek to where the scrub ended.
    pub(crate) fn scrub_end(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.chrome.scrub.take() else {
            return;
        };
        if let Some(duration) = self.duration() {
            let ms = (f64::from(at) * duration * 1000.).round() as u64;
            if let Some(session) = self.session.as_mut() {
                session.watch.seeked();
            }
            self.send(Action::SeekTo(ms));
        }
        cx.notify();
    }

    fn seek_bar(&mut self, progress: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let duration = self.duration();
        let shown = self.chrome.scrub.unwrap_or(progress);
        let pointed = self.chrome.scrub.or(self.chrome.hover).zip(duration);
        let tip = pointed.map(|(at, duration)| {
            let time = f64::from(at) * duration;
            let picture = self.preview(time, duration, cx).map(framed);
            let width = picture.as_ref().map_or(TIP, |(size, _)| size.width);
            // Over the pointer, and within the bar.
            let bar = self.chrome.seek_bounds.get().map(|b| b.size.width);
            let left = bar.map(|bar| (bar * at - width / 2.).min(bar - width).max(px(0.)));
            (at, left, width, clock(time), picture)
        });
        let engaged = self.chrome.scrub.is_some() || self.chrome.hover.is_some();
        let ahead = self
            .session
            .as_ref()
            .and_then(|s| s.state.buffered)
            .zip(duration)
            .filter(|(_, duration)| *duration > 0.)
            .map(|(until, duration)| (until / duration).clamp(0., 1.) as f32)
            .filter(|ahead| *ahead > progress);
        // While dragging, the slider speaks the time it will seek to.
        let position = match (self.chrome.scrub, duration) {
            (Some(at), Some(duration)) => {
                format!("{} / {}", clock(f64::from(at) * duration), clock(duration))
            }
            _ => self
                .session
                .as_ref()
                .map(|s| s.state.position.clone())
                .unwrap_or_default(),
        };
        let bounds = self.chrome.seek_bounds.clone();
        let scrubbing = self.chrome.scrub.is_some();
        let shell = cx.entity().downgrade();
        // Tab reaches it first in the bar, tinted while it has the keys (a
        // ring's border would move the track under the pointer); the arrows
        // move it as they do everywhere in the player.
        div()
            .id("seek")
            .tab_index(0)
            .focus_visible(|s| s.bg(rgba(0xffffff26)))
            .track_focus(&self.bar_ends.0)
            .rounded_md()
            .debug_selector(|| "seek".into())
            .role(Role::Slider)
            .aria_label("Position")
            .aria_value(SharedString::from(position))
            .aria_numeric_value(f64::from(shown) * 100.)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .aria_keyshortcuts("Left Right Shift+Left Shift+Right PageUp PageDown Home")
            // Assistive technology adjusts it as the arrow keys do.
            .on_a11y_action(gpui::accesskit::Action::Increment, {
                let shell = shell.clone();
                move |_, window, cx| {
                    shell
                        .update(cx, |this, cx| this.perform(Action::Seek(10), window, cx))
                        .ok();
                }
            })
            .on_a11y_action(gpui::accesskit::Action::Decrement, {
                let shell = shell.clone();
                move |_, window, cx| {
                    shell
                        .update(cx, |this, cx| this.perform(Action::Seek(-10), window, cx))
                        .ok();
                }
            })
            .relative()
            .w_full()
            .h(px(20.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.keys_to_picture(window, cx);
                    this.scrub_start(event.position, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let at = this.seek_fraction(event.position);
                if this.chrome.hover != at {
                    this.chrome.hover = at;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.chrome.hover.take().is_some() {
                    cx.notify();
                }
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(if engaged { 6. } else { 4. }))
                    .rounded_full()
                    .bg(rgba(0xffffff40))
                    // What is read ahead, lighter: up to there a jump goes
                    // on at once.
                    .when_some(ahead, |track, ahead| {
                        track.child(
                            div()
                                .debug_selector(|| "seek-buffered".into())
                                .absolute()
                                .top_0()
                                .left(relative(progress))
                                .h_full()
                                .rounded_full()
                                .w(relative(ahead - progress))
                                .bg(rgba(0xffffff73)),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .h_full()
                            .rounded_full()
                            .w(relative(shown))
                            .bg(rgb(ACCENT)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(if engaged { 3. } else { 4. }))
                    .left(relative(shown))
                    .ml(px(if engaged { -7. } else { -6. }))
                    .size(px(if engaged { 14. } else { 12. }))
                    .rounded_full()
                    .bg(rgb(0xffffff)),
            )
            // Over Skip intro and the next episode's card, which stand where
            // it does.
            .children(tip.map(|(at, left, width, time, picture)| {
                let tip = div()
                    .debug_selector(|| "seek-tip".into())
                    .absolute()
                    .bottom(px(24.))
                    .map(|tip| match left {
                        Some(left) => tip.left(left),
                        None => tip.left(relative(at)).ml(width / -2.),
                    })
                    .w(width)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .children(picture.map(|(size, picture)| {
                        div()
                            .debug_selector(|| "seek-picture".into())
                            .w(size.width)
                            .h(size.height)
                            .rounded_md()
                            .overflow_hidden()
                            .border_1()
                            .border_color(rgba(0xffffff59))
                            .bg(rgb(0x000000))
                            .shadow_lg()
                            .child(img(picture).size_full().rounded_md())
                    }))
                    .child(
                        div()
                            .w(TIP)
                            .py_1()
                            .rounded_md()
                            .bg(rgba(0x000000d9))
                            .text_xs()
                            .text_center()
                            .child(time),
                    );
                deferred(tip)
            }))
            // Records where the bar is, and while scrubbing follows the
            // pointer anywhere in the window until the button comes up.
            .child(
                canvas(
                    move |laid, _, _| bounds.set(Some(laid)),
                    move |_, _, window, _| {
                        let moved = shell.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if scrubbing && phase == DispatchPhase::Capture {
                                let _ = moved.update(cx, |s, cx| s.scrub_move(event.position, cx));
                            }
                        });
                        let released = shell.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            // The button that started the drag ends it, drawn
                            // by then or not, and the quiet spell before the
                            // pointer hides starts.
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                let _ = released.update(cx, |s, cx| {
                                    if s.chrome.scrub.is_some() {
                                        s.scrub_end(cx);
                                        s.pointer_stirred(window, cx);
                                    }
                                });
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }

    /// Set the volume from a pointer at `position` along its track.
    fn volume_at(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.chrome.volume_bounds.get() else {
            return;
        };
        let level = (fraction(bounds, position.x) * 100.).round() as u8;
        if self.chrome.volume_drag != Some(level) {
            self.chrome.volume_drag = Some(level);
            self.perform(Action::VolumeTo(level), window, cx);
        }
    }

    /// The speaker and how loud it plays. The speaker turns the sound off
    /// and back on; a click or a drag along the track sets the volume.
    /// `track` is false where the bar has no room for one.
    fn volume_control(
        &mut self,
        track: bool,
        inset: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let session = self.session.as_ref().expect("a session");
        let level = session
            .state
            .volume
            .unwrap_or(self.settings.volume)
            .min(100);
        let muted = session.state.muted;
        let level = self.chrome.volume_drag.unwrap_or(level);
        let shown = if muted { 0. } else { f32::from(level) / 100. };
        let bounds = self.chrome.volume_bounds.clone();
        let shell = cx.entity().downgrade();
        let step = |by: i32| {
            let shell = shell.clone();
            move |_: Option<&gpui::accesskit::ActionData>, window: &mut Window, cx: &mut App| {
                shell
                    .update(cx, |this, cx| this.perform(Action::Volume(by), window, cx))
                    .ok();
            }
        };
        let speaker = bar_button(
            "mute",
            if muted || level == 0 {
                Icon::Muted
            } else {
                Icon::Volume
            },
            None,
            false,
        )
        .debug_selector(|| "mute".into())
        .px(inset)
        .aria_label(if muted {
            "Turn the sound on"
        } else {
            "Turn the sound off"
        })
        .aria_keyshortcuts("M")
        .tooltip(tip(if muted { "Unmute (M)" } else { "Mute (M)" }))
        .on_click(cx.listener(|this, _, window, cx| this.perform(Action::Mute, window, cx)));
        let slider = div()
            .id("volume")
            .tab_index(0)
            .focus_visible(|s| s.bg(rgba(0xffffff26)))
            .track_focus(&self.volume_focus)
            .rounded_md()
            .debug_selector(|| "volume".into())
            .role(Role::Slider)
            .aria_label("Volume")
            .aria_value(SharedString::from(if muted {
                format!("{level}%, sound off")
            } else {
                format!("{level}%")
            }))
            .aria_numeric_value(f64::from(level))
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .aria_keyshortcuts("Up Down")
            .on_a11y_action(gpui::accesskit::Action::Increment, step(5))
            .on_a11y_action(gpui::accesskit::Action::Decrement, step(-5))
            .relative()
            .flex_none()
            .w(px(72.))
            .h(px(20.))
            .mr_2()
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.keys_to_picture(window, cx);
                    this.chrome.volume_drag = None;
                    this.volume_at(event.position, window, cx);
                }),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgba(0xffffff40))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .h_full()
                            .rounded_full()
                            .w(relative(shown))
                            .bg(rgb(0xffffff)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(4.))
                    .left(relative(shown))
                    .ml(px(-6.))
                    .size(px(12.))
                    .rounded_full()
                    .bg(rgb(0xffffff)),
            )
            // Records where the track is, and while dragging follows the
            // pointer anywhere in the window until the button comes up.
            .child(
                canvas(
                    move |laid, _, _| bounds.set(Some(laid)),
                    move |_, _, window, _| {
                        let moved = shell.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = moved.update(cx, |s, cx| {
                                    if s.chrome.volume_drag.is_some() {
                                        s.volume_at(event.position, window, cx)
                                    }
                                });
                            }
                        });
                        let released = shell.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                let _ = released.update(cx, |s, cx| {
                                    if s.chrome.volume_drag.take().is_some() {
                                        // Each step showed the bar a while longer.
                                        if !s.chrome.pointer_in_bar {
                                            s.bar_until = None;
                                        }
                                        s.pointer_stirred(window, cx);
                                        cx.notify();
                                    }
                                });
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        div()
            .flex()
            .flex_none()
            .items_center()
            .child(speaker)
            .when(track, |row| row.child(slider))
    }

    fn bar(&mut self, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let session = self.session.as_ref().expect("a session");
        let s = &session.state;
        let title = session.title.clone();
        let next = session.next.clone();
        let progress = match (s.time, s.duration) {
            (Some(time), Some(total)) if total > 0. => (time / total).clamp(0., 1.) as f32,
            _ => 0.,
        };
        let fullscreen = window.is_fullscreen();
        let paused = s.paused;
        let position = s.position.clone();
        let back = self.page_name(
            self.history
                .last()
                .copied()
                .unwrap_or(crate::ui::home::Page::Home),
        );
        let seek = self.seek_bar(progress, cx);
        // Names beside the icons while there is room for them.
        let roomy = window.viewport_size().width >= window.rem_size() * 68.;
        // Short of that, the icons that are hardest to read keep their
        // names while they fit: Audio, Sources and Details.
        let named = window.viewport_size().width >= window.rem_size() * 56.;
        // The narrowest windows keep every control by standing them closer,
        // and the volume by its speaker alone.
        let tight = window.viewport_size().width < px(600.);
        let inset = px(if tight { 5. } else { 10. });
        let volume = self.volume_control(window.viewport_size().width >= px(700.), inset, cx);
        let next = next.map(|line| {
            bar_button(
                "next-episode",
                Icon::Next,
                roomy.then_some("Next episode"),
                false,
            )
            .debug_selector(|| "next-episode".into())
            .px(inset)
            .aria_label(SharedString::from(format!("Next episode: {line}")))
            .aria_keyshortcuts("N")
            .tooltip(tip("Next episode (N)"))
            .on_click(cx.listener(|this, _, window, cx| this.play_next(window, cx)))
        });
        let panels = [
            (
                Panel::Subtitles,
                "subtitles",
                "Subtitle tracks",
                "V",
                "Subtitles",
                Icon::Subtitles,
            ),
            (
                Panel::Audio,
                "audio",
                "Audio tracks",
                "L",
                "Audio",
                Icon::Audio,
            ),
            (
                Panel::Sources,
                "sources",
                "Other sources",
                "O",
                "Sources",
                Icon::Sources,
            ),
            (
                Panel::Details,
                "details",
                "Picture and details",
                "I",
                "Details",
                Icon::Details,
            ),
        ]
        .into_iter()
        .filter(|(panel, ..)| !self.trailer_plays() || *panel == Panel::Details)
        .map(|(panel, id, description, key, text, glyph)| {
            let open = self.panel == Some(panel);
            let shown = roomy || (named && panel != Panel::Subtitles);
            bar_button(id, glyph, shown.then_some(text), open)
                .debug_selector(move || format!("bar-{id}"))
                .px(inset)
                .aria_label(description)
                .aria_keyshortcuts(key)
                .tooltip(tip(format!("{text} ({key})")))
                .aria_expanded(open)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.toggle_panel(panel, window, cx)),
                )
        });
        // A series' name, then which episode of it.
        let heading = match episode_in(&title) {
            Some((series, episode)) => div()
                .flex()
                .items_baseline()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.6))
                        .truncate()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(series.to_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(0xcfcde6))
                        .child(episode),
                ),
            None => div()
                .truncate()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.clone()),
        };
        let rows = div()
            .id("bar-rows")
            // Between the controls a click does nothing; above them it is
            // on the picture.
            .on_click(|_, _, cx| cx.stop_propagation())
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .px(px(if tight { 10. } else { 20. }))
            .pb_3()
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_3()
                    .child(
                        div()
                            .id("playing-title")
                            .role(Role::Heading)
                            .aria_label(title)
                            .flex_1()
                            .min_w_0()
                            .child(heading),
                    )
                    .child(
                        div()
                            .id("position")
                            // Read when asked for, not every second.
                            .role(Role::Label)
                            .aria_label(SharedString::from(position.clone()))
                            .flex_none()
                            .text_sm()
                            .text_color(rgb(0xe6e5f5))
                            .child(position),
                    ),
            )
            .child(seek)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(if tight { 0. } else { 4. }))
                    .child(
                        bar_button(
                            "back-home",
                            Icon::Back,
                            roomy.then_some(back.as_ref()),
                            false,
                        )
                        .px(inset)
                        .aria_label(SharedString::from(format!("Back to {back}")))
                        .aria_keyshortcuts("Backspace")
                        .tooltip(tip(format!("Back to {back} (Backspace)")))
                        .max_w(px(220.))
                        .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx))),
                    )
                    .child(
                        // The one filled control: what the hand looks for.
                        crate::ui::style::tabbable(
                            div().id("Pause").border_2().border_color(rgba(0)),
                        )
                        // A white ring would vanish on the white button.
                        .focus_visible(|s| s.border_color(rgb(style::FOCUS)))
                        .debug_selector(|| "Pause".into())
                        .role(Role::Button)
                        .aria_label(if paused {
                            "Resume playback"
                        } else {
                            "Pause playback"
                        })
                        .aria_keyshortcuts("Space")
                        .tooltip(tip(if paused {
                            "Play (Space)"
                        } else {
                            "Pause (Space)"
                        }))
                        .flex_none()
                        .mx_1()
                        .size(gpui::rems(2.5))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(rgb(0xffffff))
                        .hover(|s| s.bg(rgb(0xe6e5f5)))
                        .active(|s| s.bg(rgb(0xcfcde6)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.perform(Action::Pause, window, cx)
                        }))
                        .child(icon(
                            if paused { Icon::Play } else { Icon::Pause },
                            20.,
                            0x0b0a14,
                        )),
                    )
                    .child(
                        crate::ui::style::tabbable(
                            div().id("Seek(-10)").border_1().border_color(rgba(0)),
                        )
                        .debug_selector(|| "Seek(-10)".into())
                        .role(Role::Button)
                        .aria_label("Back ten seconds")
                        .aria_keyshortcuts("Left")
                        .tooltip(tip("Back 10 seconds (←)"))
                        .flex_none()
                        .py_2()
                        .px(px(if tight { 4. } else { 8. }))
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(rgb(0xffffff))
                        .hover(|s| s.bg(rgba(0xffffff26)))
                        .active(|s| s.bg(rgba(0xffffff40)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.perform(Action::Seek(-10), window, cx)
                        }))
                        .child(skip_glyph(Icon::Replay)),
                    )
                    .child(
                        crate::ui::style::tabbable(
                            div().id("Seek(10)").border_1().border_color(rgba(0)),
                        )
                        .debug_selector(|| "Seek(10)".into())
                        .role(Role::Button)
                        .aria_label("Forward ten seconds")
                        .aria_keyshortcuts("Right")
                        .tooltip(tip("Forward 10 seconds (→)"))
                        .flex_none()
                        .py_2()
                        .px(px(if tight { 4. } else { 8. }))
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(rgb(0xffffff))
                        .hover(|s| s.bg(rgba(0xffffff26)))
                        .active(|s| s.bg(rgba(0xffffff40)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.perform(Action::Seek(10), window, cx)
                        }))
                        .child(skip_glyph(Icon::Forward)),
                    )
                    .children(next)
                    .child(volume)
                    .child(div().flex_1().min_w_0())
                    .children(panels)
                    .child(if fullscreen {
                        self.bar_action(Icon::Windowed, "Exit fullscreen", Action::Windowed, cx)
                            .px(inset)
                            .aria_keyshortcuts("F")
                            .tooltip(tip("Exit fullscreen (F)"))
                    } else {
                        self.bar_action(Icon::Fullscreen, "Fullscreen", Action::Fullscreen, cx)
                            .px(inset)
                            .aria_keyshortcuts("F")
                            .tooltip(tip("Fullscreen (F)"))
                    })
                    .child(
                        self.bar_action(Icon::Stop, "Stop playback", Action::Quit, cx)
                            .track_focus(&self.bar_ends.1)
                            .px(inset)
                            .aria_keyshortcuts("Q")
                            .tooltip(tip("Stop (Q)")),
                    ),
            );
        div()
            .id("bar")
            .role(Role::Toolbar)
            .aria_label("Playback")
            .w_full()
            .pt_10()
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgba(0x05040a00), 0.),
                linear_color_stop(rgba(0x05040ae6), 0.55),
            ))
            .child(rows)
    }

    fn details_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = self.session.as_ref().expect("a session").state.clone();
        let f = s.framing;
        let (adjusting, technical) = (self.chrome.adjusting, self.chrome.technical);
        let cutting = self.chrome.cutting;
        let bars = cutting.then(|| self.bars_section(cx)).flatten();
        let status = self.bars_status(cutting);
        // Each value stands between its two buttons, two to a line where
        // the panel has room.
        let mut edges = div().flex().flex_wrap().gap_x_4().gap_y_2();
        for (edge, value) in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom]
            .into_iter()
            .map(|edge| (edge, f.edges[edge as usize]))
        {
            edges = edges.child(stepper(
                &format!("{edge:?}"),
                &format!("{value} px"),
                self.button(
                    "−",
                    &format!("Restore {edge:?} edge"),
                    Action::Crop(edge, -4),
                    false,
                    cx,
                ),
                self.button(
                    "+",
                    &format!("Crop {edge:?} edge"),
                    Action::Crop(edge, 4),
                    false,
                    cx,
                ),
            ));
        }
        let fit = self.button("Fit", "Fit picture", Action::Fit, !f.fill, cx);
        let fill = self.button("Fill", "Fill window", Action::Fill, f.fill, cx);
        let mut button = |name: &str, description: &str, action| {
            self.button(name, description, action, false, cx)
        };
        let whole =
            row()
                .child(fit)
                .child(fill)
                .child(button("Reset", "Reset framing", Action::Reset));
        edges = edges
            .child(stepper(
                "Zoom",
                &format!("{:.2}×", f.scale()),
                button("−", "Zoom out", Action::Zoom(-1)),
                button("+", "Zoom in", Action::Zoom(1)),
            ))
            .child(stepper(
                "Subtitles",
                &format!("{}%", f.subtitle_lift),
                button("−", "Lower subtitles", Action::Subtitle(-5)),
                button("+", "Raise subtitles", Action::Subtitle(5)),
            ));
        let pan = row()
            .child(label("Pan").w(gpui::rems(4.)))
            .child(button("←", "Pan left", Action::Pan(-1, 0)))
            .child(button("↑", "Pan up", Action::Pan(0, -1)))
            .child(button("↓", "Pan down", Action::Pan(0, 1)))
            .child(button("→", "Pan right", Action::Pan(1, 0)));
        panel_frame(
            "details-panel",
            "Framing and diagnostics",
            DETAILS_WIDTH,
            &self.chrome.panel_scroll,
        )
        .child(
            row()
                .justify_between()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Framing"))
                .when(adjusting, |row| {
                    row.child(label("Crop in source pixels").text_xs())
                }),
        )
        .child(whole)
        .children(status)
        .child(fold(
            "details-bars",
            "Cut black bars",
            cutting,
            cx.listener(|this, _, _, cx| {
                this.chrome.cutting = !this.chrome.cutting;
                cx.notify();
            }),
        ))
        .children(bars)
        // What few titles need stays out of the picture's way until it is
        // asked for.
        .child(fold(
            "details-adjust",
            "Crop, zoom and move",
            adjusting,
            cx.listener(|this, _, _, cx| {
                this.chrome.adjusting = !this.chrome.adjusting;
                cx.notify();
            }),
        ))
        .when(adjusting, |panel| panel.child(edges).child(pan))
        .child(div().h_px().bg(rgb(0x333142)))
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Output"))
        .child(
            div().flex().flex_col().gap_1().text_xs().children(
                [
                    (true, "Transfer", s.transfer.as_str()),
                    (true, "Source", &s.source),
                    (technical, "Renderer", &s.renderer),
                    (technical, "Timing", &s.timing),
                    (technical, "Color", s.mapping),
                    (technical, "Display", &s.display),
                ]
                .into_iter()
                .filter(|(shown, _, value)| *shown && !value.is_empty())
                .map(|(_, name, value)| {
                    div()
                        .flex()
                        .gap_2()
                        .child(label(name).w(gpui::rems(4.25)).flex_none())
                        .child(div().flex_1().min_w_0().child(value.to_owned()))
                }),
            ),
        )
        .child(fold(
            "details-technical",
            "Technical details",
            technical,
            cx.listener(|this, _, _, cx| {
                this.chrome.technical = !this.chrome.technical;
                cx.notify();
            }),
        ))
        .when(!s.notice.is_empty(), |panel| {
            panel.child(div().text_color(rgb(0xff956b)).child(s.notice.clone()))
        })
        .child(label("F1 lists every key of the player.").text_xs())
    }

    fn tracks_panel(
        &mut self,
        kind: TrackKind,
        cursor: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tracks: Vec<_> = self
            .session
            .as_ref()
            .map(|s| {
                s.state
                    .tracks
                    .iter()
                    .filter(|t| t.kind == kind)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let (title, id) = match kind {
            TrackKind::Audio => ("Audio", "audio-panel"),
            TrackKind::Subtitle => ("Subtitles", "subtitles-panel"),
        };
        let option = |at: usize, id: String, text: String, on: bool| {
            let keyed = cursor == Some(at);
            style::chip_style(on)
                .id(SharedString::from(id))
                .role(Role::RadioButton)
                .aria_label(SharedString::from(text.clone()))
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .aria_selected(keyed)
                .when(keyed, |b| {
                    b.border_color(rgb(style::FOCUS)).aria_active_descendant()
                })
                .child(text)
        };
        let mut list = div()
            .on_children_prepainted(self.chrome.panel_rows.record())
            .id(SharedString::from(format!("{id}-list")))
            .role(Role::RadioGroup)
            .aria_label(title)
            .flex()
            .flex_col()
            .gap_2();
        if kind == TrackKind::Subtitle {
            let off = !tracks.iter().any(|t| t.selected);
            list = list.child(
                option(0, "subtitle-off".into(), "Off".into(), off).on_click(cx.listener(
                    |this, _, window, cx| this.choose_track(Action::Subtitles(0), window, cx),
                )),
            );
        }
        let first = usize::from(kind == TrackKind::Subtitle);
        for (at, track) in tracks.iter().enumerate() {
            let at = first + at;
            let action = match kind {
                TrackKind::Audio => Action::Audio(track.id as i32),
                TrackKind::Subtitle => Action::Subtitles(track.id as i32),
            };
            list = list.child(
                option(
                    at,
                    format!("{id}-{}", track.id),
                    track.label(),
                    track.selected,
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.choose_track(action, window, cx)),
                ),
            );
        }
        if tracks.is_empty() {
            list = list.child(label(match kind {
                TrackKind::Audio => "No audio tracks reported yet",
                TrackKind::Subtitle => "No subtitle tracks in this file",
            }));
        }
        let keys = self.panel_keys(first > 0 || !tracks.is_empty());
        let series = self.series_section(kind, cx);
        let more = (kind == TrackKind::Subtitle).then(|| self.captions_section(cx));
        panel_frame(id, title, TRACKS_WIDTH, &self.chrome.panel_scroll)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(list)
            .child(div().text_xs().text_color(rgb(MUTED)).child(keys))
            .children(series)
            .children(more)
    }

    /// What is being opened with no player yet: "Coastline · S1 E2 · The
    /// Pier", or a film's name. None until the next episode is known.
    pub(crate) fn handoff_title(&self) -> Option<String> {
        let page = self
            .discover
            .title
            .as_ref()
            .filter(|_| self.page == crate::ui::home::Page::Title);
        let Some(view) = page else {
            return match &self.holding {
                Some(name) => Some(name.to_string()),
                None => self.next_up.clone(),
            };
        };
        let show = &view.catalog.title.name;
        let episode = view.episode.and_then(|i| view.catalog.episodes.get(i));
        Some(match episode {
            Some(e) => match e.number {
                Some(n) if e.name.is_empty() => format!("{show} · S{} E{n}", e.season),
                Some(n) => format!("{show} · S{} E{n} · {}", e.season, e.name),
                None => format!("{show} · {}", e.name),
            },
            None => show.clone(),
        })
    }

    /// The title a pressed Play waits on TMDB for.
    fn looking(&self) -> Option<&torflix_providers::tmdb::Hit> {
        self.discover.looking.as_ref().filter(|_| {
            self.holding.is_some()
                && self.play_after.is_none()
                && self.page == crate::ui::home::Page::Player
        })
    }

    /// The videos of the source being opened, when it is for the viewer to
    /// say which one to play.
    fn file_choice(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::ui::discover::Adding;
        let search = self.discover.title.as_ref()?.search.as_ref()?;
        let (
            _,
            _,
            Adding::ChoosingFile {
                metainfo,
                videos,
                at,
            },
            _,
        ) = search.adding.as_ref()?
        else {
            return None;
        };
        let keys_here = self.player_focus.is_focused(window);
        let rows = videos.iter().enumerate().map(|(place, &index)| {
            let file = &metainfo.files[index];
            let keyed = place == *at;
            let name = file.path.rsplit(['/', '\\']).next().unwrap_or(&file.path);
            let size = style::size(file.size);
            style::tabbable(style::chip_style(false))
                .id(("handoff-file", index))
                .debug_selector(move || format!("handoff-file-{index}"))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("Play {name}, {size}")))
                .aria_selected(keyed)
                .when(keyed && keys_here, |row| {
                    row.border_color(rgb(style::FOCUS)).aria_active_descendant()
                })
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w_0().child(name.to_owned()))
                .child(
                    div()
                        .flex_none()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(size),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_candidate_file(index, window, cx)
                }))
        });
        let rows = rows.collect::<Vec<_>>();
        Some(
            div()
                .w_full()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .on_children_prepainted(self.chrome.panel_rows.record())
                        .id("handoff-files")
                        .debug_selector(|| "handoff-files".into())
                        .role(Role::List)
                        .aria_label("Which video?")
                        .w_full()
                        .min_h_0()
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .track_scroll(&self.chrome.panel_scroll)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(rows),
                )
                .child(self.chrome.list_hint(cx))
                .into_any_element(),
        )
    }

    /// Between one episode and the next: the player's black, saying what
    /// is happening, until the next one opens. Escape stops here instead.
    pub(crate) fn handoff_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.handoff {
            return div().into_any_element();
        }
        // Once its page is open under this card: which episode, and how
        // far finding its source has got.
        let what = self.handoff_title();
        let asks = self.next_asks.is_some();
        let slow = self.opening_wait(cx) >= crate::ui::playback::STUCK;
        let stage = match self
            .discover
            .title
            .as_ref()
            .filter(|_| self.page == crate::ui::home::Page::Title)
        {
            Some(view) => {
                match view.search.as_ref() {
                    // What trying the source has come to.
                    Some(search) if search.adding.is_some() => match search.status.is_empty() {
                        true => "Connecting to its source".to_owned(),
                        false => search.status.trim_end_matches('.').to_owned(),
                    },
                    // Why it is looking, when a saved source gave out.
                    Some(search) if !search.status.is_empty() => {
                        search.status.trim_end_matches('.').to_owned()
                    }
                    Some(_) => "Finding a source".to_owned(),
                    None => "Finding a source".to_owned(),
                }
            }
            None if self.looking().is_some() && slow => "TMDB has not answered yet".to_owned(),
            None if self.holding.is_some() => "Looking it up".to_owned(),
            None => "Looking up the next episode".to_owned(),
        };
        // A question for the viewer is no wait: it is asked here, where
        // they are looking.
        let keys_here = self.player_focus.is_focused(window);
        let files = self.file_choice(window, cx);
        let picking = self.pick_view(keys_here, cx);
        // Also beside the first of them, while more may come.
        let looking_on = picking.is_some()
            && self
                .discover
                .title
                .as_ref()
                .and_then(|view| view.search.as_ref())
                .is_some_and(|search| !search.done);
        let waits = !asks && (looking_on || (files.is_none() && picking.is_none()));
        let stage = match (&picking, files.is_some()) {
            _ if asks => "The episode is over. Go on to the next one?".to_owned(),
            (Some((said, _)), _) => said.clone(),
            (None, true) => "This source holds several videos. Choose the one to play.".to_owned(),
            (None, false) => self.counted(stage, cx),
        };
        let asked_source = picking.is_some();
        let asked = files.or(picking.and_then(|(_, list)| list));
        // Trying sources one after another can take a while: the list of
        // them is another way.
        let listed = self.page == crate::ui::home::Page::Title
            && self
                .discover
                .title
                .as_ref()
                .is_some_and(|view| view.search.is_some())
            && slow;
        let again = self.looking().filter(|_| slow).cloned().map(|hit| {
            style::tabbable(style::button("handoff-again", "Try again", true))
                .debug_selector(|| "handoff-again".into())
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(move |this, _, window, cx| {
                    // Counted from this press.
                    this.ask(window, cx);
                    this.player_focus.focus(window, cx);
                    this.look_up(hit.clone(), true, window, cx);
                }))
        });
        let go_on = asks.then(|| {
            style::tabbable(style::button("next-play", "▶ Play · Enter", true))
                .debug_selector(|| "next-play".into())
                .aria_label("Play the next episode")
                .aria_keyshortcuts("Enter")
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(|this, _, window, cx| this.take_next(window, cx)))
        });
        let way_on = go_on.or(again).or_else(|| {
            if asked_source {
                return Some(
                    style::tabbable(style::button(
                        "handoff-page",
                        "All sources on its page",
                        false,
                    ))
                    .debug_selector(|| "handoff-page".into())
                    .aria_label("All its sources, on its page")
                    .text_sm()
                    .on_click(cx.listener(|this, _, window, cx| {
                        // Stays on its page, at what was found so far.
                        this.hold_here = true;
                        this.end_handoff(window, cx);
                        this.choose_source(window, cx);
                    })),
                );
            }
            listed.then(|| {
                style::tabbable(style::button(
                    "handoff-sources",
                    "Choose a source",
                    asked.is_none(),
                ))
                .debug_selector(|| "handoff-sources".into())
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(|this, _, window, cx| this.pick_here(window, cx)))
            })
        });
        // Stopping is a click away as well as a key.
        let stop = style::tabbable(style::button(
            "handoff-stop",
            if asks { "Back · Esc" } else { "Stop · Esc" },
            false,
        ))
        .aria_label(if asks { "Go back" } else { "Stop opening it" })
        .aria_keyshortcuts("Escape")
        .text_sm()
        .on_click(cx.listener(|this, _, window, cx| this.end_handoff(window, cx)));
        // A question's own answer comes first; nothing is opening to stop.
        let (stop, way_on) = match way_on {
            Some(play) if asks => (play, Some(stop)),
            way_on => (stop, way_on),
        };
        // Play pressed on a title opens as any title does; the next
        // episode is Up next.
        let cold = self.holding.clone();
        let (heading, selector) = match cold {
            Some(_) => ("Opening", "player-opening"),
            None => ("Up next", "player-up-next"),
        };
        let said: SharedString = match &what {
            Some(what) => format!("{heading}: {what}. {stage}").into(),
            None => format!("Opening the next episode. {stage}").into(),
        };
        div()
            .id("player-handoff")
            // With the keys on it a reader follows the list it asks from.
            .role(Role::Group)
            .aria_label(match &what {
                Some(what) => SharedString::from(format!("{heading} {what}")),
                None => heading.into(),
            })
            .track_focus(&self.player_focus)
            .key_context("Player")
            .on_action(cx.listener(|_, _: &crate::ui::home::TabNext, window, cx| {
                window.focus_next(cx);
                cx.notify();
            }))
            .on_action(
                cx.listener(|_, _: &crate::ui::home::TabPrevious, window, cx| {
                    window.focus_prev(cx);
                    cx.notify();
                }),
            )
            .size_full()
            .bg(rgb(0x000000))
            .flex()
            .items_center()
            .justify_center()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if matches!(key, "escape" | "q" | "backspace" | "h") {
                    this.end_handoff(window, cx);
                } else if matches!(key, "enter" | "space" | "n")
                    && this.next_asks.is_some()
                    && this.player_focus.is_focused(window)
                {
                    this.take_next(window, cx);
                } else if this.asking_file()
                    && !event.keystroke.modifiers.modified()
                    && this.player_focus.is_focused(window)
                {
                    // A button with the keys takes Enter and Space itself.
                    let key = if key == "space" { "enter" } else { key };
                    if this.file_key(key, window, cx) {
                        cx.notify();
                    }
                } else if this.asking_source()
                    && !event.keystroke.modifiers.modified()
                    && this.player_focus.is_focused(window)
                {
                    let key = if key == "space" { "enter" } else { key };
                    this.pick_key(key, window, cx);
                }
            }))
            .child(opening_card(
                selector,
                heading,
                what.unwrap_or_else(|| "Opening the next episode".into()),
                stage,
                said,
                waits,
                asked,
                way_on,
                stop,
            ))
            .into_any_element()
    }

    /// The bar, easing in when it is called for and out when it is not.
    fn bar_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.bar_visible(window, cx) {
            self.chrome.bar_was = true;
            self.chrome.bar_leaving = None;
            return Some(motion::fade("bar-in", self.bar(window, cx)).into_any_element());
        }
        if std::mem::take(&mut self.chrome.bar_was) && !cx.reduce_motion() {
            self.chrome.bar_leaving = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(motion::LEAVE).await;
                let _ = this.update(cx, |shell, cx| {
                    shell.chrome.bar_leaving = None;
                    cx.notify();
                });
            }));
        }
        self.chrome.bar_leaving.as_ref()?;
        let picture = style::picture(|| {
            self.bar(window, cx)
                .with_animation(
                    "bar-out",
                    gpui::Animation::new(motion::LEAVE),
                    |bar, gone| bar.opacity((1. - gone).clamp(0., 1.)),
                )
                .into_any_element()
        });
        Some(picture.into_any_element())
    }

    /// A click on the picture: pauses or plays at once, as Space does, or
    /// closes an open panel. A double click is fullscreen: its second click
    /// undoes what the first one did. Waiting to see whether a second comes
    /// would spare a double click that blip, and make every single one late.
    fn picture_clicked(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.click_count() {
            1 => {
                let closing = self.panel.take().is_some();
                self.chrome.click_closed_panel = closing;
                if !closing {
                    self.perform(Action::Pause, window, cx);
                }
                cx.notify();
            }
            2 => {
                if !self.chrome.click_closed_panel {
                    self.perform(Action::Pause, window, cx);
                }
                self.perform(Action::Fullscreen, window, cx);
            }
            _ => {}
        }
    }

    /// Subtitles stand above the bar while it is drawn, and where they were
    /// once it is gone.
    fn clear_subtitles(&mut self, bar: bool, window: &Window) {
        let opening = self.opening();
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let mut tracks = session.state.tracks.iter();
        let shown = tracks.any(|t| t.kind == TrackKind::Subtitle && t.selected);
        let covered = match bar && shown && !opening {
            true => bar_covers(window),
            false => 0,
        };
        if std::mem::replace(&mut session.covered, covered) != covered {
            self.send(Action::Covered(covered));
        }
    }

    /// A control pressed with the mouse does not keep the keys: it would keep
    /// the bar up, and take the next Space.
    fn keys_to_picture(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.control_focused(window, cx) {
            self.player_focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Hears the mouse wherever it is on the page, before what lies there
    /// does, and each press again after it. Goes before everything else on
    /// the page.
    ///
    /// Only the mouse says where the pointer is. Whether an element is hovered
    /// also changes under a pointer at rest: for a key, and for a bar that
    /// fades out.
    fn mouse_watch(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let shell = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = shell.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |s, cx| s.pointer_at(event.position, window, cx));
                    }
                });
                let left = shell.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = left.update(cx, |s, cx| s.pointer_moved(false, cx));
                    }
                });
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    let _ = shell.update(cx, |s, cx| match phase {
                        DispatchPhase::Capture if s.bar_visible(window, cx) => {
                            s.pointer_at(event.position, window, cx)
                        }
                        // It brings back no bar that is gone or fading: the
                        // bar would come between the press and its click.
                        DispatchPhase::Capture => s.pointer_stirred(window, cx),
                        DispatchPhase::Bubble => s.keys_to_picture(window, cx),
                    });
                });
            },
        )
        .size_0()
    }

    /// The panel just closed, while it fades. With reduced motion it is gone
    /// at once.
    fn leaving_panel(&mut self, cx: &mut Context<Self>) -> Option<Panel> {
        if let Some(open) = self.panel {
            self.chrome.panel_was = Some(open);
            self.chrome.panel_leaving = None;
            return None;
        }
        if let Some(was) = self.chrome.panel_was.take()
            && !cx.reduce_motion()
        {
            let gone = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(motion::LEAVE).await;
                let _ = this.update(cx, |shell, cx| {
                    shell.chrome.panel_leaving = None;
                    cx.notify();
                });
            });
            self.chrome.panel_leaving = Some((was, gone));
        }
        self.chrome.panel_leaving.as_ref().map(|(panel, _)| *panel)
    }

    fn panel_content(
        &mut self,
        panel: Panel,
        keyed: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match panel {
            Panel::Details => self.details_panel(cx).into_any_element(),
            Panel::Audio => self
                .tracks_panel(TrackKind::Audio, keyed, cx)
                .into_any_element(),
            Panel::Sources => self.sources_panel(keyed, cx).into_any_element(),
            Panel::Subtitles => self
                .tracks_panel(TrackKind::Subtitle, keyed, cx)
                .into_any_element(),
        }
    }

    /// The way on when the source being played sends nothing: another one
    /// the library has, or a search for one. None for a file with neither.
    fn source_button(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        // They are listed beside it already.
        if self.panel == Some(Panel::Sources) {
            return None;
        }
        let session = self.session.as_ref()?;
        let saved = session.switcher.sources.iter().any(|s| !s.current);
        // Another source can be found for a title the catalog knows.
        let open = self.card(session.card).and_then(|card| card.open);
        if !saved && open.is_none() {
            return None;
        }
        let name = match saved {
            true => "Try another source",
            false => "Find another source",
        };
        Some(
            style::tabbable(style::button("stall-source", name, true))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .when(saved, |button| button.aria_keyshortcuts("O"))
                .on_click(cx.listener(move |this, _, window, cx| match open.clone() {
                    Some(open) if !saved => this.find_in_player(open, window, cx),
                    _ => this.toggle_panel(Panel::Sources, window, cx),
                })),
        )
    }

    /// What the picture waits for, and whether it stands in the middle: a
    /// switch while the source before it still plays is said at the top.
    fn waiting_view(&mut self, cx: &mut Context<Self>) -> Option<(bool, AnyElement)> {
        if let Some(line) = self.switching() {
            // The Sources panel says the same.
            let playing = self
                .session
                .as_ref()
                .is_some_and(|s| s.state.time.is_some() && !s.state.starving);
            if playing && self.panel == Some(Panel::Sources) {
                return None;
            }
            return Some((
                !playing,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(waiting_pill("player-switching", line))
                    .children(self.switch_cancel(cx))
                    .into_any_element(),
            ));
        }
        let line = self.buffering()?;
        Some((true, self.buffering_view(line, cx)))
    }

    /// Mid-play, waiting for data: a ring over the middle of the picture,
    /// with who sends and how fast, until playback goes on. A wait that
    /// lasts becomes a card with the ways out of it.
    fn buffering_view(&mut self, line: String, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.as_ref().expect("a session");
        if !session.stuck() {
            return waiting_pill("player-buffering", line.into()).into_any_element();
        }
        let sent = session.state.summary.clone();
        let hint = if self.panel == Some(Panel::Sources) {
            "It goes on by itself if data comes, or choose another source here."
        } else if self.source_button(cx).is_some() {
            "It goes on by itself if data comes. Another source of the same cut picks up at this \
             moment."
        } else {
            "It goes on by itself if data comes."
        };
        let actions = div()
            .mt_1()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap_2()
            .children(self.source_button(cx))
            .child(
                style::tabbable(style::button("stall-stop", "Stop", false))
                    .text_sm()
                    .aria_label("Stop playback")
                    .aria_keyshortcuts("Q")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.perform(Action::Quit, window, cx)),
                    ),
            );
        motion::fade(
            "stall-in",
            div()
                .id("player-stalled")
                .debug_selector(|| "player-stalled".into())
                .role(Role::Alert)
                .aria_label(SharedString::from(format!(
                    "This source has stopped sending. {sent}. {hint}"
                )))
                // Narrower beside a wide panel, never past the window.
                .w_full()
                .max_w(px(480.))
                .px_8()
                .py_6()
                .rounded_xl()
                .bg(rgba(0x100f1cf0))
                .occlude()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(motion::spinner("stall-ring", 28., 0xffffff))
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_center()
                        .child("This source has stopped sending"),
                )
                .when(!sent.is_empty(), |card| {
                    card.child(div().text_center().child(sent))
                })
                .child(div().text_center().text_color(rgb(MUTED)).child(hint))
                .child(actions),
        )
        .into_any_element()
    }

    pub fn player(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Another title was chosen: its card is up while this one stops.
        let Some(session) = self.session.as_ref().filter(|_| self.play_after.is_none()) else {
            return self.handoff_view(window, cx);
        };
        let title = session.title.clone();
        let video = match &self.video {
            Ok(host) => host.element(),
            Err(error) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(style::WARNING))
                .child(error.clone())
                .into_any_element(),
        };
        // Windows tells of a pointer gone to another screen in this way only.
        let over = window.is_window_hovered();
        if std::mem::replace(&mut self.chrome.over_window, over)
            && !over
            && self.chrome.pointer_left()
        {
            self.bar_until = None;
        }
        let bar = self.bar_layer(window, cx);
        self.clear_subtitles(bar.is_some(), window);
        // However it became fullscreen or came back to this page, and again
        // after each spell: the pointer never stays because one was missed.
        if window.is_fullscreen() && self.chrome.cursor_task.is_none() {
            self.arm_cursor_timer(window, cx);
        }
        let zone = bar_zone(window);
        // While it opens, a panel that would reach the card in the middle
        // stands under the card's Stop instead.
        let opening = self.opening();
        let middle = window.viewport_size().width / 2. - px(CARD_WIDTH / 2. - 12.);
        let under = |panel: Panel| opening && px(panel.width() + 12.) > middle;
        let gone = self.chrome.panel_leaving.as_ref().map(|(panel, _)| *panel);
        let more_below = more_below(&self.chrome.panel_scroll);
        let stage = self.opening_stage(cx);
        let panel_width = self.panel.map(Panel::width);
        // The ring in a panel is the keys' place: gone while a control
        // outside it has them.
        let keyed = self
            .panel_at()
            .filter(|_| self.player_focus.is_focused(window));
        let shown = self.panel;
        let panel = shown.map(|panel| self.panel_content(panel, keyed, cx));
        let leaving = self
            .leaving_panel(cx)
            .map(|panel| style::picture(|| self.panel_content(panel, None, cx)));
        div()
            .id("player")
            .key_context("Player")
            // Tab brings the bar back if it had gone, at its first control
            // (Shift+Tab at its last), then goes through it.
            .on_action(
                cx.listener(|this, _: &crate::ui::home::TabNext, window, cx| {
                    // While it opens there is no bar: Stop, then what else
                    // the card offers.
                    if this.opening() || this.bar_visible(window, cx) {
                        window.focus_next(cx);
                    } else {
                        this.bar_ends.0.focus(window, cx);
                    }
                    this.activity(window, cx);
                    cx.notify();
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::ui::home::TabPrevious, window, cx| {
                    if this.opening() || this.bar_visible(window, cx) {
                        window.focus_prev(cx);
                    } else {
                        this.bar_ends.1.focus(window, cx);
                    }
                    this.activity(window, cx);
                    cx.notify();
                }),
            )
            .role(Role::Region)
            // Says what the picture is doing, as the bar's button does.
            .aria_label(SharedString::from(if self.opening() {
                format!("Opening {title}")
            } else if self.session.as_ref().is_some_and(|s| s.state.paused) {
                format!("Paused: {title}")
            } else {
                format!("Playing {title}")
            }))
            .track_focus(&self.player_focus)
            .size_full()
            .relative()
            .text_sm()
            .on_key_down(
                cx.listener(|this, event: &KeyDownEvent, window, cx| this.key(event, window, cx)),
            )
            .child(self.mouse_watch(cx))
            // The video fills the page whatever floats over it.
            .child(
                div()
                    .id("video")
                    .role(Role::Video)
                    .aria_label(SharedString::from(format!("Video: {title}")))
                    .absolute()
                    .inset_0()
                    .child(video)
                    // A closed panel fades where it was, under what takes
                    // the mouse: a click there is on the picture already.
                    .children(leaving.map(|panel| {
                        panel_place(zone, gone.is_some_and(under)).child(
                            div()
                                .debug_selector(|| "panel-leaving".into())
                                .max_h_full()
                                .max_w_full()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .rounded_lg()
                                .overflow_hidden()
                                .border_1()
                                .border_color(rgba(0xffffff1f))
                                .child(panel)
                                .with_animation(
                                    "panel-out",
                                    gpui::Animation::new(motion::LEAVE),
                                    |panel, gone| panel.opacity((1. - gone).clamp(0., 1.)),
                                ),
                        )
                    }))
                    // Takes the mouse over the video. On macOS a native
                    // view would otherwise receive it, and blocking it also
                    // hides it from the elements behind, so the handlers
                    // live here.
                    .child(
                        div()
                            .id("video-input")
                            .debug_selector(|| "video-input".into())
                            .absolute()
                            .inset_0()
                            .occlude()
                            .on_click(cx.listener(Self::picture_clicked)),
                    ),
            )
            // The bottom of the page: the pointer here shows the bar.
            .child(
                div()
                    .id("bar-zone")
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(zone)
                    .flex()
                    .flex_col()
                    .justify_end()
                    .occlude()
                    // What the bar's own controls do not take is the
                    // picture's.
                    .on_click(cx.listener(Self::picture_clicked))
                    .children(bar)
                    // A bar on its way out takes nothing: a click where a
                    // control was is on the picture.
                    .when(self.chrome.bar_leaving.is_some(), |zone| {
                        zone.child(
                            div()
                                .id("bar-gone")
                                .debug_selector(|| "bar-gone".into())
                                .absolute()
                                .inset_0()
                                .occlude()
                                .on_click(cx.listener(|this, event, window, cx| {
                                    cx.stop_propagation();
                                    this.picture_clicked(event, window, cx)
                                })),
                        )
                    }),
            )
            // Mid-play, waiting for data: said over the picture, with who
            // sends and how fast, until playback goes on.
            //
            // A source taking over says so instead: that is the way on.
            .children(self.waiting_view(cx).map(|(low, view)| {
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    // Beside an open panel, never under it.
                    .right(match panel_width {
                        Some(width) => px(width + 12.),
                        None => px(0.),
                    })
                    .bottom(zone)
                    .flex()
                    .justify_center()
                    .map(|layer| match low {
                        true => layer.items_center(),
                        false => layer.items_start().pt_6(),
                    })
                    .px_6()
                    .child(view)
            }))
            // The answer to B stands where that of a switch does.
            .children(
                self.switch_came_view(cx)
                    .or_else(|| self.bars_view())
                    .map(|view| {
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right(px(panel_width.map_or(0., |width| width + 12.)))
                            .flex()
                            .justify_center()
                            .pt_6()
                            .px_6()
                            .child(view)
                    }),
            )
            // In the middle of the picture, where the first frame will be,
            // until it plays.
            .when(self.opening(), |page| {
                let said = format!("Opening {title}. {stage}");
                page.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .bottom_0()
                        .right_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        // Where the card before it had Stop: one place to
                        // give up through the whole opening. A panel opens
                        // under it, as the sources do on that card.
                        .child(opening_card(
                            "player-opening",
                            "Opening",
                            title.to_string(),
                            stage,
                            said.into(),
                            true,
                            None,
                            // A source that has sent nothing for this long
                            // may never: there is another way on.
                            (self.opening_wait(cx) >= crate::ui::playback::STUCK)
                                .then(|| self.source_button(cx))
                                .flatten(),
                            style::tabbable(style::button("opening-stop", "Stop · Esc", false))
                                .aria_label("Stop opening it")
                                .aria_keyshortcuts("Escape")
                                .text_sm()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.perform(Action::Quit, window, cx)
                                })),
                        )),
                )
            })
            // Skip intro and, over the end credits, the next episode: at the
            // left, clear of the panels, so they stay where they are when
            // one opens.
            .children(self.intro_view(window, cx).into_iter().map(|button| {
                div()
                    .absolute()
                    .bottom(zone + px(12.))
                    .left(px(24.))
                    .child(button)
            }))
            .children(self.credits_view(window, cx).map(|card| {
                div()
                    .absolute()
                    .right(px(24.))
                    .bottom(zone + px(12.))
                    .left(px(24.))
                    .flex()
                    .justify_start()
                    .child(card)
            }))
            .children(panel.map(|panel| {
                // As tall as what it holds, above the bar: a short panel
                // leaves the picture in sight, a long one scrolls.
                panel_place(zone, shown.is_some_and(under)).child(motion::appear(
                    // Each its own, so changing from one to another eases.
                    match shown {
                        Some(Panel::Audio) => "audio-in",
                        Some(Panel::Subtitles) => "subtitles-in",
                        Some(Panel::Sources) => "sources-in",
                        _ => "details-in",
                    },
                    div()
                        .id("panel-layer")
                        .debug_selector(|| "panel-layer".into())
                        .max_h_full()
                        .max_w_full()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .rounded_lg()
                        .overflow_hidden()
                        .border_1()
                        .border_color(rgba(0xffffff1f))
                        .occlude()
                        .child(panel)
                        .child(drawn_as(&self.chrome.panel_scroll, more_below, cx))
                        // More below than fits: said on a line of its own,
                        // so a cut-off panel never looks like all of it and
                        // nothing in it is covered.
                        .when(more_below, |layer| {
                            layer.child(
                                div()
                                    .id("panel-more")
                                    .debug_selector(|| "panel-more".into())
                                    .flex_none()
                                    .py(px(5.))
                                    .flex()
                                    .justify_center()
                                    .bg(rgba(style::PANEL_GLASS))
                                    .rounded_b_lg()
                                    .border_t_1()
                                    .border_color(rgba(0xffffff1f))
                                    .text_xs()
                                    .text_color(rgb(0xcfcde6))
                                    .child("Scroll for more ↓"),
                            )
                        }),
                ))
            }))
            .into_any_element()
    }
}

const CARD_WIDTH: f32 = 560.;
/// The share of the opening screen that is left under Stop.
const UNDER_STOP: f32 = 0.41;

/// Where a panel stands: at the right, above the bar, or under the Stop of
/// an opening, which keeps its place in the middle.
fn panel_place(zone: Pixels, under_stop: bool) -> gpui::Div {
    let place = div().absolute().flex().flex_col();
    if under_stop {
        return place
            .top(gpui::relative(1. - UNDER_STOP))
            // The bar itself is lower than the zone that shows it, and
            // there is little room here.
            .bottom(zone * 0.75 + px(4.))
            .left_0()
            .right_0()
            .items_center();
    }
    place
        .top_3()
        .left_3()
        .right_3()
        .bottom(zone + px(4.))
        .justify_end()
        .items_end()
}

/// A ring and a line over the picture, while it waits.
pub(crate) fn waiting_pill(selector: &'static str, line: SharedString) -> impl IntoElement {
    motion::fade(
        selector,
        motion::waiting("buffering-ring", line.clone(), 0xffffff)
            .id(selector)
            .debug_selector(move || selector.into())
            .role(Role::Status)
            .aria_label(line)
            .px_5()
            .py_3()
            .rounded_xl()
            .bg(rgba(0x100f1cd9)),
    )
}

/// What opens, how far it has got and a way out, in the middle of the
/// window. The lookup before the player and the player's own opening share
/// it, so nothing moves when one becomes the other: Stop has one place, near
/// the middle, what is said stands on it and what joins hangs under it.
#[allow(clippy::too_many_arguments)]
fn opening_card(
    selector: &'static str,
    heading: &'static str,
    what: String,
    stage: String,
    said: SharedString,
    // The ring turns while something is waited for, and not over a question.
    waits: bool,
    asked: Option<AnyElement>,
    way_on: Option<gpui::Stateful<gpui::Div>>,
    stop: gpui::Stateful<gpui::Div>,
) -> impl IntoElement {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .role(Role::Status)
        .aria_label(said)
        .w(px(CARD_WIDTH))
        .max_w_full()
        .h_full()
        .px_8()
        .py_6()
        .flex()
        .flex_col()
        .items_center()
        .gap_4()
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .justify_end()
                .items_center()
                .gap_4()
                .when(waits, |card| {
                    card.child(motion::spinner("opening-ring", 36., 0xffffff))
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(div().text_sm().text_color(rgb(MUTED)).child(heading))
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_center()
                                .child(what),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(rgb(MUTED))
                        .child(stage),
                ),
        )
        .child(stop)
        .child(
            div()
                .flex_none()
                .h(gpui::relative(UNDER_STOP))
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap_4()
                .children(asked)
                .children(way_on),
        )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_saved_title_splits_into_series_and_episode() {
        assert_eq!(
            super::episode_in("Bosch S04E01 · Ask the Dust"),
            Some(("Bosch", "S4 E1 · Ask the Dust".to_owned()))
        );
        assert_eq!(
            super::episode_in("The Flash S07E12"),
            Some(("The Flash", "S7 E12".to_owned()))
        );
        // A film, and a film whose name only looks like an episode.
        assert_eq!(super::episode_in("Sprite Fright"), None);
        assert_eq!(super::episode_in("Se7en SE"), None);
    }
}
