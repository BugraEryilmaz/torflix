//! The look every page shares: surface colours, the standard button, status
//! pills and how sizes are written.

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, FontWeight, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Role, SharedString, Stateful, Window, canvas, div, prelude::*, px, rgb, rgba,
};

use crate::ui::home::button_style;
use crate::ui::icons::{Icon, icon};

/// A control Tab reaches and Enter or Space presses, ringed while it has
/// the keys. For pages whose own keys leave Enter and Space to their
/// controls.
pub fn tabbable<E: InteractiveElement + Styled>(element: E) -> E {
    if only_a_picture() {
        return element;
    }
    element
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(FOCUS)))
}

thread_local! {
    static PICTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What is being built now is a [`Picture`]: its controls take no Tab.
pub fn only_a_picture() -> bool {
    PICTURE.get()
}

/// What `build` makes, only to be looked at: something on its way out, whose
/// controls Tab passes over and a screen reader never hears of. The caller
/// covers it from the pointer.
pub fn picture(build: impl FnOnce() -> AnyElement) -> Picture {
    let before = PICTURE.replace(true);
    let element = build();
    PICTURE.set(before);
    Picture(element)
}

pub struct Picture(AnyElement);

impl Element for Picture {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("picture".into())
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
        let before = PICTURE.replace(true);
        let layout = self.0.request_layout(window, cx);
        PICTURE.set(before);
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.prepaint(window, cx);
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
        self.0.paint(window, cx);
    }

    fn a11y_role(&self) -> Option<Role> {
        Some(Role::GenericContainer)
    }

    // Readers leave out a hidden node and all under it.
    fn write_a11y_info(&self, node: &mut gpui::accesskit::Node) {
        node.set_hidden();
    }
}

/// A choice among others: chosen ones are outlined in the accent on a
/// dark tint, so they never pass for the page's main action, which is
/// filled with it, nor for the keyboard's white ring.
pub fn chip_style(on: bool) -> gpui::Div {
    div()
        .rounded_md()
        .px_3()
        .py_2()
        .cursor_pointer()
        .border_1()
        .bg(rgb(if on { CHOSEN } else { RAISED }))
        .text_color(rgb(if on { CHOSEN_TEXT } else { 0xf4f3ff }))
        .border_color(rgb(if on {
            crate::ui::card::ACCENT
        } else {
            crate::ui::card::SURFACE
        }))
        .hover(move |s| s.bg(rgb(if on { CHOSEN_HOVER } else { HOVER })))
}

/// A chosen value's fill, text and fill under the pointer.
pub const CHOSEN: u32 = 0x3a2320;
pub const CHOSEN_TEXT: u32 = 0xffb497;
pub const CHOSEN_HOVER: u32 = 0x4a2c26;

/// [`button_style`], reachable with Tab.
pub fn tab_button_style(active: bool) -> gpui::Div {
    tabbable(button_style(active))
}

/// [`button`], reachable with Tab.
pub fn tab_button(id: impl Into<ElementId>, text: &str, primary: bool) -> Stateful<gpui::Div> {
    tabbable(button(id, text, primary))
}

/// The page behind everything.
pub const BG: u32 = 0x100f1c;
/// Buttons, chips and selected tabs.
pub const RAISED: u32 = 0x282837;
pub const HOVER: u32 = 0x37364d;
pub const PRESSED: u32 = 0x1f1e2c;
/// The primary button under the pointer, and pressed.
pub const ACCENT_HOVER: u32 = 0xff7a4d;
pub const ACCENT_PRESSED: u32 = 0xd94f22;
/// Sections of a page.
pub const PANEL: u32 = 0x16152a;
/// Rows and cards on the page.
pub const ROW: u32 = 0x1b1a2a;
pub const ROW_HOVER: u32 = 0x262539;
/// The row chosen with the keyboard, and its ring while the page has focus.
pub const SELECTED: u32 = 0x2f2d4a;
pub const FOCUS: u32 = 0xf6f5ff;
/// Text that is read after everything else: dates, counts, file names.
pub const FAINT: u32 = 0x8a88a6;
/// Status lines that need attention.
pub const WARNING: u32 = 0xff956b;
pub const GOOD: u32 = 0x7ee2a8;
/// Not wrong, but worth a look: slow, uncertain, waiting on the viewer.
pub const CAUTION: u32 = 0xffc46b;
/// Tracks behind progress bars.
pub const TRACK: u32 = 0x2c2b3d;
/// Panels over the video: dark and slightly see-through.
pub const PANEL_GLASS: u32 = 0x14131feb;
/// Menus over other content.
pub const OVERLAY: u32 = 0x16152a;

/// A labelled button. `primary` is the page's main action. With no `text`
/// the caller draws its face (an icon, or an icon and a word) and names it.
pub fn button(id: impl Into<ElementId>, text: &str, primary: bool) -> Stateful<gpui::Div> {
    let id = id.into();
    let name = id.to_string();
    button_style(primary)
        .debug_selector(move || name)
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(text.to_owned()))
        .active(move |s| s.bg(rgb(if primary { ACCENT_PRESSED } else { PRESSED })))
        .when(!text.is_empty(), |button| button.child(text.to_owned()))
}

/// A button with no surface until the pointer is on it: for actions that
/// stay out of the way of the page's main one. With no `text` the caller
/// draws its face.
pub fn quiet(id: impl Into<ElementId>, text: &str) -> Stateful<gpui::Div> {
    // Reached with Tab like any button, ringed while it has the keys.
    tabbable(div().id(id))
        .role(Role::Button)
        .aria_label(SharedString::from(text.to_owned()))
        .border_1()
        .border_color(gpui::transparent_black())
        .rounded_md()
        .px_3()
        .py_2()
        .cursor_pointer()
        .text_color(rgb(crate::ui::card::MUTED))
        .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(0xffffff)))
        .active(|s| s.bg(rgb(PRESSED)))
        .when(!text.is_empty(), |button| button.child(text.to_owned()))
}

/// An icon and the word beside it, on one line.
pub fn labelled(mark: Icon, text: &str, color: u32) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .child(icon(mark, 16., color))
        .child(text.to_owned())
}

/// A quiet on/off button: Following, Favorite. `name` is what it is called
/// either way; `shown` is what it reads now, beside its `mark`. It stays
/// quiet when on: the accent is for the one thing to press, Play.
pub fn toggle(
    id: &'static str,
    name: &str,
    mark: Icon,
    shown: &str,
    on: bool,
) -> Stateful<gpui::Div> {
    tabbable(div().id(id))
        .debug_selector(move || id.to_owned())
        .role(Role::CheckBox)
        .aria_label(SharedString::from(name.to_owned()))
        .aria_toggled(if on {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .rounded_md()
        .px_3()
        .py_2()
        .cursor_pointer()
        .bg(rgb(RAISED))
        .border_1()
        .border_color(rgb(if on {
            0x4a4868
        } else {
            crate::ui::card::SURFACE
        }))
        .text_color(rgb(0xf4f3ff))
        .hover(|s| s.bg(rgb(HOVER)))
        .active(|s| s.bg(rgb(PRESSED)))
        .child(labelled(mark, shown, 0xf4f3ff))
}

/// A button that cannot act right now: flat, dim, no hover, and it says
/// why to assistive technology.
pub fn unavailable(id: impl Into<ElementId>, text: &str, why: &'static str) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(text.to_owned()))
        .aria_description(why)
        .rounded_md()
        .px_3()
        .py_2()
        .cursor_default()
        .bg(rgb(PRESSED))
        .text_color(rgb(DISABLED_TEXT))
        .border_1()
        .border_color(rgb(PRESSED))
        .child(text.to_owned())
}

/// [`unavailable`] because what it starts is under way: a ring turns before
/// its words.
pub fn busy(id: &'static str, text: &str, why: &'static str) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(text.to_owned()))
        .aria_description(why)
        .rounded_md()
        .px_3()
        .py_2()
        .cursor_default()
        .bg(rgb(RAISED))
        .text_color(rgb(0xcfcde6))
        .border_1()
        .border_color(rgb(RAISED))
        .flex()
        .items_center()
        .gap_2()
        .child(crate::ui::motion::spinner(
            SharedString::from(format!("{id}-ring")),
            14.,
            0xffffff,
        ))
        .child(text.to_owned())
}

/// Text on a control that cannot act right now.
pub const DISABLED_TEXT: u32 = 0x6d6b85;

/// What a status says at a glance, before its words are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    /// It plays now.
    Good,
    /// New, or under way.
    Accent,
    /// It needs the viewer, or it is not working.
    Caution,
    /// A plain fact: a date, a count.
    Quiet,
}

impl Tone {
    pub fn color(self) -> u32 {
        match self {
            Self::Good => GOOD,
            Self::Accent => crate::ui::card::ACCENT,
            Self::Caution => CAUTION,
            Self::Quiet => 0xd2d1e4,
        }
    }
}

/// A filled status pill on a page surface: Ready to play, Airs Friday.
pub fn pill(text: impl Into<SharedString>, tone: Tone) -> gpui::Div {
    let color = tone.color();
    div()
        .flex_none()
        .px(px(10.))
        .py(px(2.))
        .rounded_full()
        .bg(rgba((color << 8) | 0x26))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(color))
        .child(text.into())
}

/// A status pill for what is under way: a ring turns before its words.
pub fn pill_busy(id: impl Into<ElementId>, text: impl Into<SharedString>, tone: Tone) -> gpui::Div {
    pill("", tone).child(
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(crate::ui::motion::spinner(id, 11., tone.color()))
            .child(text.into()),
    )
}

/// A status pill over artwork, where a tint alone would not read.
pub fn pill_over(text: impl Into<SharedString>, tone: Tone) -> gpui::Div {
    div()
        .flex_none()
        .px_2()
        .py(px(2.))
        .rounded_full()
        .bg(rgba(0x100f1ce0))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(tone.color()))
        .child(text.into())
}

/// A progress bar: `fraction` of a rounded track.
pub fn progress(fraction: f32, color: u32) -> gpui::Div {
    div()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .bg(rgb(TRACK))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(gpui::relative(fraction.clamp(0., 1.)))
                .bg(rgb(color)),
        )
}

/// [`progress`] of `name`, which assistive technology reads as a percentage.
pub fn progress_said(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    fraction: f32,
    color: u32,
) -> Stateful<gpui::Div> {
    let percent = (fraction.clamp(0., 1.) * 100.).floor();
    progress(fraction, color)
        .id(id)
        .role(Role::ProgressIndicator)
        .aria_label(name.into())
        .aria_value(SharedString::from(format!("{percent}%")))
        .aria_numeric_value(f64::from(percent))
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
}

/// A size: "1.4 GB", "350 MB". Every size and rate the app shows is
/// decimal, a GB being a thousand MB, as drives and release pages count
/// them, so the same amount reads the same wherever it is shown.
pub fn size(bytes: u64) -> String {
    let b = bytes as f64;
    // What would round to "1000 MB" is a GB.
    if b >= 999.5e6 {
        format!("{:.1} GB", b / 1e9)
    } else {
        format!("{:.0} MB", b / 1e6)
    }
}

/// A transfer rate, from bits per second: "2.4 MB/s", "350 kB/s".
pub fn rate(bits_per_second: u64) -> String {
    let bytes = bits_per_second as f64 / 8.;
    if bytes >= 999_500. {
        format!("{:.1} MB/s", bytes / 1e6)
    } else {
        format!("{:.0} kB/s", bytes / 1e3)
    }
}

/// How long what is left takes at this rate, in bits a second, when that
/// is worth saying: "about 8 min left", "under a minute left". Nothing for
/// a trickle, or for an estimate of a day or more.
pub fn left(bytes: u64, bits_per_second: u64) -> Option<String> {
    if bits_per_second < 8_000 {
        return None;
    }
    let seconds = bytes as f64 * 8. / bits_per_second as f64;
    if seconds >= 86_400. {
        return None;
    }
    let time = duration(seconds);
    Some(if time.starts_with("under") {
        format!("{time} left")
    } else {
        format!("about {time} left")
    })
}

/// A playing time: "1 h 12 min", "8 min", "under a minute".
pub fn duration(seconds: f64) -> String {
    let minutes = (seconds / 60.).round() as u64;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "under a minute".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// Where keyed elements were last laid out.
pub type Laid = std::rc::Rc<std::cell::RefCell<std::collections::HashMap<u64, Bounds<Pixels>>>>;

/// An invisible child that records its parent's bounds under `key`.
pub fn record(laid: &Laid, key: u64) -> impl IntoElement + use<> {
    let laid = laid.clone();
    canvas(
        move |bounds, _, _| {
            laid.borrow_mut().insert(key, bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// A control's name and key, shown when the pointer rests on it: what an
/// icon alone does not say.
pub struct Tip(SharedString);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "tip".into())
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(ROW_HOVER))
            .text_xs()
            .text_color(rgb(0xffffff))
            .child(self.0.clone())
    }
}

/// What `.tooltip` takes to show `text` as a [`Tip`].
pub fn tip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_hidden_from_readers() {
        let picture = picture(|| {
            assert!(only_a_picture());
            div().into_any_element()
        });
        assert!(!only_a_picture());
        let mut node = gpui::accesskit::Node::new(picture.a11y_role().expect("a role"));
        picture.write_a11y_info(&mut node);
        assert!(node.is_hidden());
    }

    #[test]
    fn sizes_and_times_read_like_a_file_manager() {
        assert_eq!(size(350_000_000), "350 MB");
        assert_eq!(size(1_500_000_000), "1.5 GB");
        assert_eq!(size(0), "0 MB");
        // Decimal, as the indexers that list a release count it.
        assert_eq!(size(8_446_000_000), "8.4 GB");
        assert_eq!(size(999_700_000), "1.0 GB");
        assert_eq!(rate(20_000_000), "2.5 MB/s");
        assert_eq!(rate(2_400_000), "300 kB/s");
        assert_eq!(left(126_000_000, 2_000_000).unwrap(), "about 8 min left");
        assert_eq!(left(1_000_000, 80_000_000).unwrap(), "under a minute left");
        assert_eq!(
            left(5_000_000_000, 16_000),
            None,
            "days away is no estimate"
        );
        assert_eq!(left(1, 0), None);
        assert_eq!(duration(20.), "under a minute");
        assert_eq!(duration(8. * 60.), "8 min");
        assert_eq!(duration(3600.), "1 h");
        assert_eq!(duration(72. * 60.), "1 h 12 min");
    }
}
