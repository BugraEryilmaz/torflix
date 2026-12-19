//! A new profile's start: choose a few genres, or skip. Recommended then
//! starts from popular titles in those genres, and from what the profile
//! watches and likes as it goes. Shown on Home until chosen or skipped.

use gpui::{
    App, Context, FocusHandle, KeyBinding, Role, SharedString, Window, actions, div, prelude::*,
    px, rgb,
};
use torflix_core::settings::GENRES;

use crate::ui::card::MUTED;
use crate::ui::home::{Shell, button_style};
use crate::ui::settings::{TMDB, choices, plain_chip as chip};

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
        Leave,
    ]
);

/// The welcome panel's keys. They take precedence over Home's while it has
/// focus.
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
        KeyBinding::new("tab", Leave, context),
    ]);
}

pub struct Welcome {
    pub focus: FocusHandle,
    /// The highlighted genre.
    pub selected: usize,
    pub chosen: Vec<String>,
}

impl Welcome {
    pub fn new(cx: &mut App) -> Self {
        Self {
            // Before the shelves in Tab order.
            focus: cx.focus_handle().tab_stop(true).tab_index(-1),
            selected: 0,
            chosen: Vec::new(),
        }
    }
}

/// What a new profile can play from, and where more is added.
const SOURCES_NOTE: &str = "To play a title, Torflix looks for a source. The Internet Archive's \
                            free films are searched from the start; torrent indexers, feeds and \
                            PeerTube sites are added in Sources, and files you have play from \
                            Add.";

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
            .role(Role::Group)
            .aria_label("Genres");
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
                    c.border_color(rgb(0xffffff)).aria_selected(true)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_genre(i, cx))),
            );
        }
        let tmdb = self.credentials.get(TMDB).is_some();
        let hint = if tmdb {
            "Recommended will show popular titles in them, then learn from what you finish, \
             follow and mark with F as a favorite."
        } else {
            "Search and suggestions come from TMDB: Connect TMDB takes a free token. The \
             library, files, torrents and downloads work without one."
        };
        Some(
            div()
                .id("welcome")
                .key_context("Welcome")
                .track_focus(&welcome.focus)
                .role(Role::Group)
                .aria_label(SharedString::from(format!(
                    "Welcome, {name}. Choose genres you like. Arrows move, Space chooses, \
                     Enter finishes, Escape skips."
                )))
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
                .on_action(cx.listener(|this, _: &Leave, w, cx| this.focus_shelf(w, cx)))
                .flex()
                .flex_col()
                .gap_3()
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
                .child(
                    div()
                        .text_color(rgb(MUTED))
                        .max_w(px(720.))
                        .child(format!("Choose a few genres you like. {hint}")),
                )
                .child(genres)
                // Where playing comes from: what works at once, and where
                // more is added.
                .child(
                    div()
                        .id("welcome-sources-note")
                        .role(Role::Paragraph)
                        .aria_label(SOURCES_NOTE)
                        .text_color(rgb(MUTED))
                        .max_w(px(720.))
                        .child(SOURCES_NOTE),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            button_style(true)
                                .id("welcome-done")
                                .role(Role::Button)
                                .aria_label("Done")
                                .aria_keyshortcuts("Enter")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.finish_welcome(false, w, cx)),
                                )
                                .child("Done"),
                        )
                        .when(!tmdb, |row| {
                            row.child(
                                button_style(false)
                                    .id("welcome-connect")
                                    .role(Role::Button)
                                    .aria_label("Connect TMDB for search and suggestions")
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.connect_catalog(w, cx)),
                                    )
                                    .child("Connect TMDB…"),
                            )
                        })
                        .child(
                            crate::ui::style::button("welcome-sources", "Set up sources…", false)
                                .aria_label("Set up sources in Settings")
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.show_settings_at(
                                        crate::ui::settings::Category::Sources,
                                        w,
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            button_style(false)
                                .id("welcome-skip")
                                .role(Role::Button)
                                .aria_label("Skip")
                                .aria_keyshortcuts("Escape")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.finish_welcome(true, w, cx)),
                                )
                                .child("Skip"),
                        ),
                ),
        )
    }
}
