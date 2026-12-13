//! Every keyboard shortcut, on one page. F1 opens it from anywhere, and ?
//! from Home. Escape returns to the page it was opened from.

use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, Role, SharedString, Window, div, prelude::*, px,
    rgb,
};

use crate::ui::card::{MUTED, SURFACE};
use crate::ui::home::{Page, Shell, button_style};
use crate::ui::settings::section;

/// Keys and what they do, by page.
pub const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Home",
        &[
            ("Arrows", "Move between cards and shelves"),
            ("Home, End", "First or last card of the shelf"),
            ("Tab, Shift+Tab", "Next or previous shelf"),
            ("Enter or Space", "Play the card, or open its page"),
            ("T", "The card's title page"),
            ("F", "Add to Favorites, or remove"),
            ("X", "Dismiss a suggestion"),
            ("U", "Bring back the last dismissed suggestion"),
            ("M", "Mark watched or unwatched"),
            ("W", "Download for offline viewing"),
            ("E", "Correct the title or replace its source"),
            ("Escape", "Cancel the next episode's countdown"),
            ("D", "Discover"),
            ("O", "Add files"),
            ("I", "Add a torrent or magnet link"),
            ("G", "Downloads"),
            ("A", "Activity"),
            ("S", "Settings"),
            ("P", "Switch profile"),
            ("C", "Playback controls"),
        ],
    ),
    (
        "Playback",
        &[
            ("Space", "Pause or play"),
            ("Left, Right", "Back or forward 10 seconds"),
            ("F", "Fullscreen"),
            ("Escape", "Leave fullscreen"),
            ("1, 2", "Fit or Fill"),
            ("B", "Remove bars baked into a 3840 × 2160 encode"),
            ("= and −", "Zoom in or out"),
            ("W, A, S, D", "Pan"),
            ("R", "Reset framing"),
            ("Up, Down", "Raise or lower subtitles"),
            ("Z, X", "Subtitles 100 ms earlier or later"),
            ("L", "Audio tracks"),
            ("V", "Subtitle tracks"),
            ("O", "Other sources"),
            ("I", "Playback details"),
            ("H or Backspace", "Home, still playing"),
            ("Q", "Stop"),
        ],
    ),
    (
        "Discover",
        &[
            ("Down from the search field", "Into the results"),
            ("Up, Down", "Results, or episodes on a series' page"),
            ("Enter", "Open the result, or play from the library"),
            ("[ and ]", "Previous or next season"),
            ("F", "Find sources"),
            ("B", "Play the best source"),
            ("L", "Add to Favorites, or remove"),
            ("Escape or Backspace", "Back to the results, then Home"),
        ],
    ),
    ("Everywhere", &[("F1", "This page"), ("Escape", "Back")]),
];

impl Shell {
    pub(crate) fn show_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Shortcuts {
            self.leave_shortcuts(window, cx);
            return;
        }
        self.help_return = self.page;
        self.page = Page::Shortcuts;
        self.help_focus.focus(window, cx);
        cx.notify();
    }

    fn leave_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.page = match self.help_return {
            // The profile picker or a page needing a profile.
            page if self.profile.is_none() => {
                let _ = page;
                Page::Profiles
            }
            Page::Player if self.session.is_none() => Page::Home,
            page => page,
        };
        self.restore_focus(window, cx);
        if self.page == Page::Home {
            self.show_home(window, cx);
        }
    }

    fn shortcuts_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event.keystroke.key.as_str(), "escape" | "backspace") {
            cx.stop_propagation();
            self.leave_shortcuts(window, cx);
        }
    }

    pub(crate) fn shortcuts_view(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut groups = div().flex().flex_wrap().gap_6().items_start();
        for (page, keys) in SHORTCUTS {
            let mut list = div()
                .id(SharedString::from(format!("keys-{page}")))
                .role(Role::List)
                .aria_label(SharedString::from(format!("{page} shortcuts")))
                .flex()
                .flex_col()
                .gap_1();
            for (i, (key, what)) in keys.iter().enumerate() {
                list = list.child(
                    div()
                        .id(SharedString::from(format!("key-{page}-{i}")))
                        .role(Role::ListItem)
                        .aria_label(SharedString::from(format!("{key}: {what}")))
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .w(px(150.))
                                .flex_none()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(*key),
                        )
                        .child(div().text_color(rgb(MUTED)).child(*what)),
                );
            }
            let title: &'static str = page;
            groups = groups.child(section(title).min_w(px(320.)).child(list));
        }
        div()
            .id("shortcuts")
            .key_context("Shortcuts")
            .role(Role::Main)
            .aria_label("Keyboard shortcuts")
            .track_focus(&self.help_focus)
            .on_key_down(cx.listener(Self::shortcuts_key))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .px_6()
                    .py_4()
                    .border_b_1()
                    .border_color(rgb(SURFACE))
                    .child(
                        button_style(false)
                            .id("shortcuts-back")
                            .role(Role::Button)
                            .aria_label("Back")
                            .aria_keyshortcuts("Escape")
                            .on_click(cx.listener(|this, _, w, cx| this.leave_shortcuts(w, cx)))
                            .child("‹ Back"),
                    )
                    .child(
                        div()
                            .id("shortcuts-heading")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label("Keyboard shortcuts")
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Keyboard shortcuts"),
                    ),
            )
            .child(
                div()
                    .id("shortcuts-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_6()
                    .child(groups),
            )
            .into_any_element()
    }
}
