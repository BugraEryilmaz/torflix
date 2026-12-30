//! Home beyond the library: Up Next, Newly Available, Coming Soon,
//! Recommended, Watchlist and Favorites, the marks on titles, opening a card's
//! title page, and having suggestions made in the background.
//!
//! Everything Home shows is read from the database, so it works offline.

use std::collections::HashSet;

use gpui::{Context, SharedString, Window};
use torflix_core::ProfileId;
use torflix_core::catalog::{TitleKind, ids};
use torflix_core::policy::suggest::Key;
use torflix_store::TitleRef;

use crate::recommend;
use crate::ui::home::Shell;
use crate::ui::library::{Open, cached_artwork};
use crate::ui::settings::TMDB;
use crate::ui::taste::turn_down_items;

/// Suggestions are made on GPUI's threads.
pub(crate) struct Host(pub gpui::BackgroundExecutor);

impl recommend::Host for Host {
    fn version(&self) -> &str {
        crate::updates::VERSION
    }

    async fn work<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> T {
        self.0.spawn(async move { work() }).await
    }
}

/// What the shell knows of the suggestions it makes.
#[derive(Default)]
pub(crate) struct Tasting {
    /// What they were last made from.
    pub stamp: Option<u64>,
    /// What they were made with, and what that still lacks.
    pub with: recommend::With,
    /// The index of series they were made from.
    pub index: Option<torflix_recommend::IndexAbout>,
    /// Why the chosen model could not be used.
    pub failed: Option<SharedString>,
    /// What TMDB said it does not have, not asked for again until Torflix
    /// starts anew.
    pub gone: HashSet<recommend::Fetch>,
}

impl Shell {
    /// Make the profile's suggestions again if anything they are made from
    /// changed, ask TMDB for what is missing, and show them. Nothing is
    /// asked without a TMDB token, and what cannot be fetched is tried again
    /// the next time.
    pub(crate) fn refresh_suggestions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        // Generated sample shelves are for layout checks, not a profile.
        if self.samples > 0 {
            return;
        }
        if self.suggesting {
            self.suggest_again = true;
            return;
        }
        self.suggesting = true;
        cx.spawn_in(window, async move |this, cx| {
            let made = Self::suggest(&this, profile, cx).await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.suggesting = false;
                if let Err(e) = made {
                    log::warn!("Suggestions could not be made: {e:#}");
                }
                if std::mem::take(&mut shell.suggest_again) {
                    shell.refresh_suggestions(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Make and fetch in turn until nothing is missing.
    async fn suggest(
        this: &gpui::WeakEntity<Self>,
        profile: ProfileId,
        cx: &mut gpui::AsyncWindowContext,
    ) -> anyhow::Result<()> {
        let mut waiting = false;
        // Nothing is asked for twice, so this comes to an end.
        let mut asked: HashSet<recommend::Fetch> = HashSet::new();
        let mut last_round = false;
        loop {
            let (store, data, last, key, http, mut apart) = this.update(cx, |shell, _| {
                (
                    shell.store.clone(),
                    shell.paths.data.clone(),
                    shell.taste.stamp,
                    shell.credentials.get(TMDB).filter(|k| !k.trim().is_empty()),
                    shell.http.clone(),
                    shell.taste.gone.clone(),
                )
            })?;
            let host = Host(cx.background_executor().clone());
            if let Some(made) = recommend::make(&store, &host, data, profile, last).await? {
                waiting |= made.changed;
                this.update_in(cx, |shell, window, cx| {
                    shell.taste.stamp = Some(made.stamp);
                    shell.taste.with = recommend::With {
                        model: made.model,
                        index: made.index.is_some(),
                        unknown: made.unknown,
                        numberless: made.numberless,
                    };
                    shell.taste.index = made.index;
                    if let Some(why) = &made.failed {
                        log::warn!("The recommendation model was not used: {why}");
                    }
                    shell.taste.failed = made.failed.map(SharedString::from);
                    // Shelves do not shift again and again while a long
                    // history is looked up: the first and the last show.
                    if shell.all_suggested.is_empty() && std::mem::take(&mut waiting) {
                        shell.refresh(None, window, cx);
                    }
                })?;
            }
            let with = this.update(cx, |shell, _| shell.taste.with.clone())?;
            let Some(key) = key.filter(|_| !last_round) else {
                break;
            };
            apart.extend(&asked);
            let now = torflix_store::now_ms();
            let batch = store
                .run(move |r| recommend::due(r, profile, &with, &apart, now))
                .await?;
            if batch.is_empty() {
                break;
            }
            asked.extend(&batch);
            // Their posters are all that Home lacks.
            let faces = batch.iter().all(|f| matches!(f, recommend::Fetch::Card(_)));
            let (send, receive) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = send.send_blocking(recommend::fetch(&http, &key, &store, &batch));
            });
            let fetched = receive.recv().await?;
            let active = this.update_in(cx, |shell, window, cx| {
                shell.taste.gone.extend(fetched.gone);
                waiting |= faces && fetched.saved > 0;
                if faces && std::mem::take(&mut waiting) {
                    shell.refresh(None, window, cx);
                }
                shell.profile.as_ref().is_some_and(|p| p.id == profile)
            })?;
            if let Some(why) = fetched.failure {
                log::info!("Suggestions not refreshed: {why}");
                // What did come is put to use.
                last_round = true;
            }
            if !active {
                break;
            }
        }
        if waiting {
            this.update_in(cx, |shell, window, cx| shell.refresh(None, window, cx))?;
        }
        Ok(())
    }

    /// Play from anywhere but its page: the player's opening card answers
    /// at once and holds the screen while the page finds a source under it.
    pub(crate) fn hold_opening(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::home::Page;
        if self.session.is_some() || matches!(self.page, Page::Title | Page::Player) {
            return;
        }
        self.navigate(Page::Player);
        self.discover.looking = None;
        self.handoff = true;
        self.ask(window, cx);
        self.holding = Some(name.into());
        self.player_focus.focus(window, cx);
    }

    /// Open the title page a card stands for. A saved title opens from the
    /// database, so it works offline; one only suggested is looked up. With
    /// `play`, a movie then plays its best source.
    pub(crate) fn open_card(
        &mut self,
        open: Open,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if play {
            self.hold_opening(open.title.name.clone(), window, cx);
        }
        let again = open.clone();
        let title = open.title.clone();
        let wanted = open.catalog;
        let reply = self.store.run(move |r| {
            let id = match wanted {
                Some(id) => Some(id),
                None => r.catalog_by_id(ids::tmdb(title.kind), &title.tmdb_id.to_string())?,
            };
            match id {
                Some(id) => r.catalog(id),
                None => Ok(None),
            }
        });
        let artwork = self.paths.cache.join("artwork");
        // Whichever title the viewer opened last wins, saved or looked up.
        // A title search still running is superseded.
        self.discover.generation += 1;
        self.discover.searching = false;
        self.discover.status = format!("Opening “{}” · Esc to stop", open.title.name).into();
        self.notice = format!("Opening “{}”… Esc stops", open.title.name).into();
        cx.notify();
        let generation = self.discover.generation;
        // The title opens only where, and while, it was asked for.
        let from = self.page;
        let epoch = self.discover.open_epoch;
        cx.spawn_in(window, async move |this, cx| {
            let found = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match found {
                _ if shell.discover.generation != generation => {}
                _ if shell.page != from || shell.discover.open_epoch != epoch => {
                    shell.discover.status = SharedString::default();
                    shell.discover.choosing = false;
                    if shell.notice.starts_with("Opening") {
                        shell.notice = SharedString::default();
                    }
                    cx.notify();
                }
                Ok(Some(catalog)) => {
                    let poster = catalog
                        .title
                        .poster
                        .as_deref()
                        .and_then(|p| cached_artwork(&artwork, p));
                    let episode = open.episode.and_then(|(season, number)| {
                        catalog
                            .episodes
                            .iter()
                            .position(|e| e.season == season && e.number == Some(number))
                    });
                    shell.discover.status = SharedString::default();
                    // The title page takes the wish to choose a source; an
                    // episode's card acts on it once the episode is chosen.
                    let choosing = shell.discover.choosing;
                    shell.show_title(catalog, poster, play, window, cx);
                    if let Some(index) = episode {
                        if let Some(view) = shell.discover.title.as_mut() {
                            view.season = open.episode.map(|(s, _)| s);
                        }
                        // An episode's card plays it, as a movie's does.
                        if play {
                            shell.play_episode(index, window, cx);
                        } else {
                            shell.select_episode(index, window, cx);
                            if choosing {
                                shell.choose_source(window, cx);
                            }
                        }
                    }
                }
                Ok(None) => {
                    shell.discover.status = SharedString::default();
                    shell.open_suggested(&open.title, play, window, cx)
                }
                Err(e) => {
                    shell.end_handoff(window, cx);
                    shell.discover.choosing = false;
                    shell.discover.status = SharedString::default();
                    shell.fail(
                        format!("“{}” could not be opened. Try again.", again.title.name),
                        crate::ui::home::Retry::OpenCard(Box::new(again), play),
                        format!("{e:#}"),
                        cx,
                    )
                }
            });
        })
        .detach();
    }

    /// Remember which suggestions stood in sight on Home, so that those passed
    /// over day after day make room for others. One day counts once.
    pub(crate) fn note_shown(&self) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let bounds = self.card_bounds.borrow();
        let size = self.window_size;
        let seen = |id: &u64| {
            bounds.get(id).is_some_and(|b| {
                let middle = b.center();
                let zero = gpui::px(0.);
                (zero..size.width).contains(&middle.x) && (zero..size.height).contains(&middle.y)
            })
        };
        let works = self.shelves.iter().flat_map(|s| s.works.iter());
        let shown: Vec<Key> = works
            .filter(|w| w.suggestion && seen(&w.id))
            .filter_map(|w| Some(w.open.as_ref()?.title.key()))
            .collect();
        if !shown.is_empty() {
            let now = torflix_store::now_ms();
            // Nobody waits for it, and nothing is lost if it fails.
            drop(self.store.run(move |r| r.expose(profile, &shown, now)));
        }
    }

    /// Look up a title that is not saved yet, as a search result opens.
    fn open_suggested(
        &mut self,
        title: &TitleRef,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.credentials.has(TMDB) {
            self.end_handoff(window, cx);
            self.report(
                format!(
                    "“{}” is not saved on this computer yet. Add a TMDB token in Settings (S) \
                     to open it.",
                    title.name
                ),
                cx,
            );
            return;
        }
        let hit = torflix_providers::tmdb::Hit {
            id: title.tmdb_id,
            kind: match title.kind {
                TitleKind::Movie => torflix_providers::Kind::Movie,
                TitleKind::Series => torflix_providers::Kind::Series,
            },
            name: title.name.clone(),
            year: title.year,
            overview: title.overview.clone(),
            poster: title.poster.clone(),
        };
        self.look_up(hit, play, window, cx);
    }

    /// The card selected on Home.
    fn selected_open(&self) -> Option<(Open, bool)> {
        let work = self.selected_work()?;
        Some((work.open.clone()?, work.suggestion))
    }

    /// T on Home: the selected card's title page.
    pub(crate) fn details_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected_open() {
            Some((open, _)) => self.open_card(open, false, window, cx),
            None => {
                self.notice = "This card has no title page. Correct its title with E to link it \
                               to the catalog."
                    .into();
                cx.notify();
            }
        }
    }

    /// Save a favorite, then reload Home.
    fn feedback(
        &mut self,
        title: TitleRef,
        favorite: Option<bool>,
        done: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self
            .store
            .run(move |r| r.set_feedback(profile, &title, favorite, None));
        self.notice = done.into();
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match saved {
                Ok(()) => {
                    shell.sync_command(crate::sync::Command::Nudge);
                    shell.refresh(None, window, cx);
                    // Liking a title adds a seed: fetch its related titles.
                    shell.refresh_suggestions(window, cx);
                    shell.load_marks(cx);
                }
                Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// F on Home: like the selected card's title, or stop liking it.
    pub(crate) fn favorite_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((open, _)) = self.selected_open().filter(|(o, _)| o.title.tmdb_id != 0) else {
            self.notice = "Only TMDB catalog titles can be favorites".into();
            cx.notify();
            return;
        };
        let on = !self.favorites.contains(&open.title.key());
        self.set_favorite(open.title, on, window, cx);
    }

    pub(crate) fn set_favorite(
        &mut self,
        title: TitleRef,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let done = if on {
            format!("Added “{}” to Favorites", title.name)
        } else {
            format!("Removed “{}” from Favorites", title.name)
        };
        if on {
            self.favorites.insert(title.key());
        } else {
            self.favorites.remove(&title.key());
        }
        self.feedback(title, Some(on), done, window, cx);
    }

    /// V on Home: keep the selected card's title for later, or no longer.
    pub(crate) fn watchlist_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((open, _)) = self.selected_open().filter(|(o, _)| o.title.tmdb_id != 0) else {
            self.notice = "Only TMDB catalog titles can be on the watchlist".into();
            cx.notify();
            return;
        };
        self.toggle_watchlist(open.title, window, cx);
    }

    /// Put `title` on the watchlist, or take it off. It says nothing of what
    /// the viewer likes, so suggestions stay as they are.
    pub(crate) fn toggle_watchlist(
        &mut self,
        title: TitleRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let on = !self.watchlist.contains(&title.key());
        if on {
            self.watchlist.insert(title.key());
            self.notice = format!("Added “{}” to the watchlist", title.name).into();
        } else {
            self.watchlist.remove(&title.key());
            self.notice = format!("Removed “{}” from the watchlist", title.name).into();
        }
        let reply = self
            .store
            .run(move |r| r.set_watchlist(profile, &title, on));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                match saved {
                    Ok(()) => {
                        shell.sync_command(crate::sync::Command::Nudge);
                        shell.refresh(None, window, cx);
                    }
                    Err(e) => shell.report(format!("Not saved: {e:#}"), cx),
                }
                shell.load_marks(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// X on Home: ask why the selected suggestion is turned down.
    pub(crate) fn dismiss_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((open, true)) = self.selected_open() else {
            self.notice = "Only suggestions can be turned down".into();
            cx.notify();
            return;
        };
        let card = self.selected_work().map(|w| w.id);
        let bounds = card.and_then(|id| self.card_bounds.borrow().get(&id).copied());
        let at = bounds.map_or(gpui::point(gpui::px(200.), gpui::px(200.)), |b| {
            gpui::point(b.left() + gpui::px(24.), b.top() + gpui::px(24.))
        });
        self.turning_down = Some(open.title);
        self.open_menu(at, turn_down_items(), window, cx);
    }

    /// U on Home: take the last such answer back.
    pub(crate) fn undo_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((title, why)) = self.turned_down.pop() else {
            self.notice = "Nothing to bring back".into();
            cx.notify();
            return;
        };
        self.notice = format!("Brought back “{}”", title.name).into();
        self.say(title, why, false, window, cx);
    }

    /// Read what the active profile says of titles: which it likes, keeps
    /// for later, rated, saw elsewhere and stopped.
    pub(crate) fn load_marks(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let reply = self.store.run(move |r| {
            let history = r.history(profile, torflix_store::now_ms())?;
            let stopped = history.iter().filter(|t| t.stopped).map(|t| t.key);
            let marks = crate::ui::taste::Marks::of(r.marks(profile)?, stopped.collect());
            Ok((r.feedback(profile)?, marks))
        });
        cx.spawn(async move |this, cx| {
            let Ok((feedback, marks)) = reply.await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                if shell.profile.as_ref().map(|p| p.id) != Some(profile) {
                    return;
                }
                shell.marks = marks;
                shell.favorites = feedback
                    .iter()
                    .filter(|f| f.favorite)
                    .map(|f| f.title.key())
                    .collect();
                shell.watchlist = feedback
                    .iter()
                    .filter(|f| f.watchlist.is_some())
                    .map(|f| f.title.key())
                    .collect();
                cx.notify();
            });
        })
        .detach();
    }
}
