//! The reusable poster card used by every shelf.

use gpui::{
    App, ClickEvent, ElementId, FontWeight, MouseButton, MouseDownEvent, ObjectFit, Pixels, Role,
    SharedString, Window, div, img, prelude::*, px, rgb,
};

use crate::ui::library::Work;
use crate::ui::poster::Poster;

pub const CARD_WIDTH: f32 = 168.;
pub const POSTER_HEIGHT: f32 = 252.;
/// The poster keeps its size; the title and the line under it grow with
/// the interface text size.
pub fn card_height(rem: gpui::Pixels) -> gpui::Pixels {
    px(POSTER_HEIGHT) + rem * (54. / 16.)
}
pub const GAP: f32 = 16.;
pub const STRIDE: f32 = CARD_WIDTH + GAP;

pub const ACCENT: u32 = 0xff602d;
pub const MUTED: u32 = 0xb2b1c6;
pub const SURFACE: u32 = 0x1d1c2b;

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type MenuHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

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
        }
    }

    /// Right click: the card's menu.
    pub fn on_menu(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_menu = Some(Box::new(handler));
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

fn placeholder(title: &SharedString, note: &'static str) -> gpui::Div {
    let initial: String = title.chars().next().into_iter().collect();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .child(
            div()
                .text_3xl()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0x4a4860))
                .child(initial),
        )
        .child(div().text_xs().text_color(rgb(0x6d6b85)).child(note))
}

impl RenderOnce for PosterCard {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let rem = window.rem_size();
        let ring = match (self.selected, self.focused) {
            (true, true) => rgb(ACCENT),
            (true, false) => rgb(0x8a88a6),
            _ => rgb(SURFACE),
        };
        let selected = self.selected;
        let group = SharedString::from(format!("card-{:?}", self.id));
        let progress = self.work.progress();
        let (title, caption) = self.work.lines();
        let room = px(CARD_WIDTH);
        let title = fit(title, rem * 0.875, FontWeight::MEDIUM, room, window);
        let caption = fit(caption, rem * 0.75, FontWeight::NORMAL, room, window);
        let badge = self.work.badge.clone();
        let art = match self.poster {
            Poster::Ready(image) => img(image)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            Poster::Pending => placeholder(&self.work.title, "").into_any_element(),
            Poster::Missing => placeholder(&self.work.title, "No artwork").into_any_element(),
        };
        let mut card = div()
            .id(self.id)
            .role(Role::ListBoxOption)
            .aria_label(self.work.label())
            .aria_selected(self.selected)
            .aria_position_in_set(self.position + 1)
            .aria_size_of_set(self.count)
            .when(self.selected, |card| card.aria_active_descendant())
            .w(px(CARD_WIDTH))
            .h(card_height(rem))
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
                    .h(px(POSTER_HEIGHT))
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
                    .when_some(badge, |frame, badge| {
                        frame.child(
                            div()
                                .absolute()
                                .top_2()
                                .left_2()
                                .max_w(px(CARD_WIDTH - 20.))
                                .child(
                                    crate::ui::style::pill_over(badge.text, badge.tone).truncate(),
                                ),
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
                    ),
            );
        if let Some(handler) = self.on_click {
            card = card.on_click(handler);
        }
        if let Some(handler) = self.on_menu {
            card = card.on_mouse_down(MouseButton::Right, handler);
        }
        card.children(self.extra)
    }
}
