//! What Home leads with: the title to pick up again, or the next episode,
//! large, with what is left of it and one button to play it. It is the
//! first card of Continue Watching, or of Up Next when nothing was started.
//! When that card is all its shelf holds, the lead stands in for the
//! shelf's row and takes its place in the keyboard order.

use gpui::{
    AnyElement, Context, FontWeight, ObjectFit, Orientation, Role, SharedString, Window, div, img,
    linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba,
};

use crate::ui::card::{ACCENT, CARD_WIDTH, MUTED, POSTER_HEIGHT, SURFACE};
use crate::ui::home::Shell;
use crate::ui::poster::Poster;
use crate::ui::style;

/// The shelves the lead is taken from, first choice first.
const FROM: [&str; 2] = ["Continue Watching", "Up Next"];
/// Narrower than this, in rems, the lead drops its poster.
const COMPACT_REMS: f32 = 44.;
/// Shorter than this, in rems, the lead keeps to its title, episode,
/// progress and buttons, so the shelf under it shows its names too.
const SHORT_REMS: f32 = 50.;
const ART_WIDTH: f32 = 140.;
const ART_HEIGHT: f32 = 210.;

/// The longest overview the lead shows, in characters: two lines of it.
const ABOUT: usize = 160;

/// The start of an overview that fits the lead: whole sentences while they
/// fit, or else whole words and an ellipsis. Never a word cut in two.
fn brief(overview: &str) -> String {
    let overview = overview.split_whitespace().collect::<Vec<_>>().join(" ");
    if overview.chars().count() <= ABOUT {
        return overview;
    }
    let mut kept = 0;
    for (at, _) in overview.match_indices(". ") {
        if overview[..=at].chars().count() > ABOUT {
            break;
        }
        kept = at + 1;
    }
    if kept > 0 {
        return overview[..kept].to_owned();
    }
    let mut short = String::new();
    for word in overview.split(' ') {
        if short.chars().count() + word.chars().count() + 1 > ABOUT {
            break;
        }
        if !short.is_empty() {
            short.push(' ');
        }
        short.push_str(word);
    }
    format!("{}…", short.trim_end_matches([',', ';', ':', '-', '–']))
}

impl Shell {
    /// The shelf whose first card Home leads with, and whether that card
    /// is all the shelf holds.
    pub(crate) fn lead(&self) -> Option<(usize, bool)> {
        if self.welcome.is_some() {
            return None;
        }
        let index = FROM.iter().find_map(|from| {
            self.shelves
                .iter()
                .position(|s| s.title == *from && !s.works.is_empty())
        })?;
        Some((index, self.shelves[index].works.len() == 1))
    }

    /// A title that just failed to play says so on every card it has, not
    /// that it is ready.
    pub(crate) fn mark_failed(&self, work: &mut crate::ui::library::Work) -> bool {
        let failed = self
            .failure
            .as_ref()
            .filter(|f| f.notice == self.notice)
            .is_some_and(
                |f| matches!(f.retry, crate::ui::home::Retry::Play(card) if card == work.id),
            );
        if failed {
            work.badge = Some(crate::ui::library::Badge::new(
                "Did not play",
                crate::ui::style::Tone::Caution,
            ));
        }
        failed
    }

    pub(crate) fn lead_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (index, solo) = self.lead()?;
        let shelf = &self.shelves[index];
        let shelf_title = shelf.title;
        let mut work = shelf.works[0].clone();
        // Its failure is told above with Try again, the same step: one
        // button leads.
        let failed = self.mark_failed(&mut work);
        let focused = solo && shelf.focus.is_focused(window);
        let focus = shelf.focus.clone();
        let scale = window.scale_factor();
        let viewport = window.viewport_size();
        let short = viewport.height / window.rem_size() < SHORT_REMS;
        let compact = short || viewport.width / window.rem_size() < COMPACT_REMS;
        let poster = self.posters.get(
            work.id,
            work.artwork.as_deref(),
            (CARD_WIDTH * scale).round() as u32,
            (POSTER_HEIGHT * scale).round() as u32,
            cx,
        );
        let backdrop = self.posters.backdrop(
            work.id,
            work.artwork.as_deref(),
            (f32::from(viewport.width) * scale) as u32,
            (320. * scale) as u32,
            cx,
        );
        let (title, fact) = work.heading(true);
        let left = work.left();
        let progress = work.progress().filter(|_| left.is_some());
        let kicker = match shelf_title {
            "Continue Watching" => "CONTINUE WATCHING",
            _ => "UP NEXT",
        };
        let play = if left.is_some() {
            "▶  Resume"
        } else {
            "▶  Play"
        };
        let id = work.id;
        let art = div()
            .relative()
            .flex_none()
            .w(px(ART_WIDTH))
            .h(px(ART_HEIGHT))
            .rounded_lg()
            .overflow_hidden()
            .bg(rgb(SURFACE))
            .border_2()
            .border_color(if focused {
                rgb(style::FOCUS)
            } else {
                rgba(0xffffff1f)
            })
            .shadow_lg()
            .children(poster.filling());
        let mut words = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(if short { 4. } else { 8. }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .gap_y_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(ACCENT))
                            .child(kicker),
                    )
                    .when_some(work.badge.clone(), |row, badge| {
                        row.child(style::pill(badge.text, badge.tone))
                    })
                    .children(work.left_of_series.clone().map(|left| {
                        div()
                            .debug_selector(|| "lead-left".into())
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(left)
                    })),
            )
            .child(
                div()
                    .when(short, |title| title.text_2xl().line_clamp(1))
                    .when(!short, |title| title.text_3xl().line_clamp(2))
                    .font_weight(FontWeight::BOLD)
                    .text_ellipsis()
                    .child(title),
            );
        // Short of room, the episode and what is left of it share a line.
        if short {
            let mut line = div().flex().items_center().gap_3().min_w_0();
            if !fact.is_empty() {
                line = line.child(
                    div()
                        .min_w_0()
                        .text_base()
                        .text_color(rgb(0xd2d1e4))
                        .truncate()
                        .child(fact.clone()),
                );
            }
            if let (Some(progress), Some(left)) = (progress, left.clone()) {
                line = line
                    .child(
                        div()
                            .flex_none()
                            .w(px(160.))
                            .child(style::progress(progress, ACCENT)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(left),
                    );
            }
            words = words.child(line);
        }
        if !fact.is_empty() && !short {
            words = words.child(
                div()
                    .text_lg()
                    .text_color(rgb(0xd2d1e4))
                    .truncate()
                    .child(fact),
            );
        }
        // What it is about, in two lines: the lead is the one place on Home
        // with room to say it.
        let about = work
            .open
            .as_ref()
            .map(|open| brief(&open.title.overview))
            .filter(|about| !about.is_empty() && !compact);
        if let Some(about) = about {
            words = words.child(
                div()
                    .id("lead-about")
                    .debug_selector(|| "lead-about".into())
                    .max_w(px(620.))
                    .text_sm()
                    .line_height(gpui::relative(1.5))
                    .text_color(rgb(0xb9b8cc))
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(SharedString::from(about)),
            );
        }
        if let (Some(progress), Some(left), false) = (progress, left.clone(), short) {
            words = words.child(
                div()
                    .mt_1()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(260.))
                            .max_w(gpui::relative(0.6))
                            .child(style::progress(progress, ACCENT)),
                    )
                    .child(div().text_sm().text_color(rgb(MUTED)).child(left)),
            );
        }
        let mut actions = div()
            .mt(px(if short { 4. } else { 12. }))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(
                style::button("lead-play", play, !failed)
                    .aria_label(SharedString::from(format!(
                        "{} {}",
                        play.trim_start_matches("▶  "),
                        work.title
                    )))
                    .px_5()
                    .py(px(if short { 8. } else { 10. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .on_click(cx.listener(move |this, _, w, cx| this.play_at(index, 0, w, cx))),
            );
        // Seen by someone else, or slept through: again from the start.
        if left.is_some() && work.source.is_some() {
            let again = work.clone();
            actions = actions.child(
                style::button("lead-restart", "From the beginning", false)
                    .aria_label(SharedString::from(format!(
                        "Play {} from the beginning",
                        work.title
                    )))
                    .px_4()
                    .py(px(if short { 8. } else { 10. }))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.select(index, 0, w, cx);
                        this.play_from_start(&again, w, cx)
                    })),
            );
        }
        if let Some(open) = work.open.clone() {
            actions = actions.child(
                style::button("lead-details", "Episodes and details", false)
                    .aria_label(SharedString::from(format!(
                        "Open the page of {}",
                        work.title
                    )))
                    .px_4()
                    .py(px(if short { 8. } else { 10. }))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.select(index, 0, w, cx);
                        this.open_card(open.clone(), false, w, cx)
                    })),
            );
        }
        // What else its menu has, without knowing of the right click.
        actions = actions.child(
            style::button("lead-more", "", false)
                .debug_selector(|| "lead-more".into())
                .aria_label(SharedString::from(format!("More for {}", work.title)))
                .px_3()
                // As tall as the buttons beside it.
                .self_stretch()
                .flex()
                .items_center()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.select(index, 0, window, cx);
                        this.card_menu(id, event.position, window, cx)
                    }),
                )
                .child(crate::ui::icons::icon(
                    crate::ui::icons::Icon::More,
                    18.,
                    0xf4f3ff,
                )),
        );
        words = words.child(actions);
        let label = work.label();
        let card = div()
            .id(("card", id as usize))
            // Alone on its shelf, it is the shelf's one card.
            .when(solo, |card| {
                card.role(Role::ListBoxOption)
                    .aria_label(label)
                    .aria_selected(true)
                    .aria_position_in_set(1)
                    .aria_size_of_set(1)
            })
            .when(focused, |card| card.aria_active_descendant())
            .relative()
            .flex()
            .items_center()
            .gap_6()
            .px(px(if compact { 20. } else { 32. }))
            .py(px(if short { 16. } else { 24. }))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.select(index, 0, window, cx);
                    this.card_menu(id, event.position, window, cx)
                }),
            )
            .when(!compact, |card| card.child(art))
            .child(words)
            .when(solo, |card| {
                card.child(style::record(&self.card_bounds, id))
            });
        let lead = div()
            .id("lead")
            .relative()
            .w_full()
            .flex_none()
            .rounded_xl()
            .overflow_hidden()
            .bg(rgb(style::PANEL))
            .when_some(
                match backdrop {
                    Poster::Ready(image, _) => Some(image),
                    _ => None,
                },
                |lead, image| {
                    lead.child(crate::ui::motion::fade(
                        ("lead-art", id as usize),
                        img(image)
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .rounded_xl()
                            .object_fit(ObjectFit::Cover),
                    ))
                },
            )
            // The page's colour over the art: nearly solid under the words,
            // letting the art through beside them.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded_xl()
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(rgba(0x100f1cf0), 0.),
                        linear_color_stop(rgba(0x100f1c8c), 1.),
                    )),
            );
        Some(if solo {
            // The shelf itself, for the keys and for screen readers.
            lead.track_focus(&focus)
                .role(Role::ListBox)
                .aria_label(shelf_title)
                .aria_orientation(Orientation::Horizontal)
                .child(card)
                .into_any_element()
        } else {
            lead.role(Role::Group)
                .aria_label(SharedString::from(format!("{shelf_title}: {}", work.title)))
                .child(card)
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::brief;

    #[test]
    fn the_lead_says_what_a_title_is_about_in_whole_sentences() {
        assert_eq!(brief("  A short  one. "), "A short one.");
        let long = "Harry Bosch, an LAPD homicide detective, stands trial for the fatal shooting \
                    of a serial murder suspect. A cold case involving the remains of a missing \
                    boy forces Bosch to confront his past. As daring as it is.";
        assert_eq!(
            brief(long),
            "Harry Bosch, an LAPD homicide detective, stands trial for the fatal shooting of a \
             serial murder suspect."
        );
        // One sentence longer than the lead has room for: whole words.
        let endless = "word ".repeat(80);
        let cut = brief(&endless);
        assert!(cut.ends_with("word…"), "{cut}");
        assert!(cut.chars().count() <= 161, "{cut}");
    }
}
