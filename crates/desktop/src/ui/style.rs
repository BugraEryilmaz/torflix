//! The look every page shares: surface colours and the standard button.

use gpui::{Bounds, ElementId, Pixels, Role, SharedString, Stateful, canvas, div, prelude::*, rgb};

use crate::ui::home::button_style;

/// Buttons, chips and selected tabs.
pub const RAISED: u32 = 0x282837;
pub const HOVER: u32 = 0x37364d;
pub const PRESSED: u32 = 0x1f1e2c;
/// The primary button under the pointer, and pressed.
pub const ACCENT_HOVER: u32 = 0xff7a4d;
pub const ACCENT_PRESSED: u32 = 0xd94f22;
/// Rows and cards on the page.
pub const ROW: u32 = 0x1b1a2a;
pub const ROW_HOVER: u32 = 0x262539;
/// Status lines that need attention.
pub const WARNING: u32 = 0xff956b;
pub const GOOD: u32 = 0x7ee2a8;
/// Panels over the video: dark and slightly see-through.
pub const PANEL_GLASS: u32 = 0x14131feb;
/// Menus over other content.
pub const OVERLAY: u32 = 0x16152a;

/// A labelled button. `primary` is the page's main action.
pub fn button(id: impl Into<ElementId>, text: &str, primary: bool) -> Stateful<gpui::Div> {
    button_style(primary)
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(text.to_owned()))
        .active(move |s| s.bg(rgb(if primary { ACCENT_PRESSED } else { PRESSED })))
        .child(text.to_owned())
}

/// A small rounded label: Watched, Next, In library.
pub fn badge(text: impl Into<SharedString>, color: u32) -> gpui::Div {
    div()
        .flex_none()
        .px_2()
        .rounded_full()
        .border_1()
        .border_color(rgb(color))
        .text_xs()
        .text_color(rgb(color))
        .child(text.into())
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
