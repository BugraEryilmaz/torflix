//! What the viewer says of titles: a rating from 1 to 10 on a movie, a
//! series or an episode, that they saw it somewhere else, or that they
//! stopped watching it. All of it is one menu, reached with Y or from any
//! card. Settings › Recommendations chooses the model file and brings in
//! histories from other services.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::{
    Context, PathPromptOptions, Pixels, Point, Role, SharedString, Window, div, point, prelude::*,
    px,
};
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::follow::Number;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Opinion, RATINGS, SERIES_TRIED, rating_name};
use torflix_core::settings::{Explore, Format};
use torflix_core::{ProfileId, WorkId};
use torflix_recommend::About;
use torflix_store::{Mark, MarkCount, TitleRef, What};

use crate::history;
use crate::recommend;
use crate::ui::home::{Page, Shell};
use crate::ui::knowing::View;
use crate::ui::menu::{Command, MenuItem};
use crate::ui::questions;
use crate::ui::settings::{TMDB, choices, fact, note, plain_chip as chip, section, setting};
use crate::ui::style;

/// Digits choose a rating in the menu, 0 a 10.
pub(crate) const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
/// What was not found of an import is named up to here.
const MISSED_SHOWN: usize = 12;

/// What the open rating menu is about.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Rated {
    pub title: TitleRef,
    pub episode: Option<Number>,
}

impl Rated {
    fn name(&self) -> String {
        match self.episode {
            Some((season, number)) => format!("{} S{season} E{number}", self.title.name),
            None => self.title.name.clone(),
        }
    }
}

/// Why a suggestion is turned down. Only a dislike counts against titles
/// like it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TurnDown {
    NotNow,
    Seen,
    Hide,
    Dislike,
}

/// Days a title is not suggested for after "Not now".
const NOT_NOW_DAYS: u32 = 30;

impl TurnDown {
    pub(crate) fn items() -> Vec<MenuItem> {
        let item = |label, key, why| MenuItem::new(label, Some(key), Command::TurnDown(why));
        vec![
            item("Not now: ask again in a month", "N", Self::NotNow),
            item("I have seen it", "S", Self::Seen),
            item("Hide this title", "H", Self::Hide),
            item("I dislike it: fewer like this", "D", Self::Dislike),
        ]
    }

    /// The mark it leaves.
    fn mark(self, kind: TitleKind) -> (What, u32) {
        match (self, kind) {
            (Self::NotNow, _) => (What::Later, NOT_NOW_DAYS),
            // Nobody counted the episodes: enough not to be a first try.
            (Self::Seen, TitleKind::Series) => (What::Seen, SERIES_TRIED),
            (Self::Seen, TitleKind::Movie) => (What::Seen, 1),
            (Self::Hide, _) => (What::Hidden, 1),
            (Self::Dislike, _) => (What::Opinion, Opinion::Disliked.value()),
        }
    }

    fn done(self, name: &str) -> String {
        let done = match self {
            Self::NotNow => format!("“{name}” will not be suggested for {NOT_NOW_DAYS} days"),
            Self::Seen => format!("Marked “{name}” as seen"),
            Self::Hide => format!("Hid “{name}”"),
            Self::Dislike => format!("Fewer suggestions like “{name}”"),
        };
        format!("{done}. U takes it back.")
    }
}

/// The active profile's marks, for the pages to show.
#[derive(Default)]
pub(crate) struct Marks {
    pub ratings: HashMap<(Key, Option<Number>), u8>,
    /// What was said in a word of titles, rated or not.
    pub opinions: HashMap<Key, Opinion>,
    pub seen: HashSet<Key>,
    /// Stopped, and not watched again since.
    pub stopped: HashSet<Key>,
    /// Not to be suggested again.
    pub hidden: HashSet<Key>,
}

impl Marks {
    pub(crate) fn of(marks: Vec<Mark>, stopped: HashSet<Key>) -> Self {
        let mut all = Self {
            stopped,
            ..Self::default()
        };
        for mark in marks.into_iter().filter(|m| m.value > 0) {
            match mark.what {
                What::Rating => {
                    let rating = mark.value.min(u32::from(*RATINGS.end())) as u8;
                    all.ratings.insert((mark.key, mark.episode), rating);
                }
                What::Seen => {
                    all.seen.insert(mark.key);
                }
                What::Opinion => {
                    if let Some(opinion) = Opinion::of(mark.value) {
                        all.opinions.insert(mark.key, opinion);
                    }
                }
                What::Hidden => {
                    all.hidden.insert(mark.key);
                }
                What::Stopped | What::Later | What::Follow | What::Watchlist | What::Favorite => {}
            }
        }
        all
    }

    pub(crate) fn rating(&self, title: Key, episode: Option<Number>) -> Option<u8> {
        self.ratings.get(&(title, episode)).copied()
    }
}

/// What the rating menu offers for a title or an episode.
fn rating_items(marks: &Marks, of: &Rated) -> Vec<MenuItem> {
    let key = of.title.key();
    let now = marks.rating(key, of.episode);
    let mut items: Vec<MenuItem> = RATINGS
        .rev()
        .map(|rating| {
            let given = if now == Some(rating) { " ✓" } else { "" };
            MenuItem::new(
                format!("{rating} · {}{given}", rating_name(rating)),
                Some(DIGITS[usize::from(rating) - 1]),
                Command::Rating(rating),
            )
        })
        .collect();
    if now.is_some() {
        items.push(MenuItem::new("Remove the rating", None, Command::Rating(0)));
    }
    if of.episode.is_none() {
        items.push(match marks.seen.contains(&key) {
            true => MenuItem::new("I have not seen it", None, Command::Seen(false)),
            false => MenuItem::new("I have seen it", None, Command::Seen(true)),
        });
        items.push(match marks.stopped.contains(&key) {
            true => MenuItem::new("I am still watching it", None, Command::Stopped(false)),
            false => MenuItem::new("I stopped watching it", None, Command::Stopped(true)),
        });
        if marks.hidden.contains(&key) {
            items.push(MenuItem::new("Suggest it again", None, Command::Unhide));
        }
    }
    items
}

/// The menu item that leads to them.
pub(crate) fn rate_item(rating: Option<u8>, command: Command) -> MenuItem {
    let label = match rating {
        Some(rating) => format!("Rated {rating} of 10…"),
        None => "Rate…".to_owned(),
    };
    MenuItem::new(label, Some("Y"), command)
}

/// How bringing in a history stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Import {
    #[default]
    None,
    Reading,
    /// Titles asked of TMDB, of how many.
    Asking(usize, usize),
    Done(history::Outcome),
    Failed(SharedString),
}

/// What Settings › Recommendations shows.
#[derive(Default)]
pub(crate) struct TastePanel {
    /// The model in use, or why it is not.
    pub model: Option<Result<About, SharedString>>,
    pub choosing: bool,
    pub import: Import,
    /// How many titles speak in all, and by which marks.
    pub titles: usize,
    pub counts: MarkCount,
    pub catalog: CatalogWork,
    /// Asked whether to forget everything, and not answered yet.
    pub forgetting: bool,
}

/// How bringing the catalog of series up to date stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum CatalogWork {
    #[default]
    None,
    /// What it is at.
    Running(SharedString),
    Done(SharedString),
}

impl TastePanel {
    fn importing(&self) -> bool {
        matches!(self.import, Import::Reading | Import::Asking(..))
    }

    /// Forget what was said to another profile. An import still going on
    /// ends in the profile that started it.
    pub(crate) fn reset(&mut self) {
        if !self.importing() {
            self.import = Import::None;
        }
        (self.titles, self.counts, self.forgetting) = Default::default();
    }
}

/// What came of bringing the catalog up to date, in a few sentences.
fn catalog_said(report: &torflix_catalog::Report) -> String {
    let listed = &report.listed;
    let mut said = format!(
        "{} new and {} changed.",
        count(listed.new, "series", "series"),
        count(listed.changed, "series", "series")
    );
    if let Some(checked) = &report.checked
        && report.rejected().is_ok()
    {
        said += &format!(
            " {} can be suggested now.",
            count(checked.shows, "series", "series")
        );
    }
    if !report.complete {
        said += " Not everything was read yet: do it again to go on.";
    }
    for trouble in report.troubles.iter().take(2) {
        said += &format!(" {trouble}");
    }
    said
}

fn digits(n: usize) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", digits(n), if n == 1 { one } else { many })
}

impl Shell {
    /// Open the rating menu for a title or an episode at `position`.
    pub(crate) fn rate(
        &mut self,
        of: Rated,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if of.title.tmdb_id == 0 {
            self.notice = "Only TMDB catalog titles can be rated".into();
            cx.notify();
            return;
        }
        let items = rating_items(&self.marks, &of);
        let now = self.marks.rating(of.title.key(), of.episode).unwrap_or(8);
        self.rating = Some(of);
        self.open_menu(position, items, window, cx);
        if let Some(menu) = self.menu.as_mut() {
            menu.selected = usize::from(*RATINGS.end() - now);
        }
    }

    /// Y: rate what has just been finished, if that was just asked, or the
    /// selected card, episode or open title.
    pub(crate) fn rate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = |bounds: Option<&gpui::Bounds<Pixels>>| {
            bounds.map_or(point(px(200.), px(200.)), |b| {
                point(b.left() + px(24.), b.top() + px(24.))
            })
        };
        if let Some((of, asked)) = self.rating_asked.take()
            && self.notice == asked
        {
            let size = window.viewport_size();
            self.notice = SharedString::default();
            let middle = point(size.width / 2. - px(110.), size.height / 4.);
            return self.rate(of, middle, window, cx);
        }
        match self.page {
            Page::Title => {
                let position = at(self.card_bounds.borrow().get(&RATE_KEY));
                if let Some(title) = self.open_title() {
                    let of = Rated {
                        title,
                        episode: None,
                    };
                    self.rate(of, position, window, cx);
                }
            }
            _ => {
                let Some(work) = self.selected_work().cloned() else {
                    return;
                };
                let position = at(self.card_bounds.borrow().get(&work.id));
                self.rate_card(work.id, position, window, cx);
            }
        }
    }

    /// The title whose page is open.
    pub(crate) fn open_title(&self) -> Option<TitleRef> {
        let view = self.discover.title.as_ref()?;
        TitleRef::of_catalog(&view.catalog.title)
    }

    /// Rate a card's title: of an episode's card, the series.
    pub(crate) fn rate_card(
        &mut self,
        card: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.card(card).and_then(|work| work.open) {
            Some(open) => {
                let of = Rated {
                    title: open.title,
                    episode: None,
                };
                self.rate(of, position, window, cx)
            }
            None => {
                self.notice = "This title is not matched to the catalog. Correct it with E, \
                               then rate it."
                    .into();
                cx.notify();
            }
        }
    }

    /// Rate an episode of the open series.
    pub(crate) fn rate_episode(
        &mut self,
        index: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let episode = self.discover.title.as_ref().and_then(|view| {
            let episode = view.catalog.episodes.get(index)?;
            Some((episode.season, episode.number?))
        });
        if let (Some(title), Some(episode)) = (self.open_title(), episode) {
            let of = Rated {
                title,
                episode: Some(episode),
            };
            self.rate(of, position, window, cx);
        }
    }

    /// Save what the open rating menu chose.
    pub(crate) fn mark_rated(
        &mut self,
        what: What,
        value: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(of), Some(profile)) = (self.rating.take(), self.profile.as_ref().map(|p| p.id))
        else {
            return;
        };
        let (key, name) = (of.title.key(), of.name());
        let value = match (what, key.0, value) {
            // Nobody counted the episodes: enough not to be a first try.
            (What::Seen, TitleKind::Series, 1) => SERIES_TRIED,
            _ => value,
        };
        match (what, value) {
            (What::Rating, 0) => {
                self.marks.ratings.remove(&(key, of.episode));
                self.notice = format!("Removed the rating of “{name}”").into();
            }
            (What::Rating, rating) => {
                self.marks.ratings.insert((key, of.episode), rating as u8);
                self.notice = format!("Rated “{name}” {rating} of 10").into();
            }
            (What::Seen, 0) => {
                self.marks.seen.remove(&key);
                self.notice = format!("“{name}” is no longer marked as seen").into();
            }
            (What::Seen, _) => {
                self.marks.seen.insert(key);
                self.notice = format!("Marked “{name}” as seen").into();
            }
            (What::Stopped, 0) => {
                self.marks.stopped.remove(&key);
                self.notice = format!("“{name}” is back among what you watch").into();
            }
            (What::Hidden, 0) => {
                self.marks.hidden.remove(&key);
                self.notice = format!("“{name}” may be suggested again").into();
            }
            // These are said elsewhere.
            (
                What::Opinion
                | What::Hidden
                | What::Later
                | What::Follow
                | What::Watchlist
                | What::Favorite,
                _,
            ) => {}
            (What::Stopped, _) => {
                self.marks.stopped.insert(key);
                let leaves = match key.0 {
                    TitleKind::Series => "it leaves Home and is not followed",
                    TitleKind::Movie => "it leaves Continue Watching",
                };
                self.notice = format!("Stopped “{name}”: {leaves}").into();
            }
        }
        let mark = Mark {
            key,
            episode: of.episode,
            what,
            value,
            at_ms: torflix_store::now_ms(),
            name: Some(of.title.name.clone()),
            year: of.title.year,
        };
        let stopped = what == What::Stopped && value > 0;
        let reply = self.store.run(move |r| {
            r.set_mark(profile, &mark)?;
            if stopped
                && let Some(catalog) = r.catalog_by_id(ids::tmdb(key.0), &key.1.to_string())?
            {
                r.unfollow(profile, catalog)?;
            }
            Ok(())
        });
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match saved {
                Ok(()) => {
                    if stopped {
                        shell.background(crate::background::Command::Reconcile);
                        shell.load_following(cx);
                    }
                    shell.history_changed(window, cx);
                }
                Err(e) => {
                    shell.load_marks(cx);
                    shell.report(format!("Not saved: {e:#}"), cx)
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// What the menu of a suggestion chose.
    pub(crate) fn turn_down(&mut self, why: TurnDown, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.turning_down.take() else {
            return;
        };
        self.notice = why.done(&title.name).into();
        self.turned_down.push((title.clone(), why));
        self.say(title, why, true, window, cx);
    }

    /// Save why a suggestion was turned down, or take it back.
    pub(crate) fn say(
        &mut self,
        title: TitleRef,
        why: TurnDown,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (what, value) = why.mark(title.kind);
        self.set_mark(&title, what, if on { value } else { 0 }, window, cx);
    }

    /// Save a mark on a title, and make suggestions from it.
    pub(crate) fn set_mark(
        &mut self,
        title: &TitleRef,
        what: What,
        value: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let mark = Mark {
            key: title.key(),
            episode: None,
            what,
            value,
            at_ms: torflix_store::now_ms(),
            name: Some(title.name.clone()),
            year: title.year,
        };
        let reply = self.store.run(move |r| r.set_mark(profile, &mark));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match saved {
                Ok(()) => shell.history_changed(window, cx),
                Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// The history says something new: send it on, show it, and make
    /// suggestions from it.
    pub(crate) fn history_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_command(crate::sync::Command::Nudge);
        self.load_marks(cx);
        self.refresh(None, window, cx);
        self.refresh_suggestions(window, cx);
        self.load_taste(cx);
    }

    /// A title played to its end and nothing follows it: a page other than
    /// Home, which has a row for it, says how to rate it.
    pub(crate) fn ask_rating(&mut self, work: WorkId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self.store.run(move |r| {
            let link = r.work_link(work)?;
            let mut unrated = r.unrated(profile, torflix_store::now_ms())?.into_iter();
            Ok(unrated.find(|of| link.as_ref().is_some_and(|link| link.id == of.catalog)))
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(of)) = reply.await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                let busy = shell.session.is_some() || shell.autoplay.is_some();
                if busy || shell.page == Page::Home || !shell.notice.is_empty() {
                    return;
                }
                shell.notice = format!("{} Press Y to rate it.", questions::ask(&of)).into();
                let rated = Rated {
                    title: of.title,
                    episode: None,
                };
                shell.rating_asked = Some((rated, shell.notice.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    // Settings › Recommendations

    /// Read what the page shows: how much the profile has said, and which
    /// model is in use.
    pub(crate) fn load_taste(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self.store.run(move |r| {
            let history = r.history(profile, torflix_store::now_ms())?;
            let mut counts = r.count_marks(profile)?;
            // One watched again since is not stopped.
            counts.stopped = history.iter().filter(|t| t.stopped).count();
            Ok((history.len(), counts))
        });
        cx.spawn(async move |this, cx| {
            let read = reply.await;
            let _ = this.update(cx, |shell, cx| {
                if let Ok((titles, counts)) = read
                    && shell.profile.as_ref().is_some_and(|p| p.id == profile)
                {
                    let panel = &mut shell.settings_page.taste;
                    (panel.titles, panel.counts) = (titles, counts);
                    cx.notify();
                }
            });
        })
        .detach();
        let file = recommend::model_file(&self.paths.data);
        if !file.exists() {
            self.settings_page.taste.model = None;
        } else if self.settings_page.taste.model.is_none() {
            let opened = cx
                .background_executor()
                .spawn(async move { recommend::about(&file) });
            cx.spawn(async move |this, cx| {
                let about = opened
                    .await
                    .map_err(|e| SharedString::from(format!("{e:#}")));
                let _ = this.update(cx, |shell, cx| {
                    shell.settings_page.taste.model = Some(about);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn choose_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use this model".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update_in(cx, |shell, window, cx| shell.use_model(path, window, cx));
            }
        })
        .detach();
    }

    /// Check a file, keep a copy of it, and suggest with it from now on.
    pub(crate) fn use_model(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_page.taste.choosing {
            return;
        }
        self.settings_page.taste.choosing = true;
        let data = self.paths.data.clone();
        let kept = cx
            .background_executor()
            .spawn(async move { recommend::keep_model(&path, &data) });
        cx.spawn_in(window, async move |this, cx| {
            let kept = kept.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.settings_page.taste.choosing = false;
                match kept {
                    Ok(about) => {
                        shell.notice = "Suggestions now come from the model".into();
                        shell.settings_page.taste.model = Some(Ok(about));
                        shell.refresh_suggestions(window, cx);
                    }
                    // The one in use, if any, stays.
                    Err(e) => {
                        shell.report(format!("That file cannot be used: {e:#}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn remove_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match std::fs::remove_file(recommend::model_file(&self.paths.data)) {
            Ok(()) => {
                self.settings_page.taste.model = None;
                self.notice = "Suggestions no longer use a model. The file you chose is where \
                               it was."
                    .into();
                self.refresh_suggestions(window, cx);
            }
            Err(e) => self.report(format!("The model could not be removed: {e}"), cx),
        }
        cx.notify();
    }

    fn choose_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Bring in".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.bring_in(paths, window, cx);
            });
        })
        .detach();
    }

    /// Bring in the histories in `paths`: read them, find their titles in
    /// the model or on TMDB, and save what they say.
    pub(crate) fn bring_in(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let busy = self.settings_page.taste.importing();
        let Some(profile) = self.profile.as_ref().map(|p| p.id).filter(|_| !busy) else {
            return;
        };
        self.settings_page.taste.import = Import::Reading;
        self.knowing.found = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let done = Self::import(&this, profile, paths, cx).await;
            let _ = this.update_in(cx, |shell, window, cx| {
                // Another profile has nothing to do with what came of it.
                let here = shell.profile.as_ref().is_some_and(|p| p.id == profile);
                shell.settings_page.taste.import = match done {
                    _ if !here => Import::None,
                    Ok(outcome) => {
                        shell.history_changed(window, cx);
                        Import::Done(outcome)
                    }
                    Err(e) => Import::Failed(format!("{e:#}").into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    async fn import(
        this: &gpui::WeakEntity<Self>,
        profile: ProfileId,
        paths: Vec<PathBuf>,
        cx: &mut gpui::AsyncWindowContext,
    ) -> anyhow::Result<history::Outcome> {
        let (store, http, key, model, index) = this.update(cx, |shell, _| {
            (
                shell.store.clone(),
                shell.http.clone(),
                shell.credentials.get(TMDB).filter(|k| !k.trim().is_empty()),
                recommend::model_file(&shell.paths.data),
                recommend::catalog_folder(&shell.paths.data).in_use(),
            )
        })?;
        let read = cx
            .background_executor()
            .spawn(async move { history::read(&paths, &model, index.as_deref()) });
        let mut found = read.await?;
        if let (Some(key), false) = (key, found.missing.is_empty()) {
            let (send, receive) = async_channel::unbounded();
            std::thread::spawn(move || {
                let asked = found.ask(&http, &key, |done, of| {
                    let _ = send.send_blocking(Err((done, of)));
                });
                let _ = send.send_blocking(Ok((found, asked)));
            });
            found = loop {
                match receive.recv().await? {
                    Err((done, of)) => {
                        this.update(cx, |shell, cx| {
                            shell.settings_page.taste.import = Import::Asking(done, of);
                            cx.notify();
                        })?;
                    }
                    Ok((found, asked)) => {
                        // What was found counts, even if TMDB gave out.
                        if let Err(e) = asked {
                            log::warn!("Not every title could be looked up: {e}");
                        }
                        break found;
                    }
                }
            };
        }
        found.ask_viewer();
        let marks = found.marks();
        let changed = store.run(move |r| r.import_marks(profile, &marks)).await?;
        let outcome = found.outcome(changed);
        this.update(cx, |shell, _| {
            let here = shell.profile.as_ref().is_some_and(|p| p.id == profile);
            if here && !found.unsure.is_empty() {
                shell.knowing.found = Some((profile, found));
            }
        })?;
        Ok(outcome)
    }

    /// Bring the catalog of series up to date on a thread of its own.
    pub(crate) fn refresh_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.settings_page.taste.catalog, CatalogWork::Running(_)) {
            return;
        }
        self.settings_page.taste.catalog = CatalogWork::Running("Starting…".into());
        let data = self.paths.data.clone();
        let (send, receive) = async_channel::unbounded();
        std::thread::spawn(move || {
            let made = recommend::refresh_catalog(&data, |said| {
                let _ = send.send_blocking(Err(said.to_owned()));
            });
            let _ = send.send_blocking(Ok(made));
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(news) = receive.recv().await {
                let _ = this.update_in(cx, |shell, window, cx| {
                    let work = match news {
                        Err(said) => CatalogWork::Running(said.into()),
                        Ok(Ok(report)) => {
                            shell.refresh_suggestions(window, cx);
                            CatalogWork::Done(catalog_said(&report).into())
                        }
                        Ok(Err(e)) => CatalogWork::Done(format!("Not refreshed: {e:#}.").into()),
                    };
                    shell.settings_page.taste.catalog = work;
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Write everything kept of the viewer's taste to a file of their choice.
    fn export_taste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let chosen = cx.prompt_for_new_path(&self.paths.data, Some("torflix-taste.json"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let _ = this.update_in(cx, |shell, _, cx| shell.export_taste_to(profile, path, cx));
        })
        .detach();
    }

    pub(crate) fn export_taste_to(
        &mut self,
        profile: ProfileId,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let reply = self.store.run(move |r| r.export_taste(profile));
        cx.spawn(async move |this, cx| {
            let saved = match reply.await {
                Ok(all) => serde_json::to_vec_pretty(&all)
                    .map_err(anyhow::Error::from)
                    .and_then(|text| Ok(std::fs::write(&path, text)?)),
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |shell, cx| {
                match saved {
                    Ok(()) => shell.notice = format!("Saved to {}", path.display()).into(),
                    Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn forget_taste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_page.taste.forgetting = false;
        // What it finds would be saved after all was forgotten.
        if self.settings_page.taste.importing() {
            self.report(
                "A history is still being brought in. Forget when it is done.".into(),
                cx,
            );
            return;
        }
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self.store.run(move |r| r.forget_taste(profile));
        cx.spawn_in(window, async move |this, cx| {
            let done = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match done {
                Ok(_) => {
                    shell.knowing.reset();
                    shell.turned_down.clear();
                    shell.notice = "Forgot what you said of titles. What you watched here \
                                    stays."
                        .into();
                    shell.history_changed(window, cx);
                }
                Err(e) => shell.report(format!("Not forgotten: {e:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// What is wanted of suggestions.
    fn wishes(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let settings = self.settings.clone();
        let mut formats = choices();
        for (name, format) in [
            ("Movies and series", Format::Mixed),
            ("Series only", Format::Series),
            ("Movies only", Format::Movies),
        ] {
            formats = formats.child(
                chip(
                    format!("format-{format:?}"),
                    name.into(),
                    Role::RadioButton,
                    settings.format == format,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(|s| s.format = format, w, cx);
                    this.refresh_suggestions(w, cx);
                })),
            );
        }
        let mut explore = choices();
        for (name, value) in [
            ("Never", Explore::Never),
            ("Now and then", Explore::Sometimes),
            ("Often", Explore::Often),
        ] {
            explore = explore.child(
                chip(
                    format!("explore-{value:?}"),
                    name.into(),
                    Role::RadioButton,
                    settings.explore == value,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(|s| s.explore = value, w, cx);
                    this.refresh_suggestions(w, cx);
                })),
            );
        }
        let told = choices()
            .child(
                style::button("rate-some", "Rate some series…", false)
                    .on_click(cx.listener(|this, _, w, cx| this.show_knowing(View::Ask, w, cx))),
            )
            .child(
                style::button("compare-lists", "Compare two lists…", false).on_click(
                    cx.listener(|this, _, w, cx| this.show_knowing(View::Compare, w, cx)),
                ),
            )
            .child(
                style::button("look-inside", "Why these…", false)
                    .on_click(cx.listener(|this, _, w, cx| this.show_knowing(View::Inside, w, cx))),
            );
        section("What you want")
            .child(setting("Suggest", formats))
            .child(setting("Something different", explore))
            .child(note(
                "explore-note",
                "How many suggestions stray from what you usually watch. They say so.",
            ))
            .child(setting("Your taste", told))
            .child(note(
                "taste-note",
                "A few answers about series you know do a lot for a new profile. Comparing \
                 shows two lists without saying how each was made, to find out which way \
                 suggests better for you.",
            ))
            .into_any_element()
    }

    pub(crate) fn taste_section(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let wishes = self.wishes(cx);
        let panel = &self.settings_page.taste;
        // The model.
        let (said, has_model) = match (&panel.model, &self.taste.failed) {
            (Some(Ok(about)), _) => (
                format!(
                    "Trained {}, knows {} and {}",
                    about.trained,
                    count(about.films, "movie", "movies"),
                    count(about.series, "series", "series"),
                ),
                true,
            ),
            (Some(Err(why)), _) => (format!("Not used: {why}"), true),
            (None, Some(why)) => (format!("Not used: {why}"), false),
            (None, None) => ("None".into(), false),
        };
        // What Home's shelves were made with last.
        let with = &self.taste.with;
        let way = match self.taste.stamp {
            Some(_) => recommend::way(with.model, with.index),
            None => "Not made yet",
        };
        let listed = match &self.taste.index {
            Some(about) => format!(
                "{}, as of {}, {} of them described at length",
                count(about.shows, "series", "series"),
                about.fresh,
                digits(about.researched),
            ),
            None => "None. Only what the model or TMDB's lists know is suggested.".to_owned(),
        };
        let catalog = choices().child(match &panel.catalog {
            CatalogWork::Running(_) => style::busy(
                "refresh-catalog",
                "Bringing it up to date…",
                "The catalog is being read",
            )
            .into_any_element(),
            _ => {
                let text = match self.taste.index {
                    Some(_) => "Bring it up to date…",
                    None => "Get the series catalog…",
                };
                style::button("refresh-catalog", text, false)
                    .on_click(cx.listener(|this, _, w, cx| this.refresh_catalog(w, cx)))
                    .into_any_element()
            }
        });
        let catalog_said = match &panel.catalog {
            CatalogWork::None => None,
            CatalogWork::Running(said) | CatalogWork::Done(said) => Some(said.clone()),
        };
        let mut buttons = choices().child(if panel.choosing {
            style::busy(
                "choose-model",
                "Checking the file…",
                "The file is being read",
            )
            .into_any_element()
        } else {
            let text = match has_model {
                true => "Choose another file…",
                false => "Choose a model file…",
            };
            style::button("choose-model", text, false)
                .on_click(cx.listener(|this, _, w, cx| this.choose_model(w, cx)))
                .into_any_element()
        });
        if has_model && !panel.choosing {
            buttons = buttons.child(
                style::quiet("remove-model", "Stop using it")
                    .debug_selector(|| "remove-model".into())
                    .on_click(cx.listener(|this, _, w, cx| this.remove_model(w, cx))),
            );
        }
        let engine = section("How titles are suggested")
            .child(fact(
                "Made with",
                div()
                    .id("way-said")
                    .role(Role::Paragraph)
                    .aria_label(way)
                    .child(way),
            ))
            .child(fact(
                "Series catalog",
                div()
                    .id("catalog-said")
                    .role(Role::Paragraph)
                    .aria_label(SharedString::from(listed.clone()))
                    .child(listed),
            ))
            .child(setting("Catalog", catalog))
            .when_some(catalog_said, |section, said| {
                section.child(
                    note("catalog-status", said)
                        .role(Role::Status)
                        .debug_selector(|| "catalog-status".into()),
                )
            })
            .child(note(
                "catalog-note",
                "The catalog lists tens of thousands of series, old, new and little known, with \
                 what they are about, so that any of them can be suggested. Getting it takes \
                 about a quarter of an hour and 450 MB; later ones are quicker. It is read from \
                 TVmaze (tvmaze.com, CC BY-SA 4.0) and Wikidata (CC0). A small language model \
                 that compares descriptions comes from Hugging Face, once. None of them hears \
                 anything about you.",
            ))
            .child(fact(
                "Model",
                div()
                    .id("model-said")
                    .role(Role::Paragraph)
                    .aria_label(SharedString::from(said.clone()))
                    .child(said),
            ))
            .child(setting("Model file", buttons))
            .child(note(
                "model-note",
                "A recommendation model reads everything you have watched and rated at once, and \
                 finds what people with a taste like yours went on to enjoy. It runs on this \
                 computer: nothing about you is sent anywhere. Torflix comes without one; the \
                 guide in the source code says how to train it. A copy is kept with Torflix's \
                 own data, so the file can be moved.",
            ));

        // The history.
        let counts = panel.counts;
        let mut bring_more = None;
        let mut parts = vec![count(panel.titles, "title in all", "titles in all")];
        if self.knowing.found.is_some() {
            bring_more = Some(
                style::button("check-unclear", "Say which titles these are…", true)
                    .debug_selector(|| "check-unclear".into())
                    .on_click(
                        cx.listener(|this, _, w, cx| this.show_knowing(View::Unclear, w, cx)),
                    ),
            );
        }
        for (n, one, many) in [
            (counts.rated, "rated", "rated"),
            (counts.seen, "seen elsewhere", "seen elsewhere"),
            (counts.stopped, "stopped", "stopped"),
        ] {
            if n > 0 {
                parts.push(count(n, one, many));
            }
        }
        let said = parts.join(" · ");
        let busy = panel.importing();
        let bring = choices().child(if busy {
            style::busy(
                "import-history",
                "Bringing it in…",
                "A history is being read",
            )
            .into_any_element()
        } else {
            style::button("import-history", "Choose files…", false)
                .on_click(cx.listener(|this, _, w, cx| this.choose_history(w, cx)))
                .into_any_element()
        });
        let told = match &panel.import {
            Import::None => None,
            Import::Reading => Some("Reading the files…".to_owned()),
            Import::Asking(done, of) => Some(format!("Looking titles up on TMDB: {done} of {of}")),
            Import::Done(outcome) => Some(outcome.said(MISSED_SHOWN)),
            Import::Failed(why) => Some(format!("Nothing was brought in. {why}.")),
        };
        let mut history = section("What they are made from")
            .child(fact(
                "Your history",
                div()
                    .id("history-said")
                    .role(Role::Paragraph)
                    .aria_label(SharedString::from(said.clone()))
                    .child(said),
            ))
            .child(note(
                "history-note",
                "Every movie and series you watch here counts, by how you rated it (Y on a card \
                 or its page), by whether you finished it or gave up on it, and by how lately \
                 you watched it. A profile that syncs shares its ratings with your other \
                 devices.",
            ))
            .child(setting("From other services", bring));
        if let Some(told) = told {
            history = history.child(
                note("import-said", told)
                    .role(Role::Status)
                    .debug_selector(|| "import-said".into()),
            );
        }
        if let Some(more) = bring_more {
            history = history.child(choices().child(more));
        }
        history = history.child(note(
            "import-note",
            "Trakt, Letterboxd and IMDb let you download your history and ratings from their \
             account settings: choose the ZIP file, or the CSV and JSON files in it. For \
             Netflix, open Account, your profile, Viewing activity, and Download all. TMDB is \
             asked for the titles nothing here knows, by number or name. Bringing in the same \
             file again changes nothing, and what you are watching and following stays as it \
             is.",
        ));
        let mut own = choices().child(
            style::button("export-taste", "Save it to a file…", false)
                .on_click(cx.listener(|this, _, w, cx| this.export_taste(w, cx))),
        );
        own =
            match panel.forgetting {
                false => own.child(style::quiet("forget-taste", "Forget it…").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.settings_page.taste.forgetting = true;
                        cx.notify();
                    }),
                )),
                true => own
                    .child(
                        style::button("forget-taste-yes", "Yes, forget it", true)
                            .on_click(cx.listener(|this, _, w, cx| this.forget_taste(w, cx))),
                    )
                    .child(
                        style::quiet("forget-taste-no", "Keep it").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.settings_page.taste.forgetting = false;
                                cx.notify();
                            },
                        )),
                    ),
            };
        history = history.child(setting("What you said", own)).child(note(
            "own-note",
            "Your ratings, answers, favorites and what you hid, with how you compared lists. \
             All of it is kept on this computer, and on your other devices if this profile \
             syncs. Forgetting it leaves what you watched here, your watchlist and what you \
             follow, and cannot be undone.",
        ));
        vec![
            wishes,
            engine.into_any_element(),
            history.into_any_element(),
        ]
    }
}

/// Where a title page's Rate button was laid out, among the card bounds.
pub(crate) const RATE_KEY: u64 = 1 << 60;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_counts_read_well() {
        assert_eq!(count(1, "movie", "movies"), "1 movie");
        assert_eq!(count(999, "movie", "movies"), "999 movies");
        assert_eq!(count(12_000, "movie", "movies"), "12,000 movies");
        assert_eq!(count(1_234_567, "movie", "movies"), "1,234,567 movies");
    }
}
