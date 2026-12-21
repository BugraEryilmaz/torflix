//! A new profile's start: choose a few genres, or skip. Recommended then
//! starts from popular titles in those genres, and from what the profile
//! watches and likes as it goes. Shown on Home until chosen or skipped.

use gpui::{
    App, Context, FocusHandle, KeyBinding, Role, SharedString, Window, actions, div, prelude::*,
    rgb, rgba,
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
        let indexers = saved.torznab.len() + saved.feeds.len();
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
                    "Recommended starts from them, then learns from what you finish, follow \
                         and mark as a favorite."
                        .into(),
                ))
                .child(div().pl(gpui::rems(2.25)).child(genres))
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
                            button_style(false)
                                .flex_none()
                                .self_center()
                                .id("welcome-connect")
                                .role(Role::Button)
                                .aria_label("Connect TMDB for search and suggestions")
                                .on_click(cx.listener(|this, _, w, cx| this.connect_catalog(w, cx)))
                                .child("Connect TMDB…"),
                        )
                    }),
                )
                .child(
                    step(3, indexers > 0, "Where titles play from", sources).child(
                        crate::ui::style::button("welcome-sources", "Set up sources…", false)
                            .flex_none()
                            .self_center()
                            .aria_label("Set up sources in Settings")
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.show_settings_at(crate::ui::settings::Category::Sources, w, cx)
                            })),
                    ),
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
