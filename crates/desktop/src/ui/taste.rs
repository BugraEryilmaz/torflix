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
use torflix_core::policy::taste::{RATINGS, SERIES_TRIED, rating_name};
use torflix_core::{ProfileId, WorkId};
use torflix_recommend::About;
use torflix_store::{Mark, MarkCount, TitleRef, What};

use crate::history;
use crate::recommend;
use crate::ui::home::{Page, Shell};
use crate::ui::menu::{Command, MenuItem};
use crate::ui::settings::{TMDB, choices, fact, note, section, setting};
use crate::ui::style;

/// Digits choose a rating in the menu, 0 a 10.
const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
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

/// The active profile's marks, for the pages to show.
#[derive(Default)]
pub(crate) struct Marks {
    pub ratings: HashMap<(Key, Option<Number>), u8>,
    pub seen: HashSet<Key>,
    /// Stopped, and not watched again since.
    pub stopped: HashSet<Key>,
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
                What::Stopped => {}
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
        (self.titles, self.counts) = Default::default();
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    format!("{text} {}", if n == 1 { one } else { many })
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
            (What::Stopped, _) => {
                self.marks.stopped.insert(key);
                let leaves = match key.0 {
                    TitleKind::Series => "it leaves Home, is not followed",
                    TitleKind::Movie => "it leaves Continue Watching",
                };
                self.notice =
                    format!("Stopped “{name}”: {leaves}, and speaks against titles like it").into();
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

    /// The history says something new: send it on, show it, and make
    /// suggestions from it.
    fn history_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_command(crate::sync::Command::Nudge);
        self.load_marks(cx);
        self.refresh(None, window, cx);
        self.refresh_suggestions(window, cx);
        self.load_taste(cx);
    }

    /// A title played to its end and nothing follows it: say how to rate
    /// it, unless it is rated.
    pub(crate) fn ask_rating(&mut self, work: WorkId, window: &mut Window, cx: &mut Context<Self>) {
        let reply = self.store.run(move |r| {
            let titles = r.work_titles()?;
            Ok(titles.get(&work).cloned())
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some((link, title))) = reply.await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                // The last episode ended the series: that is what is rated.
                let of = Rated {
                    title,
                    episode: None,
                };
                let busy = shell.session.is_some() || shell.autoplay.is_some();
                let rated = shell.marks.rating(of.title.key(), None).is_some();
                if busy || rated || of.title.tmdb_id == 0 || !shell.notice.is_empty() {
                    return;
                }
                let what = match link.episode {
                    Some(_) => format!("How is “{}”? Press Y to rate it.", of.name()),
                    None => format!("How was “{}”? Press Y to rate it.", of.name()),
                };
                shell.notice = what.into();
                shell.rating_asked = Some((of, shell.notice.clone()));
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
        let (store, http, key, model) = this.update(cx, |shell, _| {
            (
                shell.store.clone(),
                shell.http.clone(),
                shell.credentials.get(TMDB).filter(|k| !k.trim().is_empty()),
                recommend::model_file(&shell.paths.data),
            )
        })?;
        let read = cx
            .background_executor()
            .spawn(async move { history::read(&paths, &model) });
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
        let marks = found.marks();
        let changed = store.run(move |r| r.import_marks(profile, &marks)).await?;
        Ok(found.outcome(changed))
    }

    pub(crate) fn taste_section(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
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
            (None, None) => (
                "None. Suggestions come from the titles TMDB lists as related.".into(),
                false,
            ),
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
        let mut parts = vec![count(panel.titles, "title in all", "titles in all")];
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
        history = history.child(note(
            "import-note",
            "Trakt, Letterboxd and IMDb let you download your history and ratings from their \
             account settings: choose the ZIP file, or the CSV and JSON files in it. TMDB is \
             asked for the titles the model does not know, by number or name. Bringing in the \
             same file again changes nothing.",
        ));
        vec![engine.into_any_element(), history.into_any_element()]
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
