//! Moving between pages. Pages reached from another are remembered, so Back
//! returns to where the viewer came from: Home → title → Back is Home, and
//! Discover → title → Back is the results as they were. Every page but the
//! player and the profile picker shares the top bar and a page header.

use gpui::{
    AnimationExt, AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, Role, SharedString,
    Window, div, prelude::*, px, rgb, rgba,
};

use crate::ui::card::{ACCENT, MUTED, SURFACE};
use crate::ui::home::{Page, Shell};
use crate::ui::menu::{Command, MenuItem};
use crate::ui::style;

/// Narrower than this, in rems, the top bar turns compact.
const COMPACT_REMS: f32 = 52.;
/// With something playing, the profile's name needs a bar this wide.
const NAMED_REMS: f32 = 72.;
/// Notices longer than this, in characters, take their own line.
const NOTICE_INLINE: usize = 60;

impl Shell {
    /// Make `page` current. Back from it leads to the page it was reached
    /// from. A page is never twice in the history: a revisited page leaves
    /// its old place there. Home leaves nothing behind.
    pub(crate) fn navigate(&mut self, page: Page) {
        self.menu = None;
        if page == self.page {
            return;
        }
        if self.page == Page::Player {
            // It is not seen leaving or letting go of a slider, and may be
            // elsewhere on coming back.
            self.chrome.pointer_left();
            self.chrome.scrub = None;
            self.chrome.volume_drag = None;
        }
        if self.page == Page::Player && self.trailer_plays() {
            // It does not play on behind another page.
            self.send(torflix_player::Action::Quit);
        }
        // Gone elsewhere while the next episode was being found: it is
        // not started behind the viewer's back. Its own page, opening
        // under the player's Up next to find a source, is not elsewhere.
        let finding = self.page == Page::Player && page == Page::Title && self.session.is_none();
        if page != Page::Player && !finding {
            self.handoff = false;
            self.holding = None;
            self.discover.picking = None;
            self.hold_here = false;
        }
        if self.page == Page::Home {
            self.note_shown();
        }
        // A title still opening belongs to the page it was asked on.
        self.discover.open_epoch += 1;
        if self.page == Page::Title && page != Page::Player {
            // A play request belongs to the title page it was made on:
            // leaving it any way but into the player drops the request.
            self.discover.stop_playing_on_activation();
        }
        self.history.retain(|p| *p != page);
        if self.page != Page::Profiles {
            self.history.retain(|p| *p != self.page);
            self.history.push(self.page);
        }
        if matches!(page, Page::Home | Page::Profiles) {
            self.history.clear();
        }
        // Home puts its cards in order as it comes up. While a title plays
        // it is not read again, and stays as it is.
        self.arranged = page == Page::Home && self.session.is_some();
        self.page = page;
    }

    fn available(&self, page: Page) -> bool {
        match page {
            Page::Player => self.session.is_some(),
            Page::Title => self.discover.title.is_some(),
            Page::Profiles => true,
            _ => self.profile.is_some(),
        }
    }

    /// The page Back leads to, taken off the history.
    pub(crate) fn previous(&mut self) -> Page {
        while let Some(page) = self.history.pop() {
            if self.available(page) {
                return page;
            }
        }
        if self.profile.is_some() {
            Page::Home
        } else {
            Page::Profiles
        }
    }

    /// The page Back would lead to, without leaving.
    fn back_target(&self) -> Page {
        self.history
            .iter()
            .rev()
            .copied()
            .find(|p| self.available(*p))
            .unwrap_or(if self.profile.is_some() {
                Page::Home
            } else {
                Page::Profiles
            })
    }

    /// What a page is called in "Back to …".
    pub(crate) fn page_name(&self, page: Page) -> SharedString {
        match page {
            Page::Home => "Home".into(),
            Page::Discover => "Discover".into(),
            Page::Title => self
                .discover
                .title
                .as_ref()
                .map(|t| SharedString::from(t.catalog.title.name.clone()))
                .unwrap_or_else(|| "Title".into()),
            Page::Player => "Player".into(),
            Page::Settings => "Settings".into(),
            Page::Import => "Add torrent".into(),
            Page::Downloads => "Downloads".into(),
            Page::Activity => "Activity".into(),
            Page::Shortcuts => "Shortcuts".into(),
            Page::Knowing => "Your taste".into(),
            Page::Profiles => "Profiles".into(),
        }
    }

    /// Back: to the page this one was reached from.
    pub(crate) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if self.page == Page::Player && self.trailer_plays() {
            // It stops, and its page comes back once it has.
            self.perform(torflix_player::Action::Quit, window, cx);
            return;
        }
        if self.page == Page::Import
            && let Some(cancel) = self.import.cancel.take()
        {
            cancel.cancel();
        }
        if self.page == Page::Title {
            // Leaving a title stops what it was starting.
            self.discover.cancel_adding();
            self.discover.search_generation += 1;
            // Nothing comes back to it once left this way.
            self.discover.title = None;
            // Opened from another title's page: back to that one.
            if self.discover.title_back() {
                self.discover.focus.focus(window, cx);
                self.load_following(cx);
                self.load_film(window, cx);
                cx.notify();
                return;
            }
        }
        match self.previous() {
            Page::Home => self.show_home(window, cx),
            Page::Profiles => self.show_profiles(window, cx),
            page => {
                if page == Page::Discover {
                    self.discover.status = SharedString::default();
                }
                self.return_to(page, window, cx);
            }
        }
        cx.notify();
    }

    /// Show a page left open again. What was watched since, or aired, changed
    /// how many episodes it says are left.
    pub(crate) fn return_to(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        match page {
            Page::Activity => self.reload_activity(false, cx),
            Page::Title => {
                self.load_following(cx);
                self.load_film(window, cx);
            }
            _ => {}
        }
        self.restore_focus(window, cx);
    }

    /// The bar at the top of every page but the player's.
    ///
    /// Below this width, in rems, the bar drops its wordmark and labels.
    /// The line of notice that was just cleared: it folds up as it fades,
    /// out of reach of the keys and the pointer.
    ///
    /// `line` is whether it has a line of its own, and not a place in the bar.
    fn notice_leaving(&mut self, line: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.notice.is_empty() {
            self.notice_was = Some((self.notice.clone(), self.page, line));
            self.notice_gone = None;
            return None;
        }
        // Another page has its own arrival.
        if let Some((was, page, line)) = self.notice_was.take()
            && page == self.page
            && !cx.reduce_motion()
        {
            let gone = cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::ui::motion::LEAVE)
                    .await;
                let _ = this.update(cx, |shell, cx| {
                    shell.notice_gone = None;
                    cx.notify();
                });
            });
            self.notice_gone = Some((was, line, gone));
        }
        let (was, line, _) = self.notice_gone.as_ref()?;
        if !line {
            // It fades where it stood, in the bar.
            return None;
        }
        let height = self.notice_height.get();
        Some(
            div()
                .debug_selector(|| "notice-leaving".into())
                .w_full()
                .overflow_hidden()
                .bg(rgb(style::ROW))
                .text_sm()
                .text_color(rgb(style::WARNING))
                .child(div().px_6().py_2().child(was.clone()))
                .with_animation(
                    "notice-out",
                    gpui::Animation::new(crate::ui::motion::LEAVE),
                    move |line, gone| {
                        let left = (1. - gone).clamp(0., 1.);
                        line.h(height * left).opacity(left)
                    },
                )
                .into_any_element(),
        )
    }

    pub(crate) fn nav_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        // Too narrow for every label: the wordmark goes and the buttons on
        // the right keep only their symbols.
        let compact = window.viewport_size().width / window.rem_size() < COMPACT_REMS;
        // What is playing takes room that the profile's name otherwise has:
        // its circle says enough, and a name cut to a letter says nothing.
        let named = !compact
            && (self.session.is_none()
                || window.viewport_size().width / window.rem_size() >= NAMED_REMS);
        // A title page belongs to the tab it was opened from.
        let current = match self.page {
            Page::Title => match self.back_target() {
                Page::Home => Page::Home,
                _ => Page::Discover,
            },
            page => page,
        };
        // Letters switch tabs from Home; H also comes home from the pages
        // that keep no text field. Elsewhere letters mean other things (S
        // chooses a source on a title page), so they are not announced.
        let letters = self.page == Page::Home;
        let home_key = matches!(self.page, Page::Activity | Page::Downloads | Page::Settings);
        let tab = |id: &'static str, text: &'static str, key: Option<&'static str>, page: Page| {
            let active = current == page;
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Tab)
                .aria_label(text)
                .aria_selected(active)
                .when_some(key, |t, key| t.aria_keyshortcuts(key))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(if compact { 8. } else { 12. }))
                .py(px(6.))
                .rounded_md()
                // Tab reaches every tab; Enter or Space opens it.
                .border_1()
                .border_color(gpui::transparent_black())
                .tab_index(0)
                .focus_visible(|s| s.border_color(rgb(style::FOCUS)))
                .cursor_pointer()
                .text_sm()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(rgb(if active { 0xffffff } else { MUTED }))
                .when(active, |t| t.bg(rgb(style::RAISED)))
                .hover(|s| s.bg(rgb(style::HOVER)).text_color(rgb(0xffffff)))
                .active(|s| s.bg(rgb(style::PRESSED)))
                .child(text)
        };
        let opening = self.opening();
        let playing = self.session.as_ref().map(|session| {
            let position = session.state.position.clone();
            let what = if position.is_empty() {
                session.title.to_string()
            } else {
                format!("{}  ·  {position}", session.title)
            };
            // What it is doing now, in a word and a sign.
            let (doing, sign) = match (opening, session.state.paused) {
                (true, _) => ("Opening", "…"),
                (false, true) => ("Paused:", "❚❚"),
                (false, false) => ("Playing", "▶"),
            };
            (doing, sign, what)
        });
        let profile = self
            .profile
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_default();
        // News the viewer has not seen yet: a dot on the Activity tab.
        let unread = if current == Page::Activity {
            0
        } else {
            self.activity.unread
        };
        let add_open = self
            .menu
            .as_ref()
            .and_then(|m| m.items.first())
            .is_some_and(|i| matches!(i.command, Command::AddFiles));
        // A long notice gets a line of its own under the bar, where it can
        // wrap, rather than an ellipsis before its remedy.
        // A failed play: Try again beside it, the engine's words behind
        // Details.
        let failure = self
            .failure
            .as_ref()
            .filter(|f| f.notice == self.notice)
            .map(|f| {
                let shown = self.notice.to_lowercase();
                let more = !shown.contains(
                    f.detail
                        .trim()
                        .trim_end_matches('.')
                        .to_lowercase()
                        .as_str(),
                );
                (f.retry.clone(), more.then(|| f.detail.clone()), f.open)
            });
        let long = self.notice.chars().count() > NOTICE_INLINE || compact || failure.is_some();
        let notice = self.notice.clone();
        let leaving = self.notice_leaving(long, cx);
        let fading = self
            .notice_gone
            .as_ref()
            .and_then(|(was, line, _)| (!line).then(|| was.clone()));
        let notice_height = self.notice_height.clone();
        let bar = div()
            .id("top-bar")
            .role(Role::Navigation)
            .aria_label("Pages")
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px(px(if compact { 12. } else { 24. }))
            .py_3()
            .border_b_1()
            .border_color(rgb(SURFACE))
            .when(!compact, |bar| {
                bar.child(
                    div()
                        .id("brand")
                        .role(Role::Heading)
                        .aria_level(1)
                        .aria_label("Torflix")
                        .mr_4()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(ACCENT))
                        .child("Torflix"),
                )
            })
            .child(
                div()
                    .id("tabs")
                    .role(Role::TabList)
                    .aria_label("Pages")
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        tab("tab-home", "Home", home_key.then_some("H"), Page::Home)
                            .on_click(cx.listener(|this, _, w, cx| this.show_home_fresh(w, cx))),
                    )
                    .child(
                        tab(
                            "tab-discover",
                            "Discover",
                            letters.then_some("D"),
                            Page::Discover,
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.show_discover(w, cx))),
                    )
                    .child(
                        tab(
                            "tab-downloads",
                            "Downloads",
                            letters.then_some("G"),
                            Page::Downloads,
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.show_downloads(w, cx))),
                    )
                    .child(
                        tab(
                            "tab-activity",
                            "Activity",
                            letters.then_some("A"),
                            Page::Activity,
                        )
                        .when(unread > 0, |tab| {
                            tab.aria_label(SharedString::from(format!("Activity, {unread} new")))
                                .child(
                                    div()
                                        .debug_selector(|| "activity-unread".into())
                                        .flex_none()
                                        .size(px(7.))
                                        .rounded_full()
                                        .bg(rgb(ACCENT)),
                                )
                        })
                        .on_click(cx.listener(|this, _, w, cx| this.show_activity(w, cx))),
                    )
                    .child(
                        tab(
                            "tab-settings",
                            "Settings",
                            letters.then_some("S"),
                            Page::Settings,
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.show_settings(w, cx))),
                    ),
            )
            .child(
                div()
                    .id("notice")
                    // One with a line of its own is said there.
                    .when(!long && !self.notice.is_empty(), |slot| {
                        slot.role(Role::Status).aria_label(self.notice.clone())
                    })
                    .flex_1()
                    .when_some(fading, |slot, was| {
                        slot.min_w(px(40.)).px_3().child(
                            div()
                                .debug_selector(|| "notice-short-leaving".into())
                                .truncate()
                                .child(was)
                                .with_animation(
                                    "notice-short-out",
                                    gpui::Animation::new(crate::ui::motion::LEAVE),
                                    |words, gone| words.opacity((1. - gone).clamp(0., 1.)),
                                ),
                        )
                    })
                    // No room is kept for what is not said here.
                    .when(!long && !self.notice.is_empty(), |slot| {
                        slot.min_w(px(40.)).px_3()
                    })
                    .truncate()
                    .text_sm()
                    .text_color(rgb(style::WARNING))
                    .when(!long && !self.notice.is_empty(), |slot| {
                        // Each new one eases in, as the full line does.
                        slot.child(crate::ui::motion::fade(
                            SharedString::from(format!("notice-in-{}", self.notice)),
                            div()
                                .debug_selector(|| "notice-short".into())
                                .truncate()
                                .child(match under_way(&self.notice) {
                                    true => crate::ui::motion::waiting(
                                        "notice-ring",
                                        div().truncate().child(self.notice.clone()),
                                        0xffffff,
                                    )
                                    .into_any_element(),
                                    false => self.notice.clone().into_any_element(),
                                }),
                        ))
                    }),
            )
            .when_some(playing, |bar, (doing, sign, playing)| {
                let stops = SharedString::from(format!("Stop {playing}"));
                bar.child(
                    style::tabbable(div().id("now-playing").border_1().border_color(rgba(0)))
                        .debug_selector(|| "now-playing".into())
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!(
                            "{doing} {playing}. Show the player"
                        )))
                        .aria_keyshortcuts("C")
                        // Its name in full, which a narrow window cuts.
                        .tooltip(crate::ui::style::tip(playing.clone()))
                        .max_w(px(320.))
                        .truncate()
                        .rounded_full()
                        .px_3()
                        .py(px(6.))
                        .mr_1()
                        .bg(rgb(style::RAISED))
                        .hover(|s| s.bg(rgb(style::HOVER)))
                        .active(|s| s.bg(rgb(style::PRESSED)))
                        .cursor_pointer()
                        .text_sm()
                        .on_click(cx.listener(|this, _, window, cx| this.show_controls(window, cx)))
                        .child(format!("{sign}  {playing}")),
                )
                // Done watching: it stops from any page, its place kept.
                .child(
                    style::tabbable(div().id("now-stop").border_1().border_color(rgba(0)))
                        .debug_selector(|| "now-stop".into())
                        .role(Role::Button)
                        .aria_label(stops)
                        .tooltip(crate::ui::style::tip("Stop"))
                        .flex_none()
                        .mr_2()
                        .p(px(8.))
                        .rounded_full()
                        .bg(rgb(style::RAISED))
                        .hover(|s| s.bg(rgb(style::HOVER)))
                        .active(|s| s.bg(rgb(style::PRESSED)))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.send(torflix_player::Action::Quit);
                            // The button goes with what it stops.
                            this.restore_focus(window, cx);
                        }))
                        .child(crate::ui::icons::icon(
                            crate::ui::icons::Icon::Stop,
                            12.,
                            0xf4f3ff,
                        )),
                )
            })
            .child(
                style::button("add-menu", "", false)
                    .child(if compact {
                        crate::ui::icons::icon(crate::ui::icons::Icon::Plus, 16., 0xf4f3ff)
                            .into_any_element()
                    } else {
                        style::labelled(crate::ui::icons::Icon::Plus, "Add", 0xf4f3ff)
                            .into_any_element()
                    })
                    .aria_label("Add files or a torrent")
                    .aria_expanded(add_open)
                    .debug_selector(|| "add-menu".into())
                    .text_sm()
                    // Activated from the keyboard or assistive technology,
                    // where no mouse button went down.
                    .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                        if !matches!(event, gpui::ClickEvent::Mouse(_)) {
                            this.add_menu(event.position(), window, cx)
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.add_menu(event.position, window, cx)
                        }),
                    ),
            )
            .child(
                // The profile's initial in a circle, as on the profile page,
                // and its name while there is room.
                style::button("profile", "", false)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "profile-initial".into())
                            .flex_none()
                            .size(px(22.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(0x5b3f8a))
                            .text_color(rgb(0xffffff))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .child(profile.chars().take(1).collect::<String>().to_uppercase()),
                    )
                    .when(named, |button| {
                        button.child(div().min_w_0().truncate().child(profile.to_string()))
                    })
                    .aria_label(SharedString::from(format!(
                        "Profile {profile}. Switch profile"
                    )))
                    .aria_keyshortcuts("P")
                    .when(!named, |button| {
                        button.tooltip(style::tip(format!("{profile}. Switch profile")))
                    })
                    .debug_selector(|| "profile".into())
                    .ml_1()
                    .max_w(px(200.))
                    .truncate()
                    .text_sm()
                    .on_click(cx.listener(|this, _, window, cx| this.show_profiles(window, cx))),
            );
        let bottom = self.header_bottom.clone();
        div()
            .id("header")
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                gpui::canvas(
                    move |bounds: gpui::Bounds<gpui::Pixels>, _, _| bottom.set(bounds.bottom()),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(bar)
            .children(leaving)
            .when(long && !notice.is_empty(), |header| {
                header.child(crate::ui::motion::fade(
                    "notice-in",
                    div()
                        .id("notice-line")
                        .debug_selector(|| "notice-line".into())
                        .role(Role::Status)
                        .aria_label(notice.clone())
                        .relative()
                        .child(
                            gpui::canvas(
                                move |area: gpui::Bounds<gpui::Pixels>, _, _| {
                                    notice_height.set(area.size.height)
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                        .w_full()
                        .px_6()
                        .py_2()
                        .bg(rgb(style::ROW))
                        .text_sm()
                        .text_color(rgb(style::WARNING))
                        .when(failure.is_none(), |line| {
                            line.child(match under_way(&notice) {
                                true => crate::ui::motion::waiting(
                                    "notice-line-ring",
                                    notice.clone(),
                                    0xffffff,
                                )
                                .into_any_element(),
                                false => notice.clone().into_any_element(),
                            })
                        })
                        .when_some(failure, |line, (retry, detail, open)| {
                            use crate::ui::home::Retry;
                            // A saved torrent that failed can be swapped for
                            // another source of the same title.
                            let swap = match &retry {
                                Retry::Play(card) => self.card(*card).filter(|w| {
                                    w.open.is_some()
                                        && matches!(
                                            w.source,
                                            Some(crate::ui::library::Source::Torrent { .. })
                                        )
                                }),
                                _ => None,
                            }
                            .map(|w| (w.id, detail.clone().unwrap_or_default()));
                            let show = match &retry {
                                Retry::AddedSeveral(first) => Some(*first),
                                _ => None,
                            };
                            // A local file that failed can be pointed at
                            // where it is now.
                            let locate = match &retry {
                                Retry::Play(card) => self
                                    .card(*card)
                                    .filter(|w| {
                                        matches!(
                                            w.source,
                                            Some(crate::ui::library::Source::File(_))
                                        )
                                    })
                                    .and_then(|w| w.work),
                                _ => None,
                            };
                            let action = match &retry {
                                Retry::Play(_) => Some(("Try again", "Try playing it again")),
                                Retry::Download(_) => {
                                    Some(("Try again", "Try playing the download again"))
                                }
                                Retry::Search => Some(("Try again", "Search again")),
                                Retry::Genre(_) => Some(("Try again", "Ask for the genre again")),
                                Retry::Import(_) => Some(("Try again", "Open the torrent again")),
                                Retry::OpenHit(_, play) | Retry::OpenCard(_, play) => Some((
                                    "Try again",
                                    if *play {
                                        "Try playing it again"
                                    } else {
                                        "Try opening it again"
                                    },
                                )),
                                Retry::SaveImport => Some(("Try again", "Try adding it again")),
                                Retry::SaveTitle => Some(("Try again", "Save the title again")),
                                Retry::Reload => Some(("Try again", "Read it again")),
                                Retry::Browser(_) => Some((
                                    "Open in browser",
                                    "Open the trailer on YouTube, in your browser",
                                )),
                                Retry::Accounts => {
                                    Some(("Open Settings", "Open the TMDB token in Settings"))
                                }
                                Retry::Downloads => Some(("Open Downloads", "Open Downloads")),
                                Retry::Added(_) => Some(("▶ Play", "Play the file just added")),
                                Retry::AddedSeveral(_) => {
                                    Some(("▶ Play", "Play the first of the files just added"))
                                }
                                Retry::ShowHome(_) => {
                                    Some(("Show on Home", "Show what was added on Home"))
                                }
                                Retry::Nothing => None,
                            }
                            .map(|(label, said)| {
                                (SharedString::from(label), SharedString::from(said))
                            });
                            // Of several files added, the one it starts.
                            let action = match &retry {
                                Retry::AddedSeveral(first) => match self.card(*first) {
                                    Some(card) => Some((
                                        format!("▶ Play “{}”", shortened(&card.title, 32)).into(),
                                        format!(
                                            "Play {}, the first of the files just added",
                                            card.title
                                        )
                                        .into(),
                                    )),
                                    None => action,
                                },
                                _ => action,
                            };
                            line.flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_3()
                                        .child(div().flex_1().min_w(px(200.)).child(notice.clone()))
                                        .when_some(action, |row, (label, said)| {
                                            row.child(
                                                style::tab_button("failure-retry", &label, true)
                                                    .debug_selector(|| "failure-retry".into())
                                                    .aria_label(said)
                                                    .text_sm()
                                                    .on_click(cx.listener(
                                                        move |this, _, w, cx| {
                                                            this.retry(retry.clone(), w, cx)
                                                        },
                                                    )),
                                            )
                                        })
                                        .when_some(show, |row, first| {
                                            row.child(
                                                style::tab_button(
                                                    "added-show",
                                                    "Show on Home",
                                                    false,
                                                )
                                                .debug_selector(|| "added-show".into())
                                                .aria_label("Show what was added on Home")
                                                .text_sm()
                                                .on_click(cx.listener(move |this, _, w, cx| {
                                                    this.retry(Retry::ShowHome(first), w, cx)
                                                })),
                                            )
                                        })
                                        .when_some(locate, |row, work| {
                                            row.child(
                                                style::tab_button(
                                                    "failure-locate",
                                                    "Locate the file…",
                                                    false,
                                                )
                                                .debug_selector(|| "failure-locate".into())
                                                .aria_label("Locate the file where it is now")
                                                .aria_keyshortcuts("E")
                                                .text_sm()
                                                .on_click(cx.listener(move |this, _, w, cx| {
                                                    this.locate_work(work, w, cx)
                                                })),
                                            )
                                        })
                                        .when_some(swap, |row, (card, error)| {
                                            row.child(
                                                style::tab_button(
                                                    "failure-swap",
                                                    "Find another source",
                                                    false,
                                                )
                                                .debug_selector(|| "failure-swap".into())
                                                .aria_label("Find another source for it")
                                                .aria_keyshortcuts("E")
                                                .text_sm()
                                                .on_click(cx.listener(move |this, _, w, cx| {
                                                    this.failure = None;
                                                    this.notice = SharedString::default();
                                                    this.replace_source(card, &error, w, cx)
                                                })),
                                            )
                                        })
                                        .when(detail.is_some(), |row| {
                                            row.child(
                                                style::tab_button(
                                                    "failure-details",
                                                    if open { "Hide details" } else { "Details" },
                                                    false,
                                                )
                                                .debug_selector(|| "failure-details".into())
                                                .aria_expanded(open)
                                                .text_sm()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(f) = this.failure.as_mut() {
                                                        f.open = !f.open;
                                                    }
                                                    cx.notify();
                                                })),
                                            )
                                        }),
                                )
                                .when_some(detail.filter(|_| open), |line, detail| {
                                    line.child(
                                        div()
                                            .id("failure-detail")
                                            .role(Role::Paragraph)
                                            .aria_label(SharedString::from(detail.clone()))
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child(detail),
                                    )
                                })
                        }),
                ))
            })
    }

    /// The action beside a failure.
    pub(crate) fn retry(
        &mut self,
        retry: crate::ui::home::Retry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::home::Retry;
        self.failure = None;
        self.notice = SharedString::default();
        match retry {
            Retry::ShowHome(card) => {
                self.show_home(window, cx);
                if let Some((shelf, item)) = self.find(card) {
                    self.select(shelf, item, window, cx);
                }
            }
            Retry::Play(card) | Retry::Added(card) | Retry::AddedSeveral(card) => {
                match self.card(card) {
                    Some(found) => self.play_card(&found, window, cx),
                    None => self.report("That title is no longer in the library".into(), cx),
                }
            }
            Retry::Download(id) => self.play_download(id, window, cx),
            Retry::Search => self.search_titles(window, cx),
            Retry::Genre(genre) => {
                if self.page != Page::Discover {
                    self.show_discover(window, cx);
                }
                self.choose_genre(Some(genre), window, cx)
            }
            Retry::Import(input) => self.resolve_input(input, window, cx),
            Retry::OpenHit(hit, play) => {
                if play {
                    self.hold_opening(hit.name.clone(), window, cx);
                }
                self.look_up(*hit, play, window, cx)
            }
            Retry::OpenCard(open, play) => self.open_card(*open, play, window, cx),
            Retry::SaveImport => self.confirm_import(window, cx),
            Retry::SaveTitle => self.save_title(window, cx),
            Retry::Reload => {
                self.refresh(None, window, cx);
                match self.page {
                    Page::Activity => self.reload_activity(false, cx),
                    Page::Downloads => self.reload_downloads(cx),
                    _ => {}
                }
            }
            Retry::Browser(address) => {
                cx.open_url(&address);
                // The button goes, and the page has the keys again.
                self.restore_focus(window, cx);
            }
            Retry::Accounts => self.connect_catalog(window, cx),
            Retry::Downloads => self.show_downloads(window, cx),
            Retry::Nothing => {}
        }
        cx.notify();
    }

    /// Say what went wrong in a plain sentence, with `retry` beside it and
    /// what the engine said behind Details.
    pub(crate) fn fail(
        &mut self,
        said: String,
        retry: crate::ui::home::Retry,
        detail: String,
        cx: &mut Context<Self>,
    ) {
        self.notice = said.into();
        self.failure = Some(crate::ui::home::Failure {
            notice: self.notice.clone(),
            retry,
            detail,
            open: false,
        });
        cx.notify();
    }

    pub(crate) fn add_menu(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Closed without a choice, the keys go back to what had them.
        let before = match self.menu.as_ref() {
            Some(open) => open.return_to.clone(),
            None => window.focused(cx).map(|f| (f, self.page)),
        };
        self.open_menu(
            position,
            vec![
                MenuItem::new("Add files…", Some("O"), Command::AddFiles),
                MenuItem::new(
                    "Add a torrent or magnet link…",
                    Some("I"),
                    Command::AddTorrent,
                ),
            ],
            window,
            cx,
        );
        if let Some(menu) = self.menu.as_mut() {
            menu.return_to = before;
        }
    }

    /// Back, the page's heading and its status line. A page with a tab of
    /// its own shows Back only when it was reached from a title or the
    /// player: between tabs the tabs are the way back, and Escape still is.
    pub(crate) fn page_header(
        &mut self,
        id: &'static str,
        heading: SharedString,
        status: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let target = self.back_target();
        let to = self.page_name(target);
        let tabbed = matches!(
            self.page,
            Page::Discover | Page::Downloads | Page::Activity | Page::Settings
        );
        // Setting up a new profile: the way back to its steps stays in sight.
        let setting_up =
            self.welcome.is_some() && self.page == Page::Settings && target == Page::Home;
        let to = if setting_up { "Setup".into() } else { to };
        let back = !tabbed || setting_up || matches!(target, Page::Title | Page::Player);
        // A status too long for the room beside the heading takes a line
        // of its own below it and wraps there, never cut.
        let said = !status.is_empty();
        div()
            .flex()
            .flex_wrap()
            .flex_none()
            .items_center()
            .gap_x_4()
            .gap_y_1()
            .px_6()
            .pt_5()
            .pb_2()
            .when(back, |header| {
                header.child(
                    style::button(
                        SharedString::from(format!("{id}-back")),
                        &format!("‹ {to}"),
                        false,
                    )
                    .aria_label(SharedString::from(format!("Back to {to}")))
                    .debug_selector(move || format!("{id}-back"))
                    .aria_keyshortcuts("Escape")
                    .max_w(px(240.))
                    .truncate()
                    .text_sm()
                    .on_click(cx.listener(|this, _, w, cx| this.go_back(w, cx))),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("{id}-heading")))
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label(heading.clone())
                    .min_w_0()
                    .max_w(px(720.))
                    .truncate()
                    .text_2xl()
                    .font_weight(FontWeight::BOLD)
                    .child(heading),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}-status")))
                    .debug_selector(move || format!("{id}-status"))
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .flex_1()
                    .when(said, |line| line.min_w(gpui::rems(18.)))
                    .text_sm()
                    .text_color(rgb(style::WARNING))
                    .child(match under_way(&status) {
                        true => crate::ui::motion::waiting("status-ring", status, 0xffffff)
                            .into_any_element(),
                        false => status.into_any_element(),
                    }),
            )
    }
}

/// `text`, cut to `most` characters where it is longer.
fn shortened(text: &str, most: usize) -> String {
    match text.chars().count() > most {
        true => {
            let kept: String = text.chars().take(most - 1).collect();
            format!("{}…", kept.trim_end())
        }
        false => text.to_owned(),
    }
}

/// A line that says something is being done, for as long as it is.
fn under_way(line: &str) -> bool {
    ["Opening ", "Finding ", "Stopping "]
        .iter()
        .any(|start| line.starts_with(start))
}
