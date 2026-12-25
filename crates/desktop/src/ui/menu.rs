//! Context menus: right-click on a card or an episode, Shift+F10 or the
//! Menu key on the selected one, or the top bar's Add button. A menu takes
//! keyboard focus while open: arrows move, Enter chooses, Escape, Tab or a
//! click elsewhere closes it.

use gpui::{
    AnimationExt, AnyElement, Context, FocusHandle, KeyDownEvent, MouseButton, Pixels, Point, Role,
    SharedString, Window, anchored, deferred, div, prelude::*, px, rgb,
};

use torflix_store::What;

use crate::ui::card::MUTED;
use crate::ui::home::{Page, Shell};
use crate::ui::library::{Source, Work};
use crate::ui::style;
use crate::ui::taste::{TurnDown, rate_item};

/// What a menu item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    AddFiles,
    AddTorrent,
    /// Cards, by card ID.
    Play(u64),
    PlayFromStart(u64),
    Details(u64),
    Watched(u64, bool),
    ClearPosition(u64),
    Favorite(u64),
    Watchlist(u64),
    /// Open the rating menu for a card, or an episode by index.
    Rate(u64),
    RateEpisode(usize),
    /// What the rating menu chose; 0 takes the rating back.
    Rating(u8),
    Seen(bool),
    Stopped(bool),
    /// Take back that a title is not to be suggested.
    Unhide,
    Dismiss(u64),
    /// Why a suggestion is turned down.
    TurnDown(TurnDown),
    Download(u64),
    Correct(u64),
    /// Say which film or episode of the catalog it is.
    Match(u64),
    /// Discover's results, by position and the identity of the result
    /// there when the menu opened: results replaced since are not acted on.
    PlayResult(usize, u64),
    OpenResult(usize, u64),
    ChooseResultSource(usize, u64),
    RateResult(usize, u64),
    ChooseCardSource(u64),
    /// Episodes of the open series, by index into its catalog episodes.
    PlayEpisode(usize),
    EpisodeWatched(usize, bool),
    WatchedThrough(usize),
    SeasonWatched(u32, bool),
    DownloadEpisode(usize),
    /// What is offered of the season shown.
    DownloadSeason,
    /// The open film.
    PlayTitle,
    DownloadFilm,
    ChooseTitleSource,
    ChooseSource(usize),
}

#[derive(Clone)]
pub struct MenuItem {
    pub label: SharedString,
    pub hint: Option<&'static str>,
    pub command: Command,
}

impl MenuItem {
    pub fn new(
        label: impl Into<SharedString>,
        hint: Option<&'static str>,
        command: Command,
    ) -> Self {
        Self {
            label: label.into(),
            hint,
            command,
        }
    }
}

pub struct Menu {
    pub position: Point<Pixels>,
    pub items: Vec<MenuItem>,
    pub selected: usize,
    pub focus: FocusHandle,
    /// Where the keys go back to, and on which page; without it, to the
    /// page, whose selection is the item the menu was opened on.
    pub return_to: Option<(FocusHandle, Page)>,
}

impl Menu {
    /// The result of Discover's this menu is about, by identity.
    pub(crate) fn result(&self) -> Option<u64> {
        self.items.iter().find_map(|item| match item.command {
            Command::PlayResult(_, id)
            | Command::OpenResult(_, id)
            | Command::ChooseResultSource(_, id)
            | Command::RateResult(_, id) => Some(id),
            _ => None,
        })
    }

    /// The result this menu is about stands at `now`.
    pub(crate) fn result_moved(&mut self, now: usize) {
        for item in &mut self.items {
            if let Command::PlayResult(at, _)
            | Command::OpenResult(at, _)
            | Command::ChooseResultSource(at, _)
            | Command::RateResult(at, _) = &mut item.command
            {
                *at = now;
            }
        }
    }
}

/// The surface a menu's items lie on.
fn menu_frame() -> gpui::Div {
    div()
        .min_w(px(220.))
        .max_w(px(400.))
        .flex()
        .flex_col()
        .p_1()
        .rounded_lg()
        .bg(rgb(style::OVERLAY))
        .border_1()
        .border_color(rgb(style::HOVER))
        .shadow_lg()
        .text_sm()
}

/// How one item looks.
fn menu_row(item: &MenuItem, selected: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_4()
        .px_3()
        .py(px(7.))
        .rounded_md()
        .when(selected, |row| row.bg(rgb(style::HOVER)))
        .child(div().flex_1().child(item.label.clone()))
        .when_some(item.hint, |row, hint| {
            row.child(div().text_xs().text_color(rgb(MUTED)).child(hint))
        })
}

/// A closed menu as it stood: where, its items, and the highlighted one.
pub type MenuFace = (Point<Pixels>, Vec<MenuItem>, usize);

/// What a card offers. Items that cannot apply are left out.
/// `favorite` and `later`: its title is one, and is on the watchlist.
/// `rating`: what the viewer gave it.
pub fn card_items(work: &Work, favorite: bool, later: bool, rating: Option<u8>) -> Vec<MenuItem> {
    let card = work.id;
    let mut items = Vec::new();
    let resumes = work.played > 0. && !work.watched;
    let series_page = work.source.is_none()
        && work.open.as_ref().is_some_and(|o| {
            o.title.kind == torflix_core::catalog::TitleKind::Series && o.episode.is_none()
        });
    if work.source.is_some() || work.open.is_some() {
        let play = if series_page {
            "Open episodes"
        } else if resumes {
            "Resume"
        } else {
            "Play"
        };
        items.push(MenuItem::new(play, Some("Enter"), Command::Play(card)));
    }
    if resumes && work.source.is_some() {
        items.push(MenuItem::new(
            "Play from the beginning",
            None,
            Command::PlayFromStart(card),
        ));
    }
    if work.open.is_some() && !series_page {
        items.push(MenuItem::new("Details", Some("T"), Command::Details(card)));
        items.push(MenuItem::new(
            "Choose a source…",
            None,
            Command::ChooseCardSource(card),
        ));
    }
    if work.work.is_some() {
        items.push(if work.watched {
            MenuItem::new("Mark unwatched", Some("M"), Command::Watched(card, false))
        } else {
            MenuItem::new("Mark watched", Some("M"), Command::Watched(card, true))
        });
    }
    if work.work.is_some() && work.played > 0. {
        items.push(MenuItem::new(
            // It says what goes with it: the place it was left at.
            "Remove from Continue Watching and forget the place",
            None,
            Command::ClearPosition(card),
        ));
    }
    if work.open.as_ref().is_some_and(|o| o.title.tmdb_id != 0) {
        items.push(watchlist_item(card, later));
        items.push(MenuItem::new(
            if favorite {
                "Remove from favorites"
            } else {
                "Add to favorites"
            },
            Some("F"),
            Command::Favorite(card),
        ));
        items.push(rate_item(rating, Command::Rate(card)));
    }
    if work.suggestion {
        items.push(MenuItem::new(
            "Not for me…",
            Some("X"),
            Command::Dismiss(card),
        ));
    }
    // A local file is already offline.
    if work.work.is_some() && matches!(work.source, Some(Source::Torrent { .. })) {
        items.push(MenuItem::new(
            "Download for offline",
            Some("W"),
            Command::Download(card),
        ));
    }
    // A matched one is matched to another on the Correct page.
    if work.work.is_some() && work.source.is_some() && work.open.is_none() {
        items.push(MenuItem::new(
            "Match to a film or series…",
            None,
            Command::Match(card),
        ));
    }
    if work.work.is_some() && work.source.is_some() {
        items.push(MenuItem::new(
            "Correct title or source…",
            Some("E"),
            Command::Correct(card),
        ));
    }
    items
}

/// Keep a card's title for later, or no longer.
pub fn watchlist_item(card: u64, on: bool) -> MenuItem {
    MenuItem::new(
        if on {
            "Remove from watchlist"
        } else {
            "Add to watchlist"
        },
        Some("V"),
        Command::Watchlist(card),
    )
}

impl Shell {
    pub(crate) fn open_menu(
        &mut self,
        position: Point<Pixels>,
        items: Vec<MenuItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.menu = Some(Menu {
            position,
            items,
            selected: 0,
            focus,
            return_to: None,
        });
        cx.notify();
    }

    pub(crate) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            self.leave_menu(menu, window, cx);
            cx.notify();
        }
    }

    /// Give the keys back to what had them when `menu` opened, if that is
    /// still on screen; otherwise to the page.
    fn leave_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        match menu.return_to {
            Some((focus, page)) if page == self.page => focus.focus(window, cx),
            _ => self.restore_focus(window, cx),
        }
    }

    /// The menu of a Home card, at `position`.
    pub(crate) fn card_menu(
        &mut self,
        card: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((shelf, item)) = self.find(card) {
            self.select(shelf, item, window, cx);
        }
        let Some(work) = self.card(card) else {
            return;
        };
        let on = |marked: &std::collections::HashSet<_>| {
            let open = work.open.as_ref();
            open.is_some_and(|o| marked.contains(&o.title.key()))
        };
        let open = work.open.as_ref();
        let rating = open.and_then(|o| self.marks.rating(o.title.key(), None));
        let mut items = card_items(&work, on(&self.favorites), on(&self.watchlist), rating);
        // What is playing keeps its place until it stops.
        if self.session.as_ref().is_some_and(|s| s.card == card) {
            items.retain(|i| !matches!(i.command, Command::ClearPosition(_)));
        }
        self.open_menu(position, items, window, cx);
    }

    /// A card on Home or among Discover's suggestions.
    pub(crate) fn card(&self, card: u64) -> Option<Work> {
        self.find(card)
            .and_then(|(shelf, item)| self.shelves.get(shelf)?.works.get(item).cloned())
            .or_else(|| self.all_suggested.iter().find(|w| w.id == card).cloned())
            // An episode folded into its series' card still plays by id.
            .or_else(|| {
                self.shelves
                    .iter()
                    .flat_map(|shelf| &shelf.folded)
                    .find(|w| w.id == card)
                    .cloned()
            })
    }

    /// Select a Home card, then run an action that works on the selection.
    fn on_card(
        &mut self,
        card: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        match self.find(card) {
            Some((shelf, item)) => {
                self.select(shelf, item, window, cx);
                action(self, window, cx);
            }
            None => self.report("That title is no longer on Home".into(), cx),
        }
    }

    pub(crate) fn run_command(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A menu that leads to another opens it in its own place.
        let at = match &self.menu {
            Some(menu) => menu.position,
            None => gpui::point(px(200.), px(200.)),
        };
        // Focus goes back where the menu opened before the command moves it.
        match self.menu.take() {
            Some(menu) => self.leave_menu(menu, window, cx),
            None => self.restore_focus(window, cx),
        }
        match command {
            Command::Rate(card) => self.rate_card(card, at, window, cx),
            Command::RateEpisode(index) => self.rate_episode(index, at, window, cx),
            Command::Rating(rating) => self.mark_rated(What::Rating, u32::from(rating), window, cx),
            Command::Seen(on) => self.mark_rated(What::Seen, u32::from(on), window, cx),
            Command::Stopped(on) => self.mark_rated(What::Stopped, u32::from(on), window, cx),
            Command::Unhide => self.mark_rated(What::Hidden, 0, window, cx),
            Command::AddFiles => self.open_file(window, cx),
            Command::AddTorrent => self.show_import(window, cx),
            Command::Play(card) => {
                if let Some(work) = self.card(card) {
                    self.play_card(&work, window, cx);
                }
            }
            Command::PlayFromStart(card) => {
                if let Some(work) = self.card(card) {
                    self.play_from_start(&work, window, cx);
                }
            }
            Command::Details(card) => match self.card(card).and_then(|w| w.open) {
                Some(open) => self.open_card(open, false, window, cx),
                None => self.report("This title has no page".into(), cx),
            },
            Command::Watched(card, watched) => self.set_watched(card, watched, window, cx),
            Command::ClearPosition(card) => self.clear_position(card, window, cx),
            Command::Favorite(card) => {
                if let Some(open) = self.card(card).and_then(|w| w.open) {
                    let on = !self.favorites.contains(&open.title.key());
                    self.set_favorite(open.title, on, window, cx);
                }
            }
            Command::Watchlist(card) => {
                if let Some(open) = self.card(card).and_then(|w| w.open) {
                    self.toggle_watchlist(open.title, window, cx);
                }
            }
            Command::Dismiss(card) => self.on_card(card, window, cx, Self::dismiss_selected),
            Command::TurnDown(why) => self.turn_down(why, window, cx),
            Command::Download(card) => {
                self.on_card(card, window, cx, |this, _, cx| this.download_selected(cx))
            }
            Command::Correct(card) => self.on_card(card, window, cx, Self::correct_selected),
            Command::Match(card) => self.on_card(card, window, cx, Self::match_selected),
            Command::PlayResult(index, id)
            | Command::OpenResult(index, id)
            | Command::ChooseResultSource(index, id)
            | Command::RateResult(index, id)
                if self.result_identity(index) != Some(id) =>
            {
                self.report("The results changed. Choose the title again.".into(), cx)
            }
            Command::PlayResult(index, _) => self.activate_result(index, true, window, cx),
            Command::OpenResult(index, _) => self.activate_result(index, false, window, cx),
            Command::ChooseResultSource(index, _) => self.choose_result_source(index, window, cx),
            Command::RateResult(index, _) => {
                if let Some(title) = self.hit_title(index) {
                    let of = crate::ui::taste::Rated {
                        title,
                        episode: None,
                    };
                    self.rate(of, at, window, cx);
                }
            }
            Command::ChooseCardSource(card) => match self.card(card).and_then(|w| w.open) {
                Some(open) => self.choose_card_source(open, window, cx),
                None => self.report("This title has no page".into(), cx),
            },
            Command::PlayEpisode(index) => self.play_episode(index, window, cx),
            Command::EpisodeWatched(index, watched) => {
                self.mark_episode(index, watched, window, cx)
            }
            Command::WatchedThrough(index) => self.mark_through(index, window, cx),
            Command::SeasonWatched(season, watched) => {
                self.mark_season(season, watched, window, cx)
            }
            Command::DownloadEpisode(index) => self.download_episode(index, window, cx),
            Command::DownloadSeason => self.download_season(window, cx),
            Command::PlayTitle => self.play_title(window, cx),
            Command::DownloadFilm => self.download_film(window, cx),
            Command::ChooseTitleSource => self.choose_title_source(window, cx),
            Command::ChooseSource(index) => self.choose_episode_source(index, window, cx),
        }
        cx.notify();
    }

    fn menu_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        let count = menu.items.len();
        match event.keystroke.key.as_str() {
            "down" => menu.selected = (menu.selected + 1) % count,
            "up" => menu.selected = (menu.selected + count - 1) % count,
            "home" => menu.selected = 0,
            "end" => menu.selected = count - 1,
            "enter" | "space" => {
                let command = menu.items[menu.selected].command;
                self.run_command(command, window, cx);
            }
            "escape" | "tab" => self.close_menu(window, cx),
            // A letter shown beside an item chooses it, as it does outside.
            key => {
                let letter = menu.items.iter().find(|i| {
                    i.hint
                        .is_some_and(|h| h.len() == 1 && h.eq_ignore_ascii_case(key))
                });
                if let Some(item) = letter {
                    let command = item.command;
                    self.run_command(command, window, cx);
                }
            }
        }
        cx.notify();
    }

    /// The menu that has just closed, while it fades: a picture of it, out
    /// of the way of the keys and the pointer.
    fn menu_leaving(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(menu) = &self.menu {
            self.menu_was = Some((menu.position, menu.items.clone(), menu.selected));
            self.menu_gone = None;
            return None;
        }
        if let Some(was) = self.menu_was.take()
            && !cx.reduce_motion()
        {
            let gone = cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::ui::motion::LEAVE)
                    .await;
                let _ = this.update(cx, |shell, cx| {
                    shell.menu_gone = None;
                    cx.notify();
                });
            });
            self.menu_gone = Some((was, gone));
        }
        let ((position, items, selected), _) = self.menu_gone.as_ref()?;
        let list = menu_frame()
            .debug_selector(|| "menu-leaving".into())
            .children(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| menu_row(item, i == *selected)),
            );
        Some(
            deferred(
                anchored()
                    .position(*position)
                    .snap_to_window_with_margin(px(8.))
                    .child(list.with_animation(
                        "menu-out",
                        gpui::Animation::new(crate::ui::motion::LEAVE),
                        |list, gone| list.opacity((1. - gone).clamp(0., 1.)),
                    )),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// The open menu, drawn above the page, or the one just closed.
    pub(crate) fn menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(leaving) = self.menu_leaving(cx) {
            return Some(leaving);
        }
        let menu = self.menu.as_ref()?;
        let mut list = menu_frame()
            .id("menu")
            .role(Role::Menu)
            .aria_label("Actions")
            .track_focus(&menu.focus)
            .on_key_down(cx.listener(Self::menu_key))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
        for (i, item) in menu.items.iter().enumerate() {
            let selected = i == menu.selected;
            let command = item.command;
            list = list.child(
                menu_row(item, selected)
                    .id(("menu-item", i))
                    .role(Role::MenuItem)
                    .aria_label(item.label.clone())
                    .aria_selected(selected)
                    // Assistive technology follows the highlight.
                    .when(selected, |row| row.aria_active_descendant())
                    .when_some(item.hint, |row, hint| row.aria_keyshortcuts(hint))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(style::HOVER)))
                    .active(|s| s.bg(rgb(style::PRESSED)))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if let Some(menu) = this.menu.as_mut()
                            && menu.selected != i
                        {
                            menu.selected = i;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_command(command, window, cx)
                    })),
            );
        }
        let position = menu.position;
        Some(
            deferred(
                div()
                    .id("menu-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.close_menu(window, cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, window, cx| this.close_menu(window, cx)),
                    )
                    .child(
                        anchored()
                            .position(position)
                            .snap_to_window_with_margin(px(8.))
                            .child(crate::ui::motion::fade("menu-in", list)),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// Shift+F10 or the Menu key: the selected item's menu, beside it.
    pub(crate) fn menu_for_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = |bounds: Option<gpui::Bounds<Pixels>>| {
            bounds
                .map(|b| gpui::point(b.left() + px(24.), b.top() + px(24.)))
                .unwrap_or_else(|| gpui::point(px(200.), px(200.)))
        };
        match self.page {
            Page::Home => {
                let Some(work) = self.selected_work().cloned() else {
                    return;
                };
                let position = at(self.card_bounds.borrow().get(&work.id).copied());
                self.card_menu(work.id, position, window, cx);
            }
            Page::Discover => {
                let index = self.discover.selected;
                let position = at(self.card_bounds.borrow().get(&result_key(index)).copied());
                self.result_menu(index, position, window, cx);
            }
            Page::Title => {
                let Some(view) = self.discover.title.as_ref() else {
                    return;
                };
                if view.catalog.title.kind == torflix_core::catalog::TitleKind::Movie {
                    let position = at(self.card_bounds.borrow().get(&FILM_KEY).copied());
                    return self.film_menu(position, window, cx);
                }
                let Some(index) = view.episode else {
                    return;
                };
                let position = at(self.card_bounds.borrow().get(&episode_key(index)).copied());
                self.episode_menu(index, position, window, cx);
            }
            _ => {}
        }
    }
}

/// Where Discover's result `index` was laid out, among the card bounds.
pub fn result_key(index: usize) -> u64 {
    (1 << 62) | index as u64
}

/// Where the open film's poster was laid out, among the card bounds.
pub const FILM_KEY: u64 = 1 << 59;

/// Where episode `index` was laid out, among the card bounds.
pub fn episode_key(index: usize) -> u64 {
    (1 << 61) | index as u64
}
