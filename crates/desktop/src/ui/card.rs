//! The reusable poster card used by every shelf.

use gpui::{
    App, Bounds, ClickEvent, ElementId, FontWeight, MouseButton, MouseDownEvent, ObjectFit, Pixels,
    Role, SharedString, Window, div, img, prelude::*, px, rgb,
};

use crate::ui::library::Work;
use crate::ui::poster::Poster;

pub const CARD_WIDTH: f32 = 168.;
pub const POSTER_HEIGHT: f32 = 252.;
pub const GAP: f32 = 16.;

/// How wide a card on a shelf is. Larger text makes it wider by half as
/// much, so the names and labels on it still fit and a row still holds
/// several.
pub fn card_width(rem: Pixels) -> f32 {
    let text = f32::from(rem) / 16.;
    (CARD_WIDTH * (1. + (text - 1.).max(0.) / 2.)).round()
}

fn poster_height(width: f32) -> f32 {
    (width * POSTER_HEIGHT / CARD_WIDTH).round()
}

/// The poster and, growing with the text size, the two lines under it, or
/// three where a card says how much of its series is left.
pub fn card_height(width: f32, rem: Pixels, left_of_series: bool) -> Pixels {
    let lines = if left_of_series { 76. } else { 54. };
    px(poster_height(width)) + rem * (lines / 16.)
}

/// A grid of cards in a row `room` wide: how many fit, and how wide each is
/// so that they fill the row to its end. A card is never narrower than on a
/// shelf, and a lone one in a narrow window does not grow out of proportion.
pub fn fill(room: f32, rem: Pixels) -> (usize, f32) {
    let least = card_width(rem);
    let per_row = (((room + GAP) / (least + GAP)).floor() as usize).max(1);
    let width = ((room - GAP * (per_row as f32 - 1.)) / per_row as f32).floor();
    (per_row, width.clamp(least, least * 1.35))
}

/// The size a poster is decoded at for a card `width` wide at `scale`. It
/// moves in steps, so resizing the window does not decode every poster
/// again at each pixel.
pub fn poster_size(width: f32, scale: f32) -> (u32, u32) {
    const STEP: f32 = 24.;
    let wide = ((width * scale / STEP).ceil() * STEP) as u32;
    (wide, wide * 3 / 2)
}

pub const ACCENT: u32 = 0xff602d;
pub const MUTED: u32 = 0xb2b1c6;
pub const SURFACE: u32 = 0x1d1c2b;

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type MenuHandler = std::rc::Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct PosterCard {
    id: ElementId,
    work: Work,
    poster: Poster,
    selected: bool,
    /// The selected card of the focused shelf gets the strong ring.
    focused: bool,
    position: usize,
    count: usize,
    on_click: Option<Handler>,
    on_menu: Option<MenuHandler>,
    /// Extra children over the card, such as a bounds recorder.
    extra: Vec<gpui::AnyElement>,
    /// Its width in a grid that fills its row. A shelf's card keeps
    /// [`CARD_WIDTH`].
    width: f32,
    /// What a click does: play (a ▶ shows over the poster under the
    /// pointer or the selection), or open the title's page.
    plays: bool,
}

impl PosterCard {
    pub fn new(id: impl Into<ElementId>, work: Work, poster: Poster) -> Self {
        Self {
            id: id.into(),
            work,
            poster,
            selected: false,
            focused: false,
            position: 0,
            count: 0,
            on_click: None,
            on_menu: None,
            extra: Vec::new(),
            width: CARD_WIDTH,
            plays: false,
        }
    }

    /// A click plays it rather than opening its page.
    pub fn plays(mut self, plays: bool) -> Self {
        self.plays = plays;
        self
    }

    /// As wide as this, with its poster in proportion.
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// The card's menu: a right click, or the dots on it under the pointer
    /// and while the keys are on it.
    pub fn on_menu(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_menu = Some(std::rc::Rc::new(handler));
        self
    }

    pub fn extra(mut self, child: impl IntoElement) -> Self {
        self.extra.push(child.into_any_element());
        self
    }

    pub fn selected(mut self, selected: bool, focused: bool) -> Self {
        self.selected = selected;
        self.focused = focused;
        self
    }

    /// Zero-based position among `count` cards in the shelf.
    pub fn position(mut self, position: usize, count: usize) -> Self {
        self.position = position;
        self.count = count;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

/// As many whole words of `text` as fit in `width`, then an ellipsis: a
/// line under a poster never ends in the middle of a word. One word wider
/// than the card is left to the element's own ellipsis.
pub fn fit(
    text: SharedString,
    size: Pixels,
    weight: FontWeight,
    width: Pixels,
    window: &Window,
) -> SharedString {
    let mut style = window.text_style();
    style.font_weight = weight;
    let wide = |text: &str| {
        let run = style.to_run(text.len());
        window
            .text_system()
            .shape_line(SharedString::from(text.to_owned()), size, &[run], None)
            .width
    };
    if text.contains('\n') || wide(&text) <= width {
        return text;
    }
    let mut end = text.len();
    while let Some(cut) = text[..end].rfind(char::is_whitespace) {
        let kept =
            text[..cut].trim_end_matches(|c: char| c.is_whitespace() || ",:;·-–—(".contains(c));
        if kept.is_empty() {
            break;
        }
        let short = format!("{kept}…");
        if wide(&short) <= width {
            return short.into();
        }
        end = cut;
    }
    text
}

/// A poster with no artwork: the title's name on a quiet ground, as a
/// title card reads, rather than a picture that says nothing of it.
pub(crate) fn placeholder(title: &SharedString, note: &'static str) -> gpui::Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_3()
        .bg(gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(rgb(0x24223a), 0.),
            gpui::linear_color_stop(rgb(0x16152a), 1.),
        ))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_center()
                .line_clamp(4)
                .text_color(rgb(0xc9c7e0))
                .child(title.clone()),
        )
        .child(div().text_xs().text_color(rgb(0x6d6b85)).child(note))
}

impl RenderOnce for PosterCard {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let rem = window.rem_size();
        let ring = match (self.selected, self.focused) {
            (true, true) => rgb(crate::ui::style::FOCUS),
            // Remembered on a shelf the keys are not on: a quiet edge, so
            // the only strong outline is where the keys are.
            (true, false) => rgb(0x45435c),
            _ => rgb(SURFACE),
        };
        let selected = self.selected;
        // The large play mark is for the card the keys are on.
        let lit = self.selected && self.focused;
        let group = SharedString::from(format!("card-{:?}", self.id));
        let progress = self.work.progress();
        let (title, caption) = self.work.lines();
        let width = self.width;
        let poster_height = poster_height(width);
        let room = px(width);
        let whole = (title.clone(), caption.clone());
        let title = fit(title, rem * 0.875, FontWeight::MEDIUM, room, window);
        let caption = fit(caption, rem * 0.75, FontWeight::NORMAL, room, window);
        let full = (whole != (title.clone(), caption.clone())).then_some(whole);
        let badge = self.work.badge.clone();
        let left_of_series = self.work.left_of_series.clone();
        let art = match self.poster {
            Poster::Ready(image, fresh) => {
                let art = img(image).size_full().object_fit(ObjectFit::Cover);
                match fresh {
                    true => div()
                        .size_full()
                        .bg(rgb(SURFACE))
                        .child(crate::ui::motion::fade("art-in", art))
                        .into_any_element(),
                    false => art.into_any_element(),
                }
            }
            Poster::Pending => placeholder(&self.work.title, "").into_any_element(),
            Poster::Missing => placeholder(&self.work.title, "No artwork").into_any_element(),
        };
        let mut card = div()
            .id(self.id)
            .role(Role::ListBoxOption)
            .aria_label(if self.plays || self.work.source.is_none() {
                self.work.label()
            } else {
                format!("{}, opens its page", self.work.label()).into()
            })
            .aria_selected(self.selected)
            .aria_position_in_set(self.position + 1)
            .aria_size_of_set(self.count)
            .when(self.selected, |card| card.aria_active_descendant())
            .w(px(width))
            .h(card_height(width, rem, left_of_series.is_some()))
            .flex()
            .flex_col()
            .gap_2()
            .cursor_pointer()
            .group(group.clone())
            .relative()
            .child(
                div()
                    .id("poster")
                    .relative()
                    .w_full()
                    .h(px(poster_height))
                    .rounded_lg()
                    .overflow_hidden()
                    .bg(rgb(SURFACE))
                    .border_2()
                    .border_color(ring)
                    .when(!selected, |frame| {
                        frame.group_hover(group.clone(), |s| s.border_color(rgb(0x5d5b78)))
                    })
                    // Pressed: the poster dims under the pointer.
                    .group_active(group.clone(), |s| s.opacity(0.8))
                    .child(art)
                    // A card that plays says so on every card of its shelf,
                    // small in a corner, and large where the pointer is.
                    .when(self.plays, |frame| {
                        frame.child(
                            div()
                                .absolute()
                                .bottom_2()
                                .right_2()
                                .size(px(26.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(gpui::rgba(0x100f1cc7))
                                .opacity(if lit { 0. } else { 1. })
                                .group_hover(group.clone(), |s| s.opacity(0.))
                                .child(crate::ui::icons::icon(
                                    crate::ui::icons::Icon::Play,
                                    12.,
                                    0xffffff,
                                )),
                        )
                    })
                    .when_some(badge, |frame, badge| {
                        frame.child(
                            div()
                                .absolute()
                                .top_2()
                                .left_2()
                                .max_w(px(width - 20.))
                                .child(
                                    crate::ui::style::pill_over(badge.text, badge.tone).truncate(),
                                ),
                        )
                    })
                    // Under the keys or the pointer: the way to play, and the
                    // words cut short under the poster, whole, above the
                    // buttons in its corners.
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .flex_col()
                            .opacity(if lit { 1. } else { 0. })
                            .group_hover(group.clone(), |s| s.opacity(1.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(self.plays, |middle| {
                                        middle.child(
                                            div()
                                                .size(px(44.))
                                                .rounded_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .bg(gpui::rgba(0x100f1cb3))
                                                .child(crate::ui::icons::icon(
                                                    crate::ui::icons::Icon::Play,
                                                    20.,
                                                    0xffffff,
                                                )),
                                        )
                                    }),
                            )
                            .when_some(full, |layer, (title, caption)| {
                                layer.child(
                                    div()
                                        .debug_selector({
                                            let place = self.position;
                                            move || format!("card-full-{place}")
                                        })
                                        .flex_none()
                                        .px_2()
                                        .pt_2()
                                        .pb(px(40.))
                                        .bg(gpui::rgba(0x100f1ce6))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .line_clamp(4)
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(MUTED))
                                                .line_clamp(3)
                                                .child(caption),
                                        ),
                                )
                            }),
                    )
                    .when_some(self.on_menu.clone(), |frame, menu| {
                        // A reader's press opens it where the dots are.
                        let place = std::rc::Rc::new(std::cell::Cell::new(None::<Bounds<Pixels>>));
                        let (at, press) = (place.clone(), menu.clone());
                        frame.child(
                            div()
                                .id("card-more")
                                .on_a11y_action(gpui::accesskit::Action::Click, {
                                    move |_, window, cx| {
                                        let Some(at) = at.get() else { return };
                                        let event = MouseDownEvent {
                                            button: MouseButton::Left,
                                            position: at.center(),
                                            modifiers: Default::default(),
                                            click_count: 1,
                                            first_mouse: false,
                                        };
                                        press(&event, window, cx)
                                    }
                                })
                                .child(
                                    gpui::canvas(
                                        move |bounds, _, _| place.set(Some(bounds)),
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full(),
                                )
                                .debug_selector({
                                    let place = self.position;
                                    move || format!("card-more-{place}")
                                })
                                .role(Role::Button)
                                .aria_label(SharedString::from(format!(
                                    "More for {}",
                                    self.work.title
                                )))
                                .absolute()
                                .bottom_2()
                                .left_2()
                                .size(px(26.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(gpui::rgba(0x100f1cd9))
                                .hover(|s| s.bg(rgb(crate::ui::style::HOVER)))
                                .opacity(if lit { 1. } else { 0. })
                                .group_hover(group.clone(), |s| s.opacity(1.))
                                // Its press is not the card's.
                                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                                    cx.stop_propagation();
                                    menu(event, window, cx)
                                })
                                .child(crate::ui::icons::icon(
                                    crate::ui::icons::Icon::More,
                                    14.,
                                    0xffffff,
                                )),
                        )
                    })
                    .when(self.work.watched, |frame| {
                        frame.child(
                            div()
                                .absolute()
                                .top_2()
                                .right_2()
                                .px_2()
                                .rounded_full()
                                .bg(gpui::rgba(0x100f1cd9))
                                .text_xs()
                                .text_color(rgb(crate::ui::style::GOOD))
                                .child("✓ Watched"),
                        )
                    })
                    .when_some(progress, |poster, progress| {
                        poster.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .w_full()
                                .h(px(4.))
                                .bg(rgb(0x2c2b3d))
                                .child(div().h_full().w(gpui::relative(progress)).bg(rgb(ACCENT))),
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    // One line of whole words, then an ellipsis: the poster
                    // carries the title too, and the full one is the
                    // accessible name.
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .text_color(rgb(if self.selected { 0xffffff } else { 0xe6e5f5 }))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(caption),
                    )
                    .children(left_of_series.map(|left| {
                        div()
                            .debug_selector({
                                let place = self.position;
                                move || format!("card-left-{place}")
                            })
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(left)
                    })),
            );
        if let Some(handler) = self.on_click {
            card = card.on_click(handler);
        }
        if let Some(handler) = self.on_menu {
            card = card.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                handler(event, window, cx)
            });
        }
        card.children(self.extra)
    }
}
