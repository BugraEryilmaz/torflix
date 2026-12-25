//! What the app measures of itself, for `--bench-scroll SECONDS`: how evenly
//! frames come while something moves, and how often it draws while nothing
//! does. It prints what it found and quits. See `docs/performance.md`.

use std::time::{Duration, Instant};

use gpui::{Context, ScrollHandle, Window, point, px};

use crate::ui::home::{Page, Shell};

/// What `--bench-of` names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Of {
    /// The largest shelf, sideways.
    #[default]
    Shelf,
    /// Home, up and down.
    Home,
    /// Activity, up and down.
    Activity,
    /// The same once Tab went into the page: every row of it is made.
    ActivityTab,
    /// One page after the other, twice a second.
    Pages,
    /// Each page with nothing going on, as in ordinary use: the background
    /// work goes on.
    Idle,
}

impl std::str::FromStr for Of {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, ()> {
        Ok(match name {
            "shelf" => Self::Shelf,
            "home" => Self::Home,
            "activity" => Self::Activity,
            "activity-tab" => Self::ActivityTab,
            "pages" => Self::Pages,
            "idle" => Self::Idle,
            _ => return Err(()),
        })
    }
}

/// Moved each frame: about 15 cards a second at 120 Hz.
const STEP: f32 = 24.;
/// How long each page stays.
const PAGE: Duration = Duration::from_millis(500);
const PAGES: [Page; 5] = [
    Page::Home,
    Page::Discover,
    Page::Activity,
    Page::Downloads,
    Page::Settings,
];

pub(crate) struct Bench {
    of: Of,
    /// The shelf it scrolls. Focus decides `current`, so keep it here.
    shelf: usize,
    /// Pixels scrolled, to show that something moved.
    moved: f32,
    up: bool,
    until: Instant,
    last: Option<Instant>,
    intervals: Vec<f32>,
    renders: Vec<f32>,
    /// The page shown, and when it goes.
    page: usize,
    turn: Instant,
    /// When a page was asked for whose first frame is not over, and whether
    /// that is being drawn.
    asked: Option<Instant>,
    new: bool,
    firsts: Vec<f32>,
    /// The same for a page that is still read.
    reading: Option<Instant>,
    reads: Vec<f32>,
}

impl Bench {
    /// Down to the end of `scroll`, and back up.
    fn go(&mut self, scroll: &ScrollHandle) {
        let (at, end) = (-scroll.offset().y, scroll.max_offset().y);
        let to = if self.up {
            at - px(STEP)
        } else {
            at + px(STEP)
        };
        if to <= px(0.) || to >= end {
            self.up = to >= end;
        }
        let to = to.clamp(px(0.), end);
        self.moved += f32::from(to - at).abs();
        scroll.set_offset(point(scroll.offset().x, -to));
    }
}

/// `name`, and how long half, nearly all and the longest of `values` took.
fn say(name: &str, mut values: Vec<f32>) {
    if values.is_empty() {
        return;
    }
    values.sort_by(f32::total_cmp);
    let at = |q: f32| values[((values.len() - 1) as f32 * q) as usize];
    println!(
        "{name}: p50 {:.2} ms  p95 {:.2} ms  p99 {:.2} ms  max {:.2} ms",
        at(0.5),
        at(0.95),
        at(0.99),
        at(1.)
    );
}

impl Shell {
    /// Measure for this many seconds, on each page if it is about more.
    pub fn bench(&mut self, of: Of, seconds: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.shelves.is_empty() {
            return;
        }
        let time = Duration::from_secs_f64(seconds);
        match of {
            Of::Shelf => {
                self.current = self.shelves.len() - 1;
                self.page_scroll.scroll_to_item(self.current);
            }
            Of::Activity | Of::ActivityTab => self.show_activity(window, cx),
            Of::Idle => return self.bench_idle(time, window, cx),
            Of::Home | Of::Pages => {}
        }
        let now = Instant::now();
        self.bench = Some(Bench {
            of,
            shelf: self.current,
            moved: 0.,
            up: false,
            until: now + time,
            last: None,
            intervals: Vec::new(),
            renders: Vec::new(),
            page: 0,
            turn: now + PAGE,
            asked: None,
            new: false,
            firsts: Vec::new(),
            reading: None,
            reads: Vec::new(),
        });
    }

    fn bench_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        match page {
            Page::Discover => self.show_discover(window, cx),
            Page::Activity => self.show_activity(window, cx),
            Page::Downloads => self.show_downloads(window, cx),
            Page::Settings => self.show_settings(window, cx),
            _ => self.show_home(window, cx),
        }
    }

    /// Count how often each page is drawn once it has settled.
    fn bench_idle(&mut self, time: Duration, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for page in PAGES {
                this.update_in(cx, |shell, window, cx| shell.bench_page(page, window, cx))?;
                // Posters come, and what follows a start is over.
                cx.background_executor().timer(Duration::from_secs(4)).await;
                let before = this.read_with(cx, |shell, _| shell.drawn)?;
                cx.background_executor().timer(time).await;
                let drawn = this.read_with(cx, |shell, _| shell.drawn)? - before;
                println!("{page:?}: drawn {drawn} times in {} s", time.as_secs_f32());
            }
            this.update(cx, |shell, cx| shell.quit(cx))
        })
        .detach();
    }

    /// Called as each frame is built, `began` being when that started.
    pub(crate) fn bench_frame(
        &mut self,
        began: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut bench) = self.bench.take() else {
            return;
        };
        let now = Instant::now();
        if let Some(last) = bench.last {
            let took = (now - last).as_secs_f32() * 1000.;
            bench.intervals.push(took);
            bench.renders.push((now - began).as_secs_f32() * 1000.);
        }
        bench.last = Some(now);
        // A page's first frame is over as the one after it is built.
        if let Some(asked) = bench.asked
            && std::mem::replace(&mut bench.new, true)
        {
            bench.firsts.push((now - asked).as_secs_f32() * 1000.);
            (bench.asked, bench.new) = (None, false);
        }
        let read = self.reading.on || self.activity.loading.on || self.downloads.reading;
        if let Some(asked) = bench.reading.filter(|_| !read) {
            bench.reads.push((now - asked).as_secs_f32() * 1000.);
            bench.reading = None;
        }
        if now < bench.until {
            match bench.of {
                Of::Shelf => {
                    // Wrapping at the end.
                    let shelf = &self.shelves[bench.shelf];
                    let (left, width) = shelf.viewport();
                    let end = shelf.works.len() as f32 * shelf.stride() - width;
                    let to = if left + STEP >= end { 0. } else { left + STEP };
                    shelf.jump_to(to);
                    bench.moved += (shelf.viewport().0 - left).abs();
                }
                Of::Home => bench.go(&self.page_scroll),
                Of::Activity => bench.go(&self.activity.scroll),
                Of::ActivityTab => {
                    if self.activity.loaded && self.activity.focus.is_focused(window) {
                        window.focus_next(cx);
                    }
                    bench.go(&self.activity.scroll)
                }
                Of::Pages if now >= bench.turn => {
                    bench.turn = now + PAGE;
                    bench.page = (bench.page + 1) % PAGES.len();
                    let page = PAGES[bench.page];
                    cx.defer_in(window, move |shell, window, cx| {
                        if let Some(bench) = &mut shell.bench {
                            let now = Some(Instant::now());
                            (bench.asked, bench.reading, bench.new) = (now, now, false);
                        }
                        shell.bench_page(page, window, cx);
                    });
                }
                Of::Pages | Of::Idle => {}
            }
            self.bench = Some(bench);
            window.request_animation_frame();
            return;
        }
        println!(
            "Scroll bench of {:?}: {} frames, {:.0} px, {} posters kept",
            bench.of,
            bench.intervals.len(),
            bench.moved,
            self.posters.loaded()
        );
        say("Frame interval", bench.intervals);
        say("Element build", bench.renders);
        say("First frame of a page", bench.firsts);
        say("A page with what was read for it", bench.reads);
        self.quit(cx);
    }
}
