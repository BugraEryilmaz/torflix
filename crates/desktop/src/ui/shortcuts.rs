//! Every keyboard shortcut, on one page. F1 opens it from anywhere, and ?
//! from Home. Escape returns to the page it was opened from.

use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, Role, SharedString, Window, div, prelude::*, px,
    rgb,
};

use crate::ui::card::MUTED;
use crate::ui::home::{Page, Shell};
use crate::ui::settings::section;

/// Keys and what they do, by page.
pub const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Home",
        &[
            ("Arrows", "Move between cards and shelves"),
            ("Home, End", "First or last card of the shelf"),
            (
                "Tab, Shift+Tab",
                "Through the top bar, the large title's buttons and the shelves",
            ),
            (
                "Enter or click",
                "Play a card under Continue Watching, Up Next or Newly Available; open the page of any other",
            ),
            ("Space", "Play the card"),
            ("T", "The card's title page"),
            ("F", "Add to Favorites, or remove"),
            ("V", "Add to the watchlist, or remove"),
            (
                "Y",
                "Rate the title, or say you have seen or stopped it; then 1 to 9, or 0 for 10",
            ),
            (
                "1 to 9, 0",
                "While Home asks how a title was: rate it, 0 for 10",
            ),
            (
                "X",
                "Turn a suggestion down: not now, seen, hide or dislike",
            ),
            ("U", "Bring back the last suggestion turned down"),
            ("M", "Mark watched or unwatched"),
            ("W", "Download for offline viewing"),
            (
                "E",
                "Correct the title, match it to a film or series, or replace its source",
            ),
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
            ("Shift+Left, Shift+Right", "Back or forward a minute"),
            ("Page Up, Page Down", "Back or forward a tenth of the film"),
            ("Home", "Back to the start"),
            ("F", "Fullscreen"),
            ("Escape", "Leave fullscreen, close a panel, or go back"),
            ("1, 2", "Fit or Fill"),
            ("B", "Find black bars in the picture and cut them away"),
            ("= and −", "Zoom in or out"),
            ("W, A, S, D", "Pan"),
            ("R", "Reset framing: the whole picture, fitted"),
            (
                "Up, Down",
                "Volume up or down; with a panel open, move in it",
            ),
            ("M", "Sound off or on"),
            ("N", "Next episode"),
            ("Shift+Up, Shift+Down", "Raise or lower subtitles"),
            (
                "Enter",
                "Skip the intro, or play the next episode, while the player offers it; with a panel open, choose the option moved to",
            ),
            ("Z, X", "Subtitles 100 ms earlier or later"),
            ("L", "Audio tracks"),
            ("V", "Subtitle tracks"),
            ("O", "Other sources"),
            ("I", "Playback details"),
            ("H", "Home, still playing"),
            (
                "Backspace",
                "Back to the page playback started from, still playing",
            ),
            ("Q", "Stop"),
        ],
    ),
    (
        "Discover",
        &[
            ("Down from the search field", "Into the results"),
            ("Arrows", "Move between results"),
            ("Enter or click", "A result's page"),
            ("P", "Play a movie, or open a series' episodes"),
            ("Up, Down", "Episodes on a series' page"),
            ("Enter or P", "Play the movie or episode"),
            ("M", "Mark the episode watched or unwatched"),
            ("[ and ]", "Previous or next season"),
            ("T", "Play the trailer, when there is one"),
            ("F", "Find sources"),
            ("B", "Play the best source"),
            ("Tab, Shift+Tab", "Next or previous button on the page"),
            ("S", "Into the source list, finding sources first if needed"),
            (
                "Up, Down in the source list",
                "Move between sources; Up from the top leaves",
            ),
            (
                "Enter or A in the source list",
                "Play the source, or add it to the library",
            ),
            ("L", "Add to Favorites, or remove"),
            ("V", "Add to the watchlist, or remove"),
            ("Y", "Rate the title, or say you have seen or stopped it"),
            (
                "W",
                "Download the film, or the season shown, for offline viewing",
            ),
            (
                "R",
                "To the titles like this one: Left, Right, then Enter opens one",
            ),
            (
                "Escape",
                "Stop a source that is starting; else out of the source list, then back",
            ),
            ("Backspace", "Back"),
        ],
    ),
    (
        "Your taste",
        &[
            (
                "4, 3, 2, 1",
                "Loved, liked, neutral, disliked: what you say of the series asked about",
            ),
            ("0 or Space", "Haven't seen it"),
            ("Backspace or U", "Take the last answer back"),
            ("/", "Find a series to answer about"),
            ("1 to 5", "Vote, while two lists are compared"),
            ("N", "The next two lists"),
            ("Escape", "Finish"),
        ],
    ),
    (
        "Settings",
        &[
            ("I", "The indexer order"),
            ("Up, Down", "Move between indexers"),
            (
                "Alt+Up, Alt+Down",
                "Move the indexer up or down the trust order",
            ),
        ],
    ),
    (
        "Everywhere",
        &[
            ("F1", "This page"),
            ("Escape", "Back"),
            (
                "Shift+F10 or the Menu key",
                "Actions for the chosen card, result or episode, or the open film",
            ),
        ],
    ),
];

impl Shell {
    pub(crate) fn show_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Shortcuts {
            self.leave_shortcuts(window, cx);
            return;
        }
        self.navigate(Page::Shortcuts);
        self.help_focus.focus(window, cx);
        cx.notify();
    }

    fn leave_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_back(window, cx);
    }

    fn shortcuts_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if matches!(key, "escape" | "backspace") {
            cx.stop_propagation();
            self.leave_shortcuts(window, cx);
            return;
        }
        // The page scrolls from the keyboard as a reading page does.
        let scroll = &self.help_scroll;
        let line = window.rem_size() * 3.;
        let page = scroll.bounds().size.height - line;
        let max = scroll.max_offset().y;
        let mut offset = scroll.offset();
        offset.y = match key {
            "down" => offset.y - line,
            "up" => offset.y + line,
            "pagedown" | "space" => offset.y - page,
            "pageup" => offset.y + page,
            "home" => px(0.),
            "end" => -max,
            _ => return,
        }
        .clamp(-max, px(0.));
        cx.stop_propagation();
        scroll.set_offset(offset);
        cx.notify();
    }

    pub(crate) fn shortcuts_view(
        &mut self,
        window: &mut Window,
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
                                .w(gpui::rems(9.375))
                                .flex_none()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(*key),
                        )
                        // Wraps rather than running past the page at large text.
                        .child(div().flex_1().min_w_0().text_color(rgb(MUTED)).child(*what)),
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
            .child(self.nav_bar(window, cx))
            .child(self.page_header(
                "shortcuts",
                "Keyboard shortcuts".into(),
                SharedString::default(),
                cx,
            ))
            .child(
                div()
                    .id("shortcuts-scroll")
                    .debug_selector(|| "shortcuts-scroll".into())
                    .track_scroll(&self.help_scroll)
                    .flex_1()
                    .overflow_y_scroll()
                    .p_6()
                    .child(groups),
            )
            .into_any_element()
    }
}
