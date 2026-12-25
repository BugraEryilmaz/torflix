//! A new profile's start: choose a few genres, or skip. Recommended then
//! starts from popular titles in those genres, and from what the profile
//! watches and likes as it goes. Shown on Home until chosen or skipped.

use gpui::{
    App, Context, FocusHandle, KeyBinding, Role, SharedString, Window, actions, div, prelude::*,
    rgb, rgba,
};
use torflix_core::settings::GENRES;

use crate::ui::card::MUTED;
use crate::ui::home::Shell;
use crate::ui::knowing::View;
use crate::ui::settings::{Category, TMDB, choices, plain_chip as chip};

actions!(
    welcome,
    [
        GenreLeft,
        GenreRight,
        GenreUp,
        GenreDown,
        ToggleGenre,
        Done,
        Skip,
    ]
);

/// The welcome panel's keys. They take precedence over Home's while its
/// genres have focus; Tab goes on through its buttons, in the order they
/// are laid out, and then to the shelves.
pub fn bind_keys(cx: &mut App) {
    let context = Some("Welcome");
    cx.bind_keys([
        KeyBinding::new("left", GenreLeft, context),
        KeyBinding::new("right", GenreRight, context),
        KeyBinding::new("up", GenreUp, context),
        KeyBinding::new("down", GenreDown, context),
        KeyBinding::new("space", ToggleGenre, context),
        KeyBinding::new("enter", Done, context),
        KeyBinding::new("escape", Skip, context),
        // From its buttons too, which Enter and Space press.
        KeyBinding::new("escape", Skip, Some("WelcomePanel")),
    ]);
}

pub struct Welcome {
    pub focus: FocusHandle,
    /// The whole panel, its buttons included.
    pub panel: FocusHandle,
    /// Its last button, which Shift+Tab from the shelves comes back to.
    pub last: FocusHandle,
    /// The highlighted genre.
    pub selected: usize,
    pub chosen: Vec<String>,
}

impl Welcome {
    pub fn new(cx: &mut App) -> Self {
        Self {
            // Before the shelves in Tab order.
            focus: cx.focus_handle().tab_stop(true).tab_index(-1),
            panel: cx.focus_handle(),
            last: cx.focus_handle().tab_stop(true).tab_index(-1),
            selected: 0,
            chosen: Vec::new(),
        }
    }
}

impl Shell {
    pub(crate) fn focus_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(welcome) = &self.welcome {
            welcome.focus.focus(window, cx);
        }
    }

    pub(crate) fn toggle_genre(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(welcome) = self.welcome.as_mut() else {
            return;
        };
        let Some(genre) = GENRES.get(index) else {
            return;
        };
        welcome.selected = index;
        match welcome.chosen.iter().position(|g| g == genre) {
            Some(i) => {
                welcome.chosen.remove(i);
            }
            None => welcome.chosen.push((*genre).to_owned()),
        }
        cx.notify();
    }

    /// Keep the chosen genres, or none when skipping, and show Home.
    pub(crate) fn finish_welcome(
        &mut self,
        skip: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(welcome) = self.welcome.take() else {
            return;
        };
        let genres = if skip { Vec::new() } else { welcome.chosen };
        self.notice = match genres.len() {
            0 => "Recommended starts from popular titles and what you watch".into(),
            n => format!("Recommended starts from {n} genres you like. Change them in Settings.")
                .into(),
        };
        self.change_profile(
            move |s| {
                s.genres = genres;
                s.started = true;
            },
            window,
            cx,
        );
        // The store saves in order, so this reads the saved choice.
        self.refresh(None, window, cx);
        self.refresh_suggestions(window, cx);
        self.focus_shelf(window, cx);
    }

    fn move_genre(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(welcome) = self.welcome.as_mut() {
            welcome.selected = welcome
                .selected
                .saturating_add_signed(delta)
                .min(GENRES.len() - 1);
            cx.notify();
        }
    }

    pub(crate) fn welcome_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let welcome = self.welcome.as_ref()?;
        let focused = welcome.focus.is_focused(window);
        let name = self
            .profile
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let mut genres = choices()
            .id("genres")
            .key_context("Welcome")
            .track_focus(&welcome.focus)
            .role(Role::Group)
            .aria_label(
                "Genres you like. Arrows move, Space chooses, Enter finishes, Escape skips.",
            );
        for (i, genre) in GENRES.iter().enumerate() {
            let on = welcome.chosen.iter().any(|g| g == genre);
            let highlighted = focused && welcome.selected == i;
            genres = genres.child(
                chip(
                    format!("genre-{i}"),
                    (*genre).into(),
                    gpui::Role::CheckBox,
                    on,
                )
                .when(highlighted, |c| {
                    c.border_color(rgb(0xffffff))
                        .aria_selected(true)
                        .aria_active_descendant()
                })
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_genre(i, cx))),
            );
        }
        let tmdb = self.credentials.get(TMDB).is_some();
        // What is searched for sources now, beyond the free films.
        let saved = &self.settings_page.sources.saved;
        let indexers = saved.asked().count() + saved.feeds.len();
        let free = match (self.device.archive_search, self.device.peertube_hosts.len()) {
            (true, 0) => "The Internet Archive's free films are searched",
            (true, _) => "The Internet Archive's free films and PeerTube sites are searched",
            (false, 0) => "Nothing is searched yet",
            (false, _) => "PeerTube sites are searched",
        };
        let sources: SharedString = match indexers {
            0 => format!(
                "{free}. Add torrent indexers or feeds for more; files you have play from Add."
            ),
            1 => format!("{free}, and 1 indexer or feed of yours."),
            n => format!("{free}, and {n} indexers and feeds of yours."),
        }
        .into();
        let step = |number: usize, done: bool, name: &'static str, said: SharedString| {
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .size(gpui::rems(1.5))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .map(|mark| match done {
                            true => mark
                                .bg(rgba(0x7ee2a826))
                                .text_color(rgb(crate::ui::style::GOOD))
                                .child("✓"),
                            false => mark
                                .bg(rgb(crate::ui::style::RAISED))
                                .child(number.to_string()),
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("welcome-step-{number}")))
                        .role(Role::Group)
                        .aria_label(SharedString::from(format!(
                            "Step {number}, {name}{}. {said}",
                            if done { ", done" } else { "" }
                        )))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .max_w(gpui::rems(45.))
                                .child(said),
                        ),
                )
        };
        let picked = welcome.chosen.len();
        // What Done leaves for later, said before it is pressed.
        let later: SharedString = match (tmdb, indexers) {
            (true, 1..) => "All set.".into(),
            (true, 0) => "Not set up yet: sources beyond the free films. They wait in Settings, \
                          under Sources."
                .into(),
            (false, 1..) => "Not set up yet: search, which needs TMDB. It waits in Settings, \
                             under Accounts and keys."
                .into(),
            (false, 0) => "Not set up yet: search, which needs TMDB, and sources beyond the \
                           free films. Both wait in Settings."
                .into(),
        };
        // After the genres and before the shelves in Tab order.
        let tabbed =
            |button: gpui::Stateful<gpui::Div>| crate::ui::style::tabbable(button).tab_index(-1);
        Some(
            div()
                .id("welcome")
                .key_context("WelcomePanel")
                .track_focus(&welcome.panel)
                .role(Role::Group)
                .aria_label(SharedString::from(format!("Welcome, {name}")))
                .on_action(cx.listener(|this, _: &GenreLeft, _, cx| this.move_genre(-1, cx)))
                .on_action(cx.listener(|this, _: &GenreRight, _, cx| this.move_genre(1, cx)))
                .on_action(cx.listener(|this, _: &GenreUp, _, cx| this.move_genre(-6, cx)))
                .on_action(cx.listener(|this, _: &GenreDown, _, cx| this.move_genre(6, cx)))
                .on_action(cx.listener(|this, _: &ToggleGenre, _, cx| {
                    if let Some(i) = this.welcome.as_ref().map(|w| w.selected) {
                        this.toggle_genre(i, cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &Done, w, cx| this.finish_welcome(false, w, cx)))
                .on_action(cx.listener(|this, _: &Skip, w, cx| this.finish_welcome(true, w, cx)))
                .flex()
                .flex_col()
                .gap_4()
                .p_5()
                .rounded_lg()
                .bg(rgb(0x16152a))
                .child(
                    div()
                        .id("welcome-heading")
                        .role(Role::Heading)
                        .aria_level(2)
                        .aria_label(SharedString::from(format!("Welcome, {name}")))
                        .text_lg()
                        .child(format!("Welcome, {name}")),
                )
                .child(step(
                    1,
                    picked > 0,
                    "Genres you like",
                    "Recommended starts from them, then goes by everything you watch and rate. \
                     A history from Netflix, Trakt, Letterboxd or IMDb says the most. A few \
                     answers about series you know take five minutes, and you can stop at any."
                        .into(),
                ))
                .child(div().pl(gpui::rems(2.25)).child(genres))
                .child(
                    choices()
                        .pl(gpui::rems(2.25))
                        .child(
                            tabbed(crate::ui::style::button(
                                "welcome-import",
                                "Bring in a history…",
                                false,
                            ))
                            .on_click(cx.listener(
                                |this, _, w, cx| {
                                    this.finish_welcome(false, w, cx);
                                    this.show_settings_at(Category::Recommendations, w, cx);
                                },
                            )),
                        )
                        .child(
                            tabbed(crate::ui::style::button(
                                "welcome-rate",
                                "Rate some series…",
                                false,
                            ))
                            .on_click(cx.listener(
                                |this, _, w, cx| {
                                    this.finish_welcome(false, w, cx);
                                    this.show_knowing(View::Ask, w, cx);
                                },
                            )),
                        ),
                )
                .child(
                    step(
                        2,
                        tmdb,
                        "Search and suggestions",
                        if tmdb {
                            "TMDB is connected.".into()
                        } else {
                            "They come from TMDB, with a free token. The library, files, \
                             torrents and downloads work without one."
                                .into()
                        },
                    )
                    .when(!tmdb, |row| {
                        row.child(
                            tabbed(crate::ui::style::button(
                                "welcome-connect",
                                "Connect TMDB…",
                                false,
                            ))
                            .flex_none()
                            .self_center()
                            .aria_label("Connect TMDB for search and suggestions")
                            .on_click(cx.listener(|this, _, w, cx| this.connect_catalog(w, cx))),
                        )
                    }),
                )
                .child(
                    step(3, indexers > 0, "Where titles play from", sources).child(
                        tabbed(crate::ui::style::button(
                            "welcome-sources",
                            "Set up sources…",
                            false,
                        ))
                        .flex_none()
                        .self_center()
                        .aria_label("Set up sources in Settings")
                        .on_click(cx.listener(|this, _, w, cx| this.set_up_sources(w, cx))),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            tabbed(crate::ui::style::button("welcome-done", "Done", true))
                                .aria_keyshortcuts("Enter")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.finish_welcome(false, w, cx)),
                                ),
                        )
                        .child(
                            tabbed(crate::ui::style::button("welcome-skip", "Skip", false))
                                .track_focus(&welcome.last)
                                .aria_keyshortcuts("Escape")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.finish_welcome(true, w, cx)),
                                ),
                        )
                        .child(
                            div()
                                .id("welcome-later")
                                .debug_selector(|| "welcome-later".into())
                                .role(Role::Status)
                                .aria_label(later.clone())
                                .flex_1()
                                .min_w(gpui::rems(16.))
                                .pl_2()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(later),
                        ),
                ),
        )
    }
}
