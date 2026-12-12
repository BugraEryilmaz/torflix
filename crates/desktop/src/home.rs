//! The root view. It owns the Home shelves, the playback session and the
//! player page. libmpv runs on a worker and presents into a native surface
//! inside this window (see `video`). This view lays that surface out, sends
//! commands and reads snapshots.

use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use gpui::{
    App, Context, FocusHandle, FontWeight, KeyBinding, Orientation, Role, ScrollHandle,
    SharedString, Task, Window, actions, canvas, div, point, prelude::*, px, rgb,
};
use torflix_player::{Action, Snapshot};

use crate::card::{ACCENT, CARD_HEIGHT, CARD_WIDTH, GAP, MUTED, PosterCard, STRIDE, SURFACE};
use crate::library::{ShelfData, Work};
use crate::poster::Posters;
use crate::video;
use crate::{Config, is_torrent};

actions!(
    torflix,
    [
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectFirst,
        SelectLast,
        PlaySelected,
        FocusNext,
        FocusPrevious,
        ShowControls,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let home = Some("Home");
    cx.bind_keys([
        KeyBinding::new("left", SelectLeft, home),
        KeyBinding::new("right", SelectRight, home),
        KeyBinding::new("up", SelectUp, home),
        KeyBinding::new("down", SelectDown, home),
        KeyBinding::new("home", SelectFirst, home),
        KeyBinding::new("end", SelectLast, home),
        KeyBinding::new("enter", PlaySelected, home),
        KeyBinding::new("space", PlaySelected, home),
        KeyBinding::new("tab", FocusNext, home),
        KeyBinding::new("shift-tab", FocusPrevious, home),
        KeyBinding::new("c", ShowControls, home),
    ]);
}

pub struct Shelf {
    title: &'static str,
    pub(crate) works: Vec<Work>,
    selected: usize,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl Shelf {
    /// Left edge of the viewport and its width, in content pixels.
    fn viewport(&self) -> (f32, f32) {
        viewport(&self.scroll)
    }

    fn scroll_to(&self, left: f32) {
        let max = (self.works.len() as f32 * STRIDE - GAP - self.viewport().1).max(0.);
        self.scroll
            .set_offset(point(px(-left.clamp(0., max)), px(0.)));
    }

    /// Scroll the least distance that shows the whole selected card.
    fn reveal(&self) {
        let (left, width) = self.viewport();
        if width <= 0. {
            return;
        }
        let card = self.selected as f32 * STRIDE;
        if card < left {
            self.scroll_to(card);
        } else if card + CARD_WIDTH > left + width {
            self.scroll_to(card + CARD_WIDTH - width);
        }
    }
}

/// Left edge of a shelf's viewport and its width, in content pixels.
fn viewport(scroll: &ScrollHandle) -> (f32, f32) {
    (
        -f32::from(scroll.offset().x),
        f32::from(scroll.bounds().size.width),
    )
}

#[derive(PartialEq)]
pub enum Page {
    Home,
    Player,
}

pub struct Session {
    pub actions: mpsc::Sender<Action>,
    pub state: Snapshot,
    pub shelf: usize,
    pub item: usize,
}

enum Event {
    Snapshot(Box<Snapshot>),
    Ended(Option<String>),
}

/// Scrolls the large shelf every frame and reports frame pacing.
struct Bench {
    /// The shelf it scrolls. Focus decides `current`, so keep it here.
    shelf: usize,
    /// Pixels scrolled, to show the bench moved the shelf.
    scrolled: f32,
    until: Instant,
    last: Option<Instant>,
    intervals: Vec<f32>,
    renders: Vec<f32>,
}

pub struct Shell {
    pub(crate) shelves: Vec<Shelf>,
    current: usize,
    pub(crate) page: Page,
    pub(crate) session: Option<Session>,
    pub(crate) posters: Posters,
    pub(crate) notice: SharedString,
    pub(crate) player_focus: FocusHandle,
    /// The native surface libmpv presents into, or why there is none.
    pub(crate) video: Result<Rc<video::Host>, String>,
    /// Whether the framing and diagnostics panel is open.
    pub(crate) details: bool,
    /// In fullscreen, the control bar shows until this moment.
    pub(crate) bar_until: Option<Instant>,
    pub(crate) bar_task: Option<Task<()>>,
    page_scroll: ScrollHandle,
    config: Arc<Config>,
    quitting: bool,
    /// Quit when this session ends: the probe's timed runs use it.
    quit_after_play: bool,
    started: Instant,
    bench: Option<Bench>,
}

impl Shell {
    pub fn new(
        data: Vec<ShelfData>,
        config: Arc<Config>,
        artwork_delay: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shelves: Vec<Shelf> = data
            .into_iter()
            .enumerate()
            .map(|(i, data)| Shelf {
                title: data.title,
                works: data.works,
                selected: 0,
                scroll: ScrollHandle::new(),
                focus: cx.focus_handle().tab_stop(true).tab_index(i as isize),
            })
            .collect();
        shelves[0].focus.focus(window, cx);
        let video = video::Host::new(window, cx).map(Rc::new);
        if let Err(error) = &video {
            eprintln!("No video surface: {error}");
        }
        Self {
            shelves,
            current: 0,
            page: Page::Home,
            session: None,
            posters: Posters::new(artwork_delay),
            notice: SharedString::default(),
            player_focus: cx.focus_handle(),
            video,
            details: false,
            bar_until: None,
            bar_task: None,
            page_scroll: ScrollHandle::new(),
            config,
            quitting: false,
            quit_after_play: false,
            started: Instant::now(),
            bench: None,
        }
    }

    pub fn bench(&mut self, seconds: f64) {
        self.current = self.shelves.len() - 1;
        self.page_scroll.scroll_to_item(self.current);
        self.bench = Some(Bench {
            shelf: self.current,
            scrolled: 0.,
            until: Instant::now() + Duration::from_secs_f64(seconds),
            last: None,
            intervals: Vec::new(),
            renders: Vec::new(),
        });
    }

    /// Play the first card and quit when it ends, as the earlier probes did.
    pub fn play_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_after_play = true;
        self.play(0, 0, window, cx);
    }

    fn select(&mut self, shelf: usize, item: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.shelves.get_mut(shelf) else {
            return;
        };
        if target.works.is_empty() {
            return;
        }
        target.selected = item.min(target.works.len() - 1);
        target.reveal();
        target.focus.focus(window, cx);
        self.current = shelf;
        self.page_scroll.scroll_to_item(shelf);
        cx.notify();
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let shelf = &self.shelves[self.current];
        let item = shelf.selected.saturating_add_signed(delta);
        self.select(self.current, item, window, cx);
    }

    /// Move to another shelf, keeping the selection at the same screen column.
    fn change_shelf(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self
            .current
            .checked_add_signed(delta)
            .filter(|n| *n < self.shelves.len())
        else {
            return;
        };
        let from = &self.shelves[self.current];
        let column = from.selected as f32 * STRIDE - from.viewport().0;
        let (left, _) = self.shelves[next].viewport();
        let item = ((column + left + CARD_WIDTH / 2.) / STRIDE).max(0.) as usize;
        self.select(next, item, window, cx);
    }

    fn activate(&mut self, shelf: usize, item: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.select(shelf, item, window, cx);
        self.play(shelf, item, window, cx);
    }

    fn play(&mut self, shelf: usize, item: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(work) = self.shelves.get(shelf).and_then(|s| s.works.get(item)) else {
            return;
        };
        if self.session.is_some() {
            self.notice = "Stop the current title before playing another".into();
            self.show_controls(window, cx);
            return;
        }
        let Some(input) = work.input.clone() else {
            self.notice = format!("“{}” is a sample card with no source", work.title).into();
            cx.notify();
            return;
        };
        let host = match &self.video {
            Ok(host) => host.id(),
            Err(error) => {
                self.notice = format!("Cannot play here: {error}").into();
                cx.notify();
                return;
            }
        };
        // Resume unless the title was nearly finished.
        let start = match work.progress() {
            Some(p) if p < 0.95 => work.played,
            _ => 0.,
        };
        let (actions, receive) = mpsc::channel();
        let (send, events) = async_channel::bounded(4);
        let config = self.config.clone();
        thread::spawn(move || {
            if is_torrent(&input) {
                let _ = send.try_send(Event::Snapshot(Box::new(Snapshot {
                    notice: "Opening the torrent and checking cached pieces".into(),
                    ..Default::default()
                })));
            }
            let result = crate::open(&input, &config).and_then(|(source, engine)| {
                // SAFETY: The host surface belongs to `Shell`, which lives as long
                // as the window. Quitting waits for this session to end first.
                let result = unsafe {
                    torflix_player::play(source, start, host, receive, |state| {
                        let _ = send.try_send(Event::Snapshot(Box::new(state)));
                    })
                };
                if let Some((engine, cache)) = engine {
                    // Release the entry, then return idle usage to the target.
                    drop(engine);
                    match cache.trim() {
                        Ok(kept) => println!("Cache trimmed to {} MiB", kept >> 20),
                        Err(e) => eprintln!("Cache trim failed: {e}"),
                    }
                }
                result
            });
            // libmpv is destroyed by now and has left the host surface.
            let _ = send.send_blocking(Event::Ended(result.err()));
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let handled =
                    this.update_in(cx, |shell, window, cx| shell.handle(event, window, cx));
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
        self.session = Some(Session {
            actions,
            state: Snapshot::default(),
            shelf,
            item,
        });
        self.notice = SharedString::default();
        self.show_controls(window, cx);
    }

    fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Snapshot(state) => {
                let state = *state;
                #[cfg(target_os = "macos")]
                let state = Snapshot {
                    display: self
                        .video
                        .as_ref()
                        .ok()
                        .and_then(|host| host.display())
                        .unwrap_or_else(|| {
                            if state.time.is_some() {
                                // Playing, but not into the host view.
                                "Video is not embedded: this libmpv ignores wid. \
                                 Build it with tools/mpv-macos/build.sh."
                                    .into()
                            } else {
                                "Metal output unknown".into()
                            }
                        }),
                    ..state
                };
                println!(
                    "{:.1} | {} | {} | {} | {} | {} | {:?} {} | {} | {}",
                    self.started.elapsed().as_secs_f64(),
                    state.position,
                    state.transfer,
                    state.source,
                    state.renderer,
                    state.timing,
                    state.framing,
                    state.notice,
                    state.mapping,
                    state.display.replace('\n', "  ")
                );
                let Some(session) = &mut self.session else {
                    return;
                };
                // Live progress on the card, even while Home is showing.
                let work = &mut self.shelves[session.shelf].works[session.item];
                if let Some(time) = state.time {
                    work.played = time;
                }
                if state.duration.is_some() {
                    work.duration = state.duration;
                }
                session.state = state;
            }
            Event::Ended(error) => {
                let Some(session) = self.session.take() else {
                    return;
                };
                if let Some(error) = error {
                    eprintln!("Playback failed: {error}");
                    if self.quit_after_play {
                        // Report failure to scripts, as the earlier probes did.
                        std::process::exit(1);
                    }
                    self.notice = format!("Playback failed: {error}").into();
                }
                if self.quitting || self.quit_after_play {
                    cx.quit();
                    return;
                }
                // Leave fullscreen and hand focus back to the card.
                if window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                self.page = Page::Home;
                self.select(session.shelf, session.item, window, cx);
            }
        }
        cx.notify();
    }

    pub fn send(&self, action: Action) {
        if let Some(session) = &self.session {
            let _ = session.actions.send(action);
        }
    }

    pub fn show_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            self.page = Page::Player;
            self.player_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Home;
        self.select(
            self.current,
            self.shelves[self.current].selected,
            window,
            cx,
        );
    }

    /// Restore keyboard focus after the window returns from the tray.
    pub fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            Page::Player => self.player_focus.focus(window, cx),
            Page::Home => self.shelves[self.current].focus.focus(window, cx),
        }
        cx.notify();
    }

    /// Quit now, or once libmpv has shut down.
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        self.quitting = true;
        if self.session.is_some() {
            self.send(Action::Quit);
        } else {
            cx.quit();
        }
    }

    fn header(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let playing = self.session.as_ref().map(|session| {
            let work = &self.shelves[session.shelf].works[session.item];
            format!("Playing  {}   ·   {}", work.title, session.state.position)
        });
        div()
            .flex()
            .items_center()
            .gap_4()
            .px_6()
            .py_4()
            .child(
                div()
                    .id("brand")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label("Torflix Home")
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xff6738))
                    .child("Torflix"),
            )
            .child(
                div()
                    .id("notice")
                    .role(Role::Status)
                    .aria_label(self.notice.clone())
                    .flex_1()
                    .truncate()
                    .text_sm()
                    .text_color(rgb(0xff956b))
                    .child(self.notice.clone()),
            )
            .when_some(playing, |header, playing| {
                header.child(
                    div()
                        .id("now-playing")
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!(
                            "{playing}. Show playback controls"
                        )))
                        .aria_keyshortcuts("C")
                        .max_w(px(420.))
                        .truncate()
                        .rounded_md()
                        .px_3()
                        .py_2()
                        .bg(rgb(0x282837))
                        .hover(|s| s.bg(rgb(0x3a3950)))
                        .cursor_pointer()
                        .text_sm()
                        .on_click(cx.listener(|this, _, window, cx| this.show_controls(window, cx)))
                        .child(format!("▶  {playing}   ·   Controls (C)")),
                )
            })
    }

    fn shelf(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let scale = window.scale_factor();
        let viewport_fallback = f32::from(window.viewport_size().width);
        let shelf = &self.shelves[index];
        let count = shelf.works.len();
        let focused = shelf.focus.is_focused(window);
        let used = shelf.viewport();
        let (left, width) = used;
        let width = if width > 0. { width } else { viewport_fallback };
        // Render only the cards in view, plus two on each side.
        let first = ((left / STRIDE).floor() as usize).saturating_sub(2);
        let last = (((left + width) / STRIDE).ceil() as usize + 2).min(count);
        let (poster_w, poster_h) = (
            (CARD_WIDTH * scale).round() as u32,
            (crate::card::POSTER_HEIGHT * scale).round() as u32,
        );
        let mut cards = Vec::with_capacity(last.saturating_sub(first));
        for item in first..last {
            let work = self.shelves[index].works[item].clone();
            let poster = self.posters.get(work.id, poster_w, poster_h, cx);
            let selected = self.shelves[index].selected == item;
            cards.push(
                div()
                    .absolute()
                    .top_0()
                    .left(px(item as f32 * STRIDE))
                    .child(
                        PosterCard::new(("card", work.id as usize), work, poster)
                            .selected(selected, focused)
                            .position(item, count)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate(index, item, window, cx)
                            })),
                    ),
            );
        }
        let shelf = &self.shelves[index];
        let page = |delta: f32| {
            cx.listener(move |this: &mut Self, _, _, cx| {
                let shelf = &this.shelves[index];
                let (left, width) = shelf.viewport();
                shelf.scroll_to(left + delta * (width - STRIDE).max(STRIDE));
                cx.notify();
            })
        };
        let arrow = |id: &'static str, label: &'static str, glyph: &'static str| {
            div()
                .id((id, index))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{label} {}", shelf.title)))
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(rgb(0x282837))
                .hover(|s| s.bg(rgb(0x3a3950)))
                .cursor_pointer()
                .child(glyph)
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id(("heading", index))
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(shelf.title)
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(shelf.title),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(format!("{} of {count}", shelf.selected + 1)),
                    )
                    .child(div().flex_1())
                    .child(arrow("back", "Scroll back", "‹").on_click(page(-1.)))
                    .child(arrow("forward", "Scroll forward", "›").on_click(page(1.))),
            )
            .child(
                div()
                    .id(("shelf", index))
                    .track_focus(&shelf.focus)
                    .role(Role::ListBox)
                    .aria_label(shelf.title)
                    .aria_orientation(Orientation::Horizontal)
                    .w_full()
                    .h(px(CARD_HEIGHT))
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&shelf.scroll)
                    .child(
                        div()
                            .relative()
                            .h_full()
                            .w(px((count as f32 * STRIDE - GAP).max(0.)))
                            .children(cards)
                            // Layout can resize the viewport or clamp its
                            // offset after the cards were chosen, for example
                            // when the window widens at the end of a shelf.
                            .child({
                                let scroll = shelf.scroll.clone();
                                canvas(
                                    move |_, window, _| {
                                        let (left, width) = viewport(&scroll);
                                        if (left - used.0).abs() > 0.5
                                            || (width - used.1).abs() > 0.5
                                        {
                                            window.request_animation_frame();
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .size_0()
                            }),
                    ),
            )
    }

    fn home(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let header = self.header(cx);
        let shelves: Vec<_> = (0..self.shelves.len())
            .map(|i| self.shelf(i, window, cx))
            .collect();
        div()
            .id("home")
            .key_context("Home")
            .role(Role::Main)
            .aria_label("Home")
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &SelectLeft, w, cx| this.step(-1, w, cx)))
            .on_action(cx.listener(|this, _: &SelectRight, w, cx| this.step(1, w, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, w, cx| this.change_shelf(-1, w, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, w, cx| this.change_shelf(1, w, cx)))
            .on_action(
                cx.listener(|this, _: &SelectFirst, w, cx| this.select(this.current, 0, w, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectLast, w, cx| {
                this.select(this.current, usize::MAX, w, cx)
            }))
            .on_action(cx.listener(|this, _: &PlaySelected, w, cx| {
                let item = this.shelves[this.current].selected;
                this.play(this.current, item, w, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusNext, w, cx| {
                let next = (this.current + 1) % this.shelves.len();
                this.select(next, this.shelves[next].selected, w, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusPrevious, w, cx| {
                let next = (this.current + this.shelves.len() - 1) % this.shelves.len();
                this.select(next, this.shelves[next].selected, w, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowControls, w, cx| this.show_controls(w, cx)))
            .child(header)
            .child(
                div()
                    .id("shelves")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.page_scroll)
                    .px_6()
                    .pb_6()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .children(shelves),
            )
    }

    fn bench_frame(&mut self, rendered: Instant, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bench) = &mut self.bench else {
            return;
        };
        let now = Instant::now();
        if let Some(last) = bench.last {
            bench.intervals.push((now - last).as_secs_f32() * 1000.);
            bench.renders.push((now - rendered).as_secs_f32() * 1000.);
        }
        bench.last = Some(now);
        if now < bench.until {
            // About 15 cards a second at 120 Hz, wrapping at the end.
            let shelf = &self.shelves[bench.shelf];
            let (left, width) = shelf.viewport();
            let end = shelf.works.len() as f32 * STRIDE - width;
            shelf.scroll_to(if left + 24. >= end { 0. } else { left + 24. });
            bench.scrolled += (shelf.viewport().0 - left).abs();
            window.request_animation_frame();
            return;
        }
        let stats = |name: &str, values: &mut Vec<f32>| {
            values.sort_by(f32::total_cmp);
            let at = |q: f32| values[((values.len() - 1) as f32 * q) as usize];
            println!(
                "{name}: p50 {:.2} ms  p95 {:.2} ms  p99 {:.2} ms  max {:.2} ms",
                at(0.5),
                at(0.95),
                at(0.99),
                at(1.)
            );
        };
        let mut bench = self.bench.take().unwrap();
        println!(
            "Scroll bench: {} frames over {:.0} px of {} ({} cards), {} posters decoded",
            bench.intervals.len(),
            bench.scrolled,
            self.shelves[bench.shelf].title,
            self.shelves[bench.shelf].works.len(),
            self.posters.loaded()
        );
        if !bench.intervals.is_empty() {
            stats("Frame interval", &mut bench.intervals);
            stats("Element build", &mut bench.renders);
        }
        println!(
            "Working set after scrolling: {} posters kept",
            self.posters.loaded()
        );
        self.quit(cx);
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rendered = Instant::now();
        // Tab moves focus between shelves. Follow it.
        if let Some(i) = self.shelves.iter().position(|s| s.focus.is_focused(window)) {
            self.current = i;
        }
        let page = match self.page {
            Page::Home => self.home(window, cx).into_any_element(),
            Page::Player => self.player(window, cx),
        };
        if self.page != Page::Player
            && let Ok(host) = &self.video
        {
            host.hide();
        }
        self.posters.finish_frame(window);
        self.bench_frame(rendered, window, cx);
        div()
            .size_full()
            .bg(rgb(0x100f1c))
            .text_color(rgb(0xf6f5ff))
            .child(page)
    }
}

pub fn button_style(active: bool) -> gpui::Div {
    div()
        .rounded_md()
        .px_3()
        .py_2()
        .cursor_pointer()
        .bg(rgb(if active { ACCENT } else { 0x282837 }))
        .text_color(rgb(if active { 0x100e17 } else { 0xf4f3ff }))
        .border_1()
        .border_color(rgb(SURFACE))
}

#[cfg(test)]
mod tests;
