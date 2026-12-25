//! What Home asks of its own accord: how a title that was finished was, and
//! whether to follow a series. One question at a time, in a row at the top
//! of the page that scrolls with it, until it is answered. Nothing waits for
//! the answer, and nothing is asked over the picture.

use std::time::Duration;

use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, Role, SharedString, Window, div, prelude::*, rgb,
};
use torflix_core::policy::taste::{RATINGS, rating_name};
use torflix_store::{CatalogId, Unrated, What};

use crate::ui::card::MUTED;
use crate::ui::home::Shell;
use crate::ui::style;
use crate::ui::taste::{DIGITS, Rated};

/// Digits say nothing for so long after one gave a rating: of "10", typed
/// for a 10, the 0 is not for the title asked about next.
const DIGITS_REST: Duration = Duration::from_secs(1);

/// What Home asks now.
enum Question<'a> {
    Rate(&'a Unrated),
    Follow(&'a (CatalogId, String)),
}

/// The words that ask how a finished title was. Of a series they name the
/// season it was finished with.
pub(crate) fn ask(of: &Unrated) -> String {
    let name = &of.title.name;
    match of.season {
        Some(season) => format!("How is “{name}” after season {season}?"),
        None => format!("How was “{name}”?"),
    }
}

/// A question's row: what is asked, what to know about it, and the answers.
pub(crate) fn row(
    id: &'static str,
    words: &'static str,
    ask: String,
    why: &'static str,
    answers: gpui::Div,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Status)
        .aria_label(SharedString::from(format!("{ask} {why}")))
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .p_4()
        .rounded_lg()
        .bg(rgb(style::PANEL))
        .child(
            div()
                .debug_selector(move || words.into())
                .flex_1()
                // Narrower than this, the answers go below it.
                .min_w(gpui::rems(14.))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(ask))
                .child(div().text_sm().text_color(rgb(MUTED)).child(why)),
        )
        .child(answers.max_w_full().flex().flex_wrap().gap_2())
        .into_any_element()
}

impl Shell {
    /// The next episode's offer goes first, on its own. Then how a title
    /// was, which is best said soon and is asked for a month at most, and
    /// then whether to follow a series, which waits for as long as it takes.
    fn question(&self) -> Option<Question<'_>> {
        if self.autoplay.is_some() {
            return None;
        }
        let rate = self.unrated.as_ref().map(Question::Rate);
        rate.or_else(|| self.follow_offers.first().map(Question::Follow))
    }

    pub(crate) fn asks(&self) -> bool {
        self.question().is_some()
    }

    pub(crate) fn question_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(match self.question()? {
            Question::Rate(of) => self.rate_question(of, cx),
            Question::Follow((id, name)) => self.follow_offer(*id, name, cx),
        })
    }

    /// How a finished title was: one press of a digit or a click rates it,
    /// as the rating menu does.
    fn rate_question(&self, of: &Unrated, cx: &mut Context<Self>) -> AnyElement {
        let name = &of.title.name;
        let why = match of.season {
            Some(_) => {
                "Rate the whole series, from 1 (terrible) to 10 (masterpiece). Keys 1 to 9 do \
                 too, and 0 is a 10."
            }
            None => {
                "Rate it from 1 (terrible) to 10 (masterpiece). Keys 1 to 9 do too, and 0 is \
                 a 10."
            }
        };
        // Another title may be asked about next, in the same place: the
        // second press of a double click must not answer for it.
        let answer = |rating: Option<u8>| {
            let of = of.clone();
            cx.listener(move |this, event: &gpui::ClickEvent, w, cx| {
                if event.click_count() < 2 {
                    this.answer_rating(&of, rating, w, cx);
                }
            })
        };
        // The digits stand in for these on the keyboard, so that Tab does
        // not stop ten times on its way to the shelves.
        let ratings = RATINGS.map(|rating| {
            style::button(format!("rate-{rating}"), &rating.to_string(), false)
                .aria_label(SharedString::from(format!(
                    "Rate “{name}” {rating} of 10, {}",
                    rating_name(rating)
                )))
                .aria_keyshortcuts(DIGITS[usize::from(rating) - 1])
                .w(gpui::rems(2.5))
                .px_0()
                .flex()
                .justify_center()
                .on_click(answer(Some(rating)))
        });
        let answers = div().children(ratings).child(
            style::quiet("rate-no", "Not now")
                .track_focus(&self.question_buttons[1])
                .debug_selector(|| "rate-no".into())
                .aria_label(SharedString::from(format!("Not now, do not rate “{name}”")))
                .on_click(answer(None)),
        );
        row("rate-question", "rate-words", ask(of), why, answers)
    }

    fn answer_rating(
        &mut self,
        of: &Unrated,
        rating: Option<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match rating {
            Some(rating) => {
                self.rating = Some(Rated {
                    title: of.title.clone(),
                    episode: None,
                });
                self.mark_rated(What::Rating, u32::from(rating), window, cx);
            }
            None => {
                let season = of.season;
                self.change_series(
                    of.catalog,
                    move |r, p, id| r.decline_rating(p, id, season),
                    format!("Not rated “{}”. Its page has Rate.", of.title.name),
                    window,
                    cx,
                );
            }
        }
        // The button that had the keys goes.
        self.restore_focus(window, cx);
    }

    /// A digit pressed on Home rates the title asked about.
    pub(crate) fn question_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let digit = DIGITS.iter().position(|digit| *digit == key.key);
        let (Some(at), Some(Question::Rate(of))) = (digit, self.question()) else {
            return;
        };
        if key.modifiers.modified() || event.is_held {
            return;
        }
        cx.stop_propagation();
        let of = of.clone();
        let now = cx.background_executor().now();
        let rests = |last| now.saturating_duration_since(last) < DIGITS_REST;
        if self.digit_rated.is_some_and(rests) {
            return;
        }
        let row = self.page_scroll.bounds_for_item(self.question_place());
        let above = row.is_none_or(|row| {
            row.top() + self.page_scroll.offset().y < self.page_scroll.bounds().top()
        });
        if above {
            // Nothing answers a question that is scrolled away.
            self.show_question();
            cx.notify();
            return;
        }
        self.digit_rated = Some(now);
        self.answer_rating(&of, Some(at as u8 + 1), window, cx);
    }

    /// Where it is among the children of Home's scroller: after the welcome.
    fn question_place(&self) -> usize {
        usize::from(self.welcome.is_some())
    }

    /// Home back at its top, where the question is.
    pub(crate) fn show_question(&mut self) {
        self.page_glide.stop();
        self.page_scroll.set_offset(gpui::Point::default());
        // Before a card chosen since Home was drawn, if both do not fit.
        self.page_scroll.scroll_to_item(self.question_place());
    }
}
