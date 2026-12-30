//! What Torflix knows of the viewer's taste, on one page with four sides:
//! a few minutes of questions about known series, titles of an imported
//! history that could be one of several, a blind comparison of two ways to
//! suggest, and how each suggestion came to be. All of it can be left at any
//! moment, and what was said by then counts.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, Role, ScrollHandle,
    SharedString, Window, div, prelude::*, rgb,
};
use torflix_core::ProfileId;
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::{Opinion, SERIES_TRIED};
use torflix_providers::Kind;
use torflix_recommend::blend::{Detail, Origin};
use torflix_recommend::{Index, quiz, shelves};
use torflix_store::{Comparison, Mark, Picked, Side, Vote, What};

use crate::history::Found;
use crate::recommend::{self, Tally};
use crate::ui::card::MUTED;
use crate::ui::field::{Field, Outcome};
use crate::ui::home::{Page, Shell};
use crate::ui::settings::{TMDB, choices, note, plain_chip as chip, section};
use crate::ui::style;
use crate::ui::taste::Import;

/// Results of a search listed.
const RESULTS: usize = 8;
/// Suggestions explained of a shelf.
const EXPLAINED: usize = 40;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Ask,
    Unclear,
    Compare,
    Inside,
}

/// A series the viewer is asked about.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Asked {
    pub key: Key,
    pub name: String,
    pub year: Option<i32>,
    /// Its genres and language, and what it is about.
    facts: String,
    about: String,
}

impl Asked {
    fn named(&self) -> String {
        match self.year {
            Some(year) => format!("{} ({year})", self.name),
            None => self.name.clone(),
        }
    }
}

pub(crate) struct Answer {
    pub asked: Asked,
    /// None is that it is not seen.
    opinion: Option<Opinion>,
    /// What was said of it before, and the answer of this visit that this
    /// one took the place of. Undoing it brings both back.
    before: Option<Opinion>,
    replaced: Option<Box<Answer>>,
}

pub(crate) struct KnowingPage {
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    pub side: View,
    pub query: Field,
    hits: Vec<Asked>,
    status: SharedString,
    /// Chosen from a search, asked about before all else.
    chosen: Option<Asked>,
    /// What was answered on this visit, the oldest first.
    pub said: Vec<Answer>,
    /// What was said of titles before.
    before: Vec<(Key, Opinion)>,
    /// Suggestions are to be made again.
    pub(crate) changed: bool,
    index: Option<Arc<Index>>,
    /// Titles of a history to be told apart, and the profile it is for.
    pub found: Option<(ProfileId, Found)>,
    /// The lists shown side by side, and how the viewer voted.
    pub pair: Option<(Side, Side, Option<Vote>)>,
    looking: bool,
    turn: usize,
    tallies: Vec<Tally>,
    shelf: usize,
    picks: Vec<Picked>,
    /// How many titles are left out, and why.
    left: Vec<(usize, &'static str)>,
}

impl KnowingPage {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            side: View::Ask,
            query: Field::new(cx.focus_handle(), 200, false),
            hits: Vec::new(),
            status: SharedString::default(),
            chosen: None,
            said: Vec::new(),
            before: Vec::new(),
            changed: false,
            index: None,
            found: None,
            pair: None,
            looking: false,
            turn: 0,
            tallies: Vec::new(),
            shelf: 0,
            picks: Vec::new(),
            left: Vec::new(),
        }
    }

    /// Nothing of one profile is for another to see.
    pub(crate) fn reset(&mut self) {
        self.said.clear();
        self.before.clear();
        self.hits.clear();
        self.query.text.clear();
        self.query.select_all();
        self.status = SharedString::default();
        (self.chosen, self.found, self.pair, self.changed) = (None, None, None, false);
        (self.tallies, self.picks, self.left) = Default::default();
        self.turn = 0;
    }

    /// Whether something was said that suggestions do not know yet.
    pub(crate) fn left_changed(&self) -> bool {
        self.changed || self.index.is_some()
    }

    /// Every judgment there is, the latest one of each title.
    fn answered(&self) -> Vec<(Key, Opinion)> {
        let now: HashMap<Key, Option<Opinion>> =
            self.said.iter().map(|a| (a.asked.key, a.opinion)).collect();
        let before = self.before.iter().filter(|(k, _)| !now.contains_key(k));
        let said = self
            .said
            .iter()
            .filter_map(|a| Some((a.asked.key, a.opinion?)));
        before.copied().chain(said).collect()
    }

    #[cfg(test)]
    pub(crate) fn ask_again(&mut self, asked: Asked) {
        self.chosen = Some(asked);
    }

    /// The title asked about now.
    pub(crate) fn asked(&self) -> Option<Asked> {
        if let Some(chosen) = &self.chosen {
            return Some(chosen.clone());
        }
        let unseen = self.said.iter().filter(|a| a.opinion.is_none());
        let apart: HashSet<Key> = unseen.map(|a| a.asked.key).collect();
        let at = quiz::next(quiz::starters(), &self.answered(), &apart)?;
        Some(of_starter(&quiz::starters()[at]))
    }
}

fn language_name(code: &str) -> &str {
    let named = [
        ("en", "English"),
        ("de", "German"),
        ("fr", "French"),
        ("es", "Spanish"),
        ("it", "Italian"),
        ("ja", "Japanese"),
        ("ko", "Korean"),
        ("zh", "Chinese"),
        ("da", "Danish"),
        ("sv", "Swedish"),
        ("no", "Norwegian"),
        ("tr", "Turkish"),
        ("pt", "Portuguese"),
        ("nl", "Dutch"),
        ("pl", "Polish"),
        ("ru", "Russian"),
        ("hi", "Hindi"),
        ("ar", "Arabic"),
        ("he", "Hebrew"),
        ("th", "Thai"),
        ("fi", "Finnish"),
        ("is", "Icelandic"),
        ("cs", "Czech"),
        ("uk", "Ukrainian"),
    ];
    named
        .iter()
        .find(|(c, _)| *c == code)
        .map_or(code, |(_, name)| name)
}

fn facts(genres: &[String], language: &str) -> String {
    let mut parts = vec![genres[..genres.len().min(3)].join(", ")];
    if !language.is_empty() {
        parts.push(language_name(language).to_owned());
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" · ")
}

fn of_starter(starter: &quiz::Starter) -> Asked {
    Asked {
        key: starter.key(),
        name: starter.name.clone(),
        year: Some(starter.year),
        facts: facts(&starter.genres, &starter.language),
        about: starter.about.clone(),
    }
}

/// Digits of the answers, best first.
const ANSWERS: [(&str, Opinion); 4] = [
    ("4", Opinion::Loved),
    ("3", Opinion::Liked),
    ("2", Opinion::Neutral),
    ("1", Opinion::Disliked),
];

const VOTES: [(&str, &str, Vote); 5] = [
    ("1", "The first list", Vote::Left),
    ("2", "The second list", Vote::Right),
    ("3", "Both", Vote::Both),
    ("4", "Neither", Vote::Neither),
    ("5", "Skip", Vote::Skip),
];

fn origin_name(origin: Origin) -> &'static str {
    match origin {
        Origin::Model => "the model",
        Origin::About => "what it is about",
        Origin::Facts => "makers, cast and genres",
        Origin::Listed => "TMDB's lists",
        Origin::New => "new series",
        Origin::Niche => "little-known series",
        Origin::Popular => "well-known series",
        Origin::Stray => "a change on purpose",
    }
}

/// How a suggestion came to be, in a line or two.
fn explain(pick: &Picked) -> (String, String) {
    let because = &pick.because;
    let kind = because.kind.as_deref();
    let named = || shelves::named(&because.names, because.names.len(), because.tie, kind);
    let line = because
        .line
        .as_ref()
        .filter(|line| Some(*line) != because.kind.as_ref());
    let why = match (line, because.names.is_empty(), &because.note) {
        (Some(line), ..) => format!("{line}. {}", named()),
        (None, false, _) => named(),
        (None, true, Some(note)) => note.clone(),
        (None, true, None) => String::new(),
    };
    let detail = because.detail.as_deref();
    let Some(detail) = detail.and_then(|d| serde_json::from_str::<Detail>(d).ok()) else {
        return (
            why,
            "No details: it was not chosen from the series catalog".into(),
        );
    };
    let from: Vec<&str> = detail.from.iter().map(|o| origin_name(*o)).collect();
    let mut parts = detail.parts.clone();
    parts.retain(|(_, v)| v.abs() >= 0.005);
    parts.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    let parts: Vec<String> = parts.iter().map(|(n, v)| format!("{n} {v:+.2}")).collect();
    let mut said = format!("Found by {}. Score: {}.", from.join(", "), parts.join(", "));
    if !detail.missing.is_empty() {
        said += &format!(" Not known: {}.", detail.missing.join(", "));
    }
    (why, said)
}

impl Shell {
    /// Open the page at one of its sides.
    pub(crate) fn show_knowing(&mut self, side: View, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Page::Knowing);
        self.knowing.side = side;
        self.knowing.status = SharedString::default();
        self.knowing.focus.focus(window, cx);
        match side {
            View::Ask => self.load_answers(cx),
            View::Unclear => {}
            View::Compare => {
                self.load_tallies(cx);
                if self.knowing.pair.is_none() {
                    self.next_pair(window, cx);
                }
            }
            View::Inside => self.load_inside(self.knowing.shelf, cx),
        }
        cx.notify();
    }

    /// Suggestions follow what was said once the page is left, not after
    /// every answer.
    pub(crate) fn leave_knowing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.knowing.index = None;
        if std::mem::take(&mut self.knowing.changed) {
            // What stands on Home is made anew, so it is seen from its start,
            // also when the next reading finds nothing new.
            self.shelves.clear();
            self.reading.shown = None;
            self.history_changed(window, cx);
        }
    }

    // The questions

    fn load_answers(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self
            .store
            .run(move |r| r.history(profile, torflix_store::now_ms()));
        let index = recommend::catalog_folder(&self.paths.data).in_use();
        let opened = cx
            .background_executor()
            .spawn(async move { index.and_then(|path| Index::open(&path).ok()).map(Arc::new) });
        cx.spawn(async move |this, cx| {
            let history = reply.await.unwrap_or_default();
            let of = |rating: f32| match rating {
                r if r >= 8.5 => Opinion::Loved,
                r if r >= 7. => Opinion::Liked,
                r if r > 5. => Opinion::Neutral,
                _ => Opinion::Disliked,
            };
            let before = history.iter().filter_map(|t| {
                let said = t.rating.map(of).or(t.opinion);
                let said = said.or(t.favorite.then_some(Opinion::Loved));
                // Watched for long without a word: liked well enough.
                let watched = t.episodes >= SERIES_TRIED;
                Some((t.key, said.or(watched.then_some(Opinion::Liked))?))
            });
            let before: Vec<_> = before.collect();
            let _ = this.update(cx, |shell, cx| {
                if shell.profile.as_ref().is_some_and(|p| p.id == profile) {
                    shell.knowing.before = before;
                    cx.notify();
                }
            });
            let index = opened.await;
            let _ = this.update(cx, |shell, _| {
                if shell.page == Page::Knowing {
                    shell.knowing.index = index;
                }
            });
        })
        .detach();
    }

    /// Save what was said of the title asked about, or that it is not seen.
    pub(crate) fn answer(&mut self, opinion: Option<Opinion>, cx: &mut Context<Self>) {
        let Some(asked) = self.knowing.asked() else {
            return;
        };
        self.knowing.chosen = None;
        self.knowing.status = SharedString::default();
        // Said again, it counts as said last.
        let said = &mut self.knowing.said;
        let earlier = said.iter().position(|a| a.asked.key == asked.key);
        let replaced = earlier.map(|at| Box::new(said.remove(at)));
        let before = self.marks.opinions.get(&asked.key).copied();
        self.save_opinion(&asked, opinion, cx);
        self.knowing.said.push(Answer {
            asked,
            opinion,
            before,
            replaced,
        });
        cx.notify();
    }

    fn save_opinion(&mut self, asked: &Asked, opinion: Option<Opinion>, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let had = self.marks.opinions.contains_key(&asked.key);
        match opinion {
            Some(opinion) => drop(self.marks.opinions.insert(asked.key, opinion)),
            None => drop(self.marks.opinions.remove(&asked.key)),
        }
        if opinion.is_none() && !had {
            // Not having seen it says nothing, and so nothing is saved.
            return;
        }
        self.knowing.changed = true;
        let mark = Mark {
            key: asked.key,
            episode: None,
            what: What::Opinion,
            value: opinion.map_or(0, Opinion::value),
            at_ms: torflix_store::now_ms(),
            name: Some(asked.name.clone()),
            year: asked.year,
        };
        let reply = self.store.run(move |r| r.set_mark(profile, &mark));
        cx.spawn(async move |this, cx| {
            if let Err(e) = reply.await {
                let _ = this.update(cx, |shell, cx| {
                    shell.report(format!("Not saved: {e:#}"), cx)
                });
            }
        })
        .detach();
    }

    /// Take the last answer back and ask again.
    pub(crate) fn unanswer(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.knowing.said.pop() else {
            return;
        };
        if last.opinion != last.before {
            self.save_opinion(&last.asked, last.before, cx);
        }
        self.knowing.said.extend(last.replaced.map(|a| *a));
        self.knowing.chosen = Some(last.asked);
        cx.notify();
    }

    fn ask_about(&mut self, asked: Asked, window: &mut Window, cx: &mut Context<Self>) {
        self.knowing.chosen = Some(asked);
        self.knowing.hits.clear();
        self.knowing.query.text.clear();
        self.knowing.query.select_all();
        self.knowing.status = SharedString::default();
        self.knowing.focus.focus(window, cx);
        cx.notify();
    }

    /// Look for a series among those known here.
    fn search_known(&mut self) {
        let query = self.knowing.query.text.trim().to_owned();
        self.knowing.hits.clear();
        if query.chars().count() < 2 {
            return;
        }
        let plain = torflix_recommend::import::plain_name(&query);
        let starters = quiz::starters().iter();
        let mut hits: Vec<Asked> = starters
            .filter(|s| torflix_recommend::import::plain_name(&s.name).contains(&plain))
            .map(of_starter)
            .collect();
        if let Some(index) = &self.knowing.index {
            for at in index.search(&query, RESULTS) {
                let show = index.show(at);
                if let Some(key) = show.key()
                    && hits.iter().all(|h| h.key != key)
                {
                    hits.push(Asked {
                        key,
                        name: show.name.clone(),
                        year: show.year(),
                        facts: facts(&show.genres, &show.language),
                        about: String::new(),
                    });
                }
            }
        }
        // The very name first.
        hits.sort_by_key(|h| torflix_recommend::import::plain_name(&h.name) != plain);
        hits.truncate(RESULTS);
        self.knowing.hits = hits;
    }

    /// Ask TMDB for it.
    fn search_further(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.knowing.query.text.trim().to_owned();
        if query.is_empty() {
            return;
        }
        let Some(key) = self.credentials.get(TMDB).filter(|k| !k.trim().is_empty()) else {
            if self.knowing.hits.is_empty() {
                self.knowing.status = "Not found here. With a TMDB token (Settings › Accounts \
                                       and keys) Torflix can look further."
                    .into();
            } else {
                let first = self.knowing.hits[0].clone();
                self.ask_about(first, window, cx);
            }
            return;
        };
        self.knowing.status = format!("Searching TMDB for “{query}”").into();
        let (http, search) = (self.http.clone(), self.search_catalog);
        let asked = query.clone();
        let asking = cx.background_spawn(async move {
            search(&http, &key, &asked, None, 1).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let found = asking.await;
            let _ = this.update(cx, |shell, cx| {
                if shell.knowing.query.text.trim() != query {
                    return;
                }
                match found {
                    Ok(found) => {
                        let hits = found.hits.into_iter().take(RESULTS).map(|hit| Asked {
                            key: match hit.kind {
                                Kind::Movie => (TitleKind::Movie, hit.id),
                                Kind::Series => (TitleKind::Series, hit.id),
                            },
                            name: hit.name,
                            year: hit.year,
                            facts: match hit.kind {
                                Kind::Movie => "Movie".into(),
                                Kind::Series => "Series".into(),
                            },
                            about: hit.overview,
                        });
                        shell.knowing.hits = hits.collect();
                        shell.knowing.status = match shell.knowing.hits.is_empty() {
                            true => "TMDB knows no title by that name".into(),
                            false => SharedString::default(),
                        };
                    }
                    Err(e) => {
                        log::warn!("Cannot search TMDB: {e}");
                        shell.knowing.status = "TMDB did not answer. Try again in a moment.".into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn favorite_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.knowing.query.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.knowing.query.key(event, cx) {
            Outcome::Submit => self.search_further(window, cx),
            Outcome::Cancel => {
                self.knowing.hits.clear();
                self.knowing.query.text.clear();
                self.knowing.query.select_all();
                self.knowing.focus.focus(window, cx);
            }
            Outcome::Changed => self.search_known(),
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    // The history

    /// Take the viewer's word for the titles that were unclear.
    pub(crate) fn settle_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((profile, mut found)) = self.knowing.found.take() else {
            return;
        };
        found.settle();
        let marks = found.marks();
        let reply = self.store.run(move |r| r.import_marks(profile, &marks));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                match saved {
                    Ok(changed) => {
                        shell.settings_page.taste.import = Import::Done(found.outcome(changed));
                        shell.history_changed(window, cx);
                    }
                    Err(e) => {
                        // It can be tried again.
                        shell.knowing.found = Some((profile, found));
                        shell.report(format!("Not saved: {e:#}"), cx);
                        return;
                    }
                }
                if shell.page == Page::Knowing {
                    shell.go_back(window, cx);
                }
            });
        })
        .detach();
    }

    // The comparison

    fn load_tallies(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self.store.run(move |r| {
            let history = r.history(profile, torflix_store::now_ms())?;
            Ok(recommend::tally(&r.comparisons(profile)?, &history))
        });
        cx.spawn(async move |this, cx| {
            if let Ok(tallies) = reply.await {
                let _ = this.update(cx, |shell, cx| {
                    shell.knowing.tallies = tallies;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn next_pair(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        if self.knowing.looking {
            return;
        }
        self.knowing.looking = true;
        self.knowing.pair = None;
        let turn = self.knowing.turn;
        self.knowing.turn += 1;
        // Which side is which is a coin's toss.
        let swap = std::hash::RandomState::new().hash_one(turn) & 1 == 1;
        let (store, data) = (self.store.clone(), self.paths.data.clone());
        let host = crate::ui::suggestions::Host(cx.background_executor().clone());
        cx.spawn_in(window, async move |this, cx| {
            let made = recommend::pair(&store, &host, data, profile, turn, swap).await;
            let _ = this.update(cx, |shell, cx| {
                shell.knowing.looking = false;
                match made {
                    _ if shell.profile.as_ref().is_none_or(|p| p.id != profile) => {}
                    Ok(Some((left, right))) => shell.knowing.pair = Some((left, right, None)),
                    Ok(None) => {
                        shell.knowing.status = "There is nothing to compare: it takes a \
                                                recommendation model or a series catalog, and \
                                                lists that differ."
                            .into();
                    }
                    Err(e) => shell.report(format!("The lists could not be made: {e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn vote(&mut self, vote: Vote, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let Some((left, right, said @ None)) = self.knowing.pair.as_mut() else {
            return;
        };
        *said = Some(vote);
        let comparison = Comparison {
            at_ms: torflix_store::now_ms(),
            left: left.clone(),
            right: right.clone(),
            vote,
        };
        let reply = self
            .store
            .run(move |r| r.save_comparison(profile, &comparison));
        cx.spawn(async move |this, cx| {
            let saved = reply.await;
            let _ = this.update(cx, |shell, cx| match saved {
                Ok(()) => shell.load_tallies(cx),
                Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    // How suggestions came to be

    fn load_inside(&mut self, shelf: usize, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        self.knowing.shelf = shelf;
        let id = recommend::SHELVES[shelf].0;
        let reply = self.store.run(move |r| {
            let now = torflix_store::now_ms();
            let feedback = r.feedback(profile)?;
            let left = vec![
                (r.history(profile, now)?.len(), "of your history"),
                (
                    feedback.iter().filter(|f| f.watchlist.is_some()).count(),
                    "on the watchlist",
                ),
                (r.suppressed(profile, now)?.len(), "hidden or put off"),
            ];
            Ok((r.picks(profile, id)?, left))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((picks, left)) = reply.await {
                let _ = this.update(cx, |shell, cx| {
                    if shell.knowing.shelf == shelf {
                        (shell.knowing.picks, shell.knowing.left) = (picks, left);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn knowing_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let held = event.keystroke.modifiers;
        if held.control || held.alt || held.platform || self.knowing.query.focus.is_focused(window)
        {
            return;
        }
        match (self.knowing.side, key) {
            (_, "escape") => self.go_back(window, cx),
            (View::Ask, "0" | "space") => self.answer(None, cx),
            (View::Ask, "backspace" | "u") => self.unanswer(cx),
            (View::Ask, "/") => self.knowing.query.focus.focus(window, cx),
            (View::Ask, key) => match ANSWERS.iter().find(|(k, _)| *k == key) {
                Some((_, opinion)) => self.answer(Some(*opinion), cx),
                None => return,
            },
            (View::Compare, "n") if self.knowing.pair.as_ref().is_some_and(|p| p.2.is_some()) => {
                self.next_pair(window, cx)
            }
            (View::Compare, key) => match VOTES.iter().find(|(k, ..)| *k == key) {
                Some((_, _, vote)) => self.vote(*vote, cx),
                None => return,
            },
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn ask_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let page = &self.knowing;
        let answers = page.answered().len();
        let new = page.before.is_empty() && page.said.is_empty();
        let mut body = div().flex().flex_col().gap_6();
        if new {
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(note(
                        "knowing-import",
                        "Do you have a history on Netflix, Trakt, Letterboxd or IMDb? It says \
                         more than any questions.",
                    ))
                    .child(
                        style::tab_button("knowing-bring", "Bring it in…", false).on_click(
                            cx.listener(|this, _, w, cx| {
                                this.show_settings_at(
                                    crate::ui::settings::Category::Recommendations,
                                    w,
                                    cx,
                                )
                            }),
                        ),
                    ),
            );
        }
        let progress = match answers {
            0 => "Each answer sharpens what is suggested. Finish whenever you like.".to_owned(),
            n if n < quiz::ENOUGH => {
                let left = quiz::ENOUGH - n;
                format!("{n} answered. About {left} more would help; finish whenever you like.")
            }
            n => format!("{n} answered. That is plenty: more still helps a little."),
        };
        body = body.child(
            note("knowing-progress", progress)
                .role(Role::Status)
                .debug_selector(|| "knowing-progress".into()),
        );
        body = match page.asked() {
            Some(asked) => {
                let rated = self.marks.rating(asked.key, None);
                let heading: SharedString = asked.named().into();
                let mut buttons = choices();
                for (key, opinion) in ANSWERS {
                    let now = self.marks.opinions.get(&asked.key) == Some(&opinion);
                    let name = opinion.name();
                    buttons = buttons.child(
                        style::tab_button(
                            SharedString::from(format!("answer-{key}")),
                            &format!("{name}  {key}"),
                            now,
                        )
                        .aria_label(SharedString::from(name))
                        .aria_keyshortcuts(key)
                        .debug_selector(move || format!("answer-{key}"))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.answer(Some(opinion), cx)),
                        ),
                    );
                }
                buttons = buttons.child(
                    style::tab_button("answer-0", "Haven't seen it  0", false)
                        .aria_label("Haven't seen it")
                        .aria_keyshortcuts("0")
                        .on_click(cx.listener(|this, _, _, cx| this.answer(None, cx))),
                );
                body.child(
                    div()
                        .id("knowing-asked")
                        .role(Role::Group)
                        .aria_label(SharedString::from(format!(
                            "{heading}. {}. {}",
                            asked.facts, asked.about
                        )))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_5()
                        .rounded_lg()
                        .bg(rgb(style::PANEL))
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(heading),
                        )
                        .when(!asked.facts.is_empty(), |card| {
                            card.child(div().text_sm().text_color(rgb(MUTED)).child(asked.facts))
                        })
                        .when(!asked.about.is_empty(), |card| {
                            card.child(div().line_clamp(3).child(asked.about))
                        })
                        .when_some(rated, |card, rating| {
                            card.child(note(
                                "knowing-rated",
                                format!(
                                    "You rated it {rating} of 10, which stays and counts before \
                                     what you say here."
                                ),
                            ))
                        })
                        .child(buttons),
                )
            }
            None => body.child(note(
                "knowing-done",
                "That was all there is to ask. Add any other series below.",
            )),
        };
        let page = &self.knowing;
        let mut row = choices();
        if !page.said.is_empty() {
            row = row.child(
                style::quiet("knowing-back-one", "Take the last answer back")
                    .on_click(cx.listener(|this, _, _, cx| this.unanswer(cx))),
            );
        }
        row = row.child(
            style::tab_button("knowing-finish", "Finish", answers > 0)
                .debug_selector(|| "knowing-finish".into())
                .on_click(cx.listener(|this, _, w, cx| this.go_back(w, cx))),
        );
        body = body.child(row);

        let field = page
            .query
            .render(
                "knowing-field",
                "A series you love, or do not",
                "Name",
                window,
            )
            .on_key_down(cx.listener(Self::favorite_key))
            .on_click(cx.listener(|this, _, window, cx| {
                this.knowing.query.focus.focus(window, cx);
                cx.notify();
            }));
        let mut hits = div().flex().flex_col().gap_2();
        for (i, hit) in page.hits.iter().enumerate() {
            let named = hit.named();
            let asked = hit.clone();
            hits = hits.child(
                style::tabbable(div())
                    .id(("knowing-hit", i))
                    .debug_selector(move || format!("knowing-hit-{i}"))
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("{named}, {}", hit.facts)))
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .items_center()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgb(style::ROW))
                    .hover(|s| s.bg(rgb(style::ROW_HOVER)))
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.ask_about(asked.clone(), w, cx)),
                    )
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(named))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(hit.facts.clone()),
                    ),
            );
        }
        let mut search = section("Add one of your own")
            .child(note(
                "knowing-search-note",
                "Type the name of a favorite, or of one you could not stand. Enter looks on TMDB.",
            ))
            .child(field);
        if !page.status.is_empty() {
            search = search.child(note("knowing-status", page.status.clone()).role(Role::Status));
        }
        body = body.child(search.child(hits));
        if !page.said.is_empty() {
            let mut said = choices();
            for (i, answer) in page.said.iter().enumerate().rev().take(40) {
                let word = answer.opinion.map_or("not seen", Opinion::name);
                let again = answer.asked.clone();
                said = said.child(
                    chip(
                        format!("said-{i}"),
                        format!("{} · {word}", answer.asked.name),
                        Role::Button,
                        false,
                    )
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.ask_about(again.clone(), w, cx)),
                    ),
                );
            }
            body = body.child(section("Your answers").child(said));
        }
        body
    }

    fn unclear_view(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let mut body = div().flex().flex_col().gap_6();
        let Some((_, found)) = &self.knowing.found else {
            return body.child(note("unclear-none", "Every title of the history is clear."));
        };
        body = body.child(note(
            "unclear-note",
            "These could be one of several titles, or go by another name in the file. Nothing \
             is brought in of them before you say so. What you are watching and following here \
             stays as it is.",
        ));
        for (i, unsure) in found.unsure.iter().enumerate() {
            let mut options = choices();
            for (o, option) in unsure.options.iter().enumerate() {
                let kind = match option.key.0 {
                    TitleKind::Movie => "movie",
                    TitleKind::Series => "series",
                };
                let text = match option.year {
                    Some(year) => format!("{} ({year}), {kind}", option.name),
                    None => format!("{}, {kind}", option.name),
                };
                options = options.child(
                    chip(
                        format!("unclear-{i}-{o}"),
                        text,
                        Role::RadioButton,
                        unsure.chosen == Some(o),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some((_, found)) = this.knowing.found.as_mut() {
                            found.unsure[i].chosen = Some(o);
                        }
                        cx.notify();
                    })),
                );
            }
            options = options.child(
                chip(
                    format!("unclear-{i}-none"),
                    "None of these".into(),
                    Role::RadioButton,
                    unsure.chosen.is_none(),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some((_, found)) = this.knowing.found.as_mut() {
                        found.unsure[i].chosen = None;
                    }
                    cx.notify();
                })),
            );
            let name = SharedString::from(unsure.title.name.clone());
            body = body.child(
                div()
                    .id(("unclear", i))
                    .role(Role::Group)
                    .aria_label(name.clone())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(options),
            );
        }
        let count = found.unsure.iter().filter(|u| u.chosen.is_some()).count();
        let text = match count {
            1 => "Bring in this 1 title".to_owned(),
            n => format!("Bring in these {n} titles"),
        };
        body.child(
            choices().child(
                style::tab_button("settle", &text, true)
                    .debug_selector(|| "settle".into())
                    .on_click(cx.listener(|this, _, w, cx| this.settle_import(w, cx))),
            ),
        )
    }

    fn compare_view(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let page = &self.knowing;
        let mut body = div().flex().flex_col().gap_6().child(note(
            "compare-note",
            "Two lists made for you in two ways. Which would you rather watch from? How each \
             was made is shown after you say. Your votes are kept apart: they do not change \
             what is suggested.",
        ));
        if page.looking {
            body = body.child(crate::ui::motion::waiting(
                "compare-ring",
                "Making two lists…",
                0xffffff,
            ));
        } else if !page.status.is_empty() {
            body = body.child(note("compare-status", page.status.clone()).role(Role::Status));
        }
        if let Some((left, right, vote)) = &page.pair {
            let list = |id: &'static str, name: &'static str, side: &Side| {
                let mut rows = div().flex().flex_col().gap_2();
                for title in &side.titles {
                    rows = rows.child(div().child(title.name.clone()));
                }
                let said: Vec<&str> = side.titles.iter().map(|t| t.name.as_str()).collect();
                let said = format!("{name}: {}", said.join(", "));
                div()
                    .id(id)
                    .role(Role::Group)
                    .aria_label(SharedString::from(said))
                    .flex_1()
                    .min_w(gpui::rems(16.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(style::PANEL))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(rows)
                    // Only once it can no longer sway the vote.
                    .when(vote.is_some(), |list| {
                        list.child(
                            div()
                                .text_sm()
                                .text_color(rgb(style::GOOD))
                                .child(side.method.clone()),
                        )
                    })
            };
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .child(list("compare-left", "The first list", left))
                    .child(list("compare-right", "The second list", right)),
            );
            body = match vote {
                None => {
                    let mut votes = choices();
                    for (key, name, vote) in VOTES {
                        votes = votes.child(
                            style::tab_button(
                                SharedString::from(format!("vote-{key}")),
                                &format!("{name}  {key}"),
                                false,
                            )
                            .aria_label(name)
                            .aria_keyshortcuts(key)
                            .on_click(cx.listener(move |this, _, _, cx| this.vote(vote, cx))),
                        );
                    }
                    body.child(votes)
                }
                Some(_) => {
                    let said: SharedString = format!(
                        "The first came from: {}. The second from: {}.",
                        left.method, right.method
                    )
                    .into();
                    body.child(note("compare-said", said).role(Role::Status))
                        .child(
                            choices().child(
                                style::tab_button("compare-next", "Compare two others  N", true)
                                    .on_click(cx.listener(|this, _, w, cx| this.next_pair(w, cx))),
                            ),
                        )
                }
            };
        }
        let page = &self.knowing;
        // While a vote is open the count could tell which list is which.
        let open = page.pair.as_ref().is_some_and(|p| p.2.is_none());
        if !page.tallies.is_empty() && !open {
            let mut so_far = section("So far");
            for (i, t) in page.tallies.iter().enumerate() {
                let said = format!(
                    "{}: preferred {} of {} times, liked along with the other {}, neither {}. \
                     Of its {} titles you tried {}, went on with {} and enjoyed {}.",
                    t.method,
                    t.preferred,
                    t.lists,
                    t.both,
                    t.neither,
                    t.titles,
                    t.tried,
                    t.continued,
                    t.enjoyed
                );
                so_far = so_far.child(
                    div()
                        .id(("tally", i))
                        .role(Role::Paragraph)
                        .aria_label(SharedString::from(said.clone()))
                        .child(said),
                );
            }
            body = body.child(so_far);
        }
        body
    }

    fn inside_view(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let page = &self.knowing;
        let mut shelves = choices();
        for (i, (id, _)) in recommend::SHELVES.iter().enumerate() {
            let mut name = (*id).to_owned();
            name[..1].make_ascii_uppercase();
            shelves = shelves.child(
                chip(
                    format!("inside-{i}"),
                    name,
                    Role::RadioButton,
                    page.shelf == i,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.load_inside(i, cx))),
            );
        }
        let left = page.left.iter().filter(|(n, _)| *n > 0);
        let left: Vec<String> = left.map(|(n, what)| format!("{n} {what}")).collect();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(note(
                "inside-note",
                "How each suggestion came to be. This is worked out and kept on this computer \
                 only.",
            ))
            .child(shelves);
        if !left.is_empty() {
            body = body.child(note(
                "inside-left",
                format!("Never suggested: {}.", left.join(", ")),
            ));
        }
        if page.picks.is_empty() {
            return body.child(note("inside-none", "Nothing is on this shelf."));
        }
        for (i, pick) in page.picks.iter().take(EXPLAINED).enumerate() {
            let (why, how) = explain(pick);
            let name = match pick.year {
                Some(year) => format!("{}. {} ({year})", i + 1, pick.name),
                None => format!("{}. {}", i + 1, pick.name),
            };
            body = body.child(
                div()
                    .id(("inside-pick", i))
                    .role(Role::Group)
                    .aria_label(SharedString::from(format!("{name}. {why}. {how}")))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(div().text_sm().child(why))
                    .child(div().text_sm().text_color(rgb(MUTED)).child(how)),
            );
        }
        body
    }

    pub(crate) fn knowing_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (heading, body) = match self.knowing.side {
            View::Ask => ("What do you think of these?", self.ask_view(window, cx)),
            View::Unclear => ("Which titles are these?", self.unclear_view(cx)),
            View::Compare => ("Which list is better?", self.compare_view(cx)),
            View::Inside => ("How suggestions came to be", self.inside_view(cx)),
        };
        div()
            .id("knowing")
            .key_context("Knowing")
            .on_action(cx.listener(|_, _: &crate::ui::home::TabNext, window, cx| {
                window.focus_next(cx);
                cx.notify();
            }))
            .on_action(
                cx.listener(|_, _: &crate::ui::home::TabPrevious, window, cx| {
                    window.focus_prev(cx);
                    cx.notify();
                }),
            )
            .role(Role::Main)
            .aria_label(heading)
            .track_focus(&self.knowing.focus)
            .on_key_down(cx.listener(Self::knowing_key))
            .size_full()
            .flex()
            .flex_col()
            .child(self.nav_bar(window, cx))
            .child(self.page_header("knowing", heading.into(), SharedString::default(), cx))
            .child(
                div()
                    .id("knowing-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.knowing.scroll)
                    .p_6()
                    .text_color(rgb(style::FOCUS))
                    .child(div().max_w(gpui::rems(60.)).child(body)),
            )
            .into_any_element()
    }
}
