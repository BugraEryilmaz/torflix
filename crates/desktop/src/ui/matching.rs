//! The part of the Correct page that matches a saved title to a film or
//! series of the catalog. See `crate::matching` for what that does.

use gpui::{
    App, Context, FontWeight, KeyDownEvent, Role, SharedString, Window, div, prelude::*, rgb,
};
use torflix_core::WorkId;
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind, ids};
use torflix_core::policy::names::episode_in;
use torflix_providers::Kind;
use torflix_providers::tmdb::Hit;

use crate::matching::{self, Guess, Matched};
use crate::ui::card::MUTED;
use crate::ui::discover::{Trouble, tmdb_trouble};
use crate::ui::field::{Field, Outcome};
use crate::ui::home::{Page, Shell};
use crate::ui::import::Target;
use crate::ui::settings::{TMDB, note, section};
use crate::ui::style;

/// Results listed. Fewer than Discover's: the name comes from a file, and
/// typing more of it finds the rest.
const RESULTS: usize = 6;

/// Looks a title up on TMDB. Tests answer without the network.
pub type LookUp = fn(
    &torflix_providers::Http,
    &str,
    TitleKind,
    u64,
) -> torflix_providers::Result<(CatalogTitle, Vec<CatalogEpisode>)>;

pub struct Matching {
    pub query: Field,
    /// Which episode it is, for a series.
    pub number: Field,
    pub(crate) guess: Option<Guess>,
    pub(crate) hits: Vec<Hit>,
    pub(crate) status: SharedString,
    /// The status says what went wrong.
    trouble: bool,
    pub(crate) busy: bool,
    /// What was asked for last. An older answer is dropped.
    generation: u64,
}

impl Matching {
    pub fn new(cx: &mut App) -> Self {
        Self {
            query: Field::new(cx.focus_handle(), torflix_core::model::TITLE_MAX, false),
            number: Field::new(cx.focus_handle(), 16, false),
            guess: None,
            hits: Vec::new(),
            status: SharedString::default(),
            trouble: false,
            busy: false,
            generation: 0,
        }
    }

    /// For another title: nothing is asked for it yet.
    pub(crate) fn reset(&mut self) {
        self.query.text.clear();
        self.query.select_all();
        self.number.text.clear();
        self.number.select_all();
        self.guess = None;
        self.hits.clear();
        self.stop();
    }

    /// Drop an answer still on its way.
    pub(crate) fn stop(&mut self) {
        self.generation += 1;
        self.busy = false;
        self.trouble = false;
        self.status = SharedString::default();
    }

    fn ask(&mut self, status: String) -> u64 {
        self.stop();
        self.busy = true;
        self.status = status.into();
        self.generation
    }

    fn failed(&mut self, said: impl Into<SharedString>) {
        self.busy = false;
        self.trouble = true;
        self.status = said.into();
    }
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Movie => "Film",
        Kind::Series => "Series",
    }
}

fn trouble_said(error: &str) -> String {
    match tmdb_trouble(error) {
        Trouble::Token => "TMDB did not accept the token. Settings has it.".into(),
        Trouble::Connection => {
            "TMDB could not be reached. Check the connection and try again.".into()
        }
        Trouble::Other => "TMDB did not answer as expected. Try again in a moment.".into(),
    }
}

impl Shell {
    /// Open the Correct page of the selected title at its match, with the
    /// name its file has searched for.
    pub(crate) fn match_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.correct_selected(window, cx);
        if self.page == Page::Import && matches!(self.import.target, Target::Correct { .. }) {
            self.import.matching.query.focus.focus(window, cx);
            self.load_guess(true, window, cx);
        }
    }

    /// Read what the title's file says it is, and fill the fields in. With
    /// `search`, look for it too.
    pub(crate) fn load_guess(&mut self, search: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Target::Correct { work, .. }, Some(profile)) =
            (&self.import.target, self.profile.as_ref().map(|p| p.id))
        else {
            return;
        };
        let work = *work;
        let generation = self.import.matching.generation;
        let reply = self.store.run(move |r| matching::guess(r, profile, work));
        cx.spawn_in(window, async move |this, cx| {
            let guess = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if !shell.still_matching(work, generation) {
                    return;
                }
                let matching = &mut shell.import.matching;
                match guess {
                    Ok(guess) => {
                        // What was typed meanwhile stays.
                        if matching.query.text.is_empty() {
                            matching.query.text = guess.named.title.clone();
                            matching.query.select_all();
                        }
                        let number = guess
                            .named
                            .episode
                            .or(guess.matched.as_ref().and_then(|(_, number)| *number));
                        if let Some((season, number)) = number
                            && matching.number.text.is_empty()
                        {
                            matching.number.text = format!("S{season} E{number}");
                            matching.number.select_all();
                        }
                        matching.guess = Some(guess);
                        if search {
                            shell.search_match(window, cx);
                        }
                    }
                    Err(e) => log::warn!("Cannot read what a title is: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The page is still about `work`, and nothing else was asked since.
    fn still_matching(&self, work: WorkId, generation: u64) -> bool {
        self.page == Page::Import
            && self.import.matching.generation == generation
            && matches!(self.import.target, Target::Correct { work: now, .. } if now == work)
    }

    fn matching_key(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let key = self.credentials.get(TMDB).filter(|k| !k.trim().is_empty());
        if key.is_none() {
            self.import.matching.failed(
                "Matching needs a TMDB read access token. Settings (S) says where to get one.",
            );
            cx.notify();
        }
        key
    }

    /// Search TMDB for the name in the field.
    pub(crate) fn search_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Target::Correct { work, .. } = self.import.target else {
            return;
        };
        let query = self.import.matching.query.text.trim().to_owned();
        if query.is_empty() {
            self.import
                .matching
                .failed("Type the name of a film or series");
            cx.notify();
            return;
        }
        let Some(key) = self.matching_key(cx) else {
            return;
        };
        let generation = self
            .import
            .matching
            .ask(format!("Searching TMDB for “{query}”"));
        self.import.matching.hits.clear();
        let (http, search) = (self.http.clone(), self.search_catalog);
        let asking = cx.background_spawn(async move { search(&http, &key, &query, None, 1) });
        cx.spawn_in(window, async move |this, cx| {
            let found = asking.await;
            let _ = this.update_in(cx, |shell, _, cx| {
                if !shell.still_matching(work, generation) {
                    return;
                }
                let matching = &mut shell.import.matching;
                match found {
                    Ok(found) if found.hits.is_empty() => {
                        matching.failed("TMDB knows no film or series by that name")
                    }
                    Ok(found) => {
                        matching.busy = false;
                        matching.status = SharedString::default();
                        matching.hits = found.hits;
                        // An episode's own kind first.
                        if episode_in(&matching.number.text).is_some() {
                            matching.hits.sort_by_key(|hit| hit.kind != Kind::Series);
                        }
                        matching.hits.truncate(RESULTS);
                    }
                    Err(e) => {
                        let error = e.to_string();
                        log::warn!("Cannot search for a match: {error}");
                        matching.failed(trouble_said(&error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Match the title to result `index`.
    pub(crate) fn match_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Target::Correct { work, card, .. }, Some(profile)) =
            (&self.import.target, self.profile.as_ref().map(|p| p.id))
        else {
            return;
        };
        let (work, card) = (*work, *card);
        let Some(hit) = self.import.matching.hits.get(index).cloned() else {
            return;
        };
        if self.import.matching.busy {
            return;
        }
        let kind = match hit.kind {
            Kind::Movie => TitleKind::Movie,
            Kind::Series => TitleKind::Series,
        };
        let number = episode_in(&self.import.matching.number.text);
        if kind == TitleKind::Series && number.is_none() {
            self.import
                .matching
                .failed("Say which episode it is, such as S1 E2");
            self.import.matching.number.focus.focus(window, cx);
            cx.notify();
            return;
        }
        let Some(key) = self.matching_key(cx) else {
            return;
        };
        let generation = self
            .import
            .matching
            .ask(format!("Matching it to “{}”", hit.name));
        let (http, look_up) = (self.http.clone(), self.look_up_catalog);
        let asking = cx.background_spawn(async move { look_up(&http, &key, kind, hit.id) });
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let found = asking.await.map_err(|e| e.to_string());
            let result = store
                .run(move |r| {
                    let id = match &found {
                        Ok((title, episodes)) => Some(r.save_catalog(title, episodes)?),
                        // What was saved of it before does as well.
                        Err(_) => r.catalog_by_id(ids::tmdb(kind), &hit.id.to_string())?,
                    };
                    let Some(saved) = id.map(|id| r.catalog(id)).transpose()?.flatten() else {
                        return Ok(Err(found.err().unwrap_or_default()));
                    };
                    let name = saved.title.name.clone();
                    let matched = matching::apply(r, profile, work, &saved, number)?;
                    Ok(Ok((name, matched)))
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| match result {
                // Done, wherever the viewer is by now.
                Ok(Ok((name, matched))) => {
                    let here = shell.still_matching(work, generation);
                    if let Some(session) = shell.session.as_mut().filter(|s| s.card == card) {
                        session.title = matched.work.title.clone().into();
                    }
                    shell.notice = matched_said(&name, &matched).into();
                    shell.background(crate::background::Command::Reconcile);
                    shell.sync_command(crate::sync::Command::Nudge);
                    if here {
                        shell.show_home(window, cx);
                    }
                    shell.refresh(here.then_some(card), window, cx);
                }
                _ if !shell.still_matching(work, generation) => {}
                Ok(Err(error)) => {
                    log::warn!("Cannot look a match up: {error}");
                    shell.import.matching.failed(trouble_said(&error));
                    cx.notify();
                }
                Err(e) => {
                    shell.import.matching.failed(format!("{e:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn match_query_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.import.matching.query.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.import.matching.query.key(event, cx) {
            Outcome::Submit => self.search_match(window, cx),
            Outcome::Cancel => self.import.focus.focus(window, cx),
            // The results are of the name before.
            Outcome::Changed => {
                self.import.matching.hits.clear();
                self.import.matching.stop();
            }
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    pub(crate) fn match_number_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.import.matching.number.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.import.matching.number.key(event, cx) {
            Outcome::Submit if self.import.matching.hits.is_empty() => {
                self.search_match(window, cx)
            }
            Outcome::Cancel => self.import.focus.focus(window, cx),
            Outcome::Changed if self.import.matching.trouble => self.import.matching.stop(),
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn match_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let matching = &self.import.matching;
        let query = matching
            .query
            .render("match-field", "Film or series", "Name", window)
            .on_key_down(cx.listener(Self::match_query_key))
            .on_click(cx.listener(|this, _, window, cx| {
                this.import.matching.query.focus.focus(window, cx);
                cx.notify();
            }));
        let number = matching
            .number
            .render("match-number", "Season and episode", "S1 E2", window)
            .on_key_down(cx.listener(Self::match_number_key))
            .on_click(cx.listener(|this, _, window, cx| {
                this.import.matching.number.focus.focus(window, cx);
                cx.notify();
            }));
        let mut hits = div().flex().flex_col().gap_2();
        for (i, hit) in matching.hits.iter().enumerate() {
            let name = match hit.year {
                Some(year) => format!("{} ({year})", hit.name),
                None => hit.name.clone(),
            };
            let kind = kind_word(hit.kind);
            hits = hits.child(
                style::tabbable(div())
                    .debug_selector(move || format!("match-{i}"))
                    .id(("match", i))
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("Match it to {name}, {kind}")))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgb(style::ROW))
                    .border_1()
                    .border_color(rgb(style::ROW))
                    .hover(|s| s.bg(rgb(style::ROW_HOVER)))
                    .active(|s| s.bg(rgb(style::PRESSED)))
                    .on_click(cx.listener(move |this, _, w, cx| this.match_to(i, w, cx)))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                            .child(style::pill(kind, style::Tone::Quiet)),
                    )
                    .when(!hit.overview.is_empty(), |row| {
                        row.child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .line_clamp(2)
                                .child(hit.overview.clone()),
                        )
                    }),
            );
        }
        let status = matching.status.clone();
        let color = if matching.trouble {
            style::WARNING
        } else {
            MUTED
        };
        section("Film or series")
            .child(note("match-note", about(matching.guess.as_ref())))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(query)
                    .child(number)
                    .child(
                        style::tab_button("search-match", "Search TMDB", false)
                            .on_click(cx.listener(|this, _, w, cx| this.search_match(w, cx))),
                    ),
            )
            .when(!status.is_empty(), |section| {
                section.child(
                    div()
                        .id("match-status")
                        .debug_selector(|| "match-status".into())
                        .role(Role::Status)
                        .aria_label(status.clone())
                        .text_sm()
                        .text_color(rgb(color))
                        .child(if matching.busy {
                            crate::ui::motion::waiting("match-ring", status, 0xffffff)
                        } else {
                            div().child(status)
                        }),
                )
            })
            .when(!matching.hits.is_empty(), |section| section.child(hits))
    }
}

/// What the section says above its fields.
fn about(guess: Option<&Guess>) -> String {
    let own = match guess.and_then(|g| g.matched.as_ref()) {
        Some((name, Some((season, number)))) => format!(
            "It is matched to “{name}”, S{season} E{number}. Search to match it to another."
        ),
        Some((name, None)) => {
            format!("It is matched to “{name}”. Search to match it to another.")
        }
        None => "Match it to give it a page with its details. The episodes of a series then \
                 share one card."
            .into(),
    };
    let others = match guess {
        Some(Guess { others: 0, .. }) | None => String::new(),
        Some(Guess { named, others, .. }) => {
            let (files, are) = match others {
                1 => ("other file", "is"),
                _ => ("other files", "are"),
            };
            format!(
                " {others} {files} named “{}” {are} matched to the same series with it.",
                named.title
            )
        }
    };
    format!("{own}{others}")
}

fn matched_said(name: &str, matched: &Matched) -> String {
    if matched.others == 0 && matched.left == 0 {
        return format!("Matched it to “{name}”");
    }
    let left = match matched.left {
        0 => String::new(),
        1 => ". 1 file stays unmatched: that episode is not listed, or is in the library already"
            .into(),
        n => format!(
            ". {n} files stay unmatched: their episodes are not listed, or are in the library \
             already"
        ),
    };
    match matched.others {
        0 => format!("Matched it to “{name}”{left}"),
        n => format!("Matched {} episodes to “{name}”{left}", n + 1),
    }
}
