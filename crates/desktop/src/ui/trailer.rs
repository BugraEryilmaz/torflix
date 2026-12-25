//! Trailer on a title's page: which video it is, playing it in the window
//! and coming back. A trailer is not viewing. It has no history to save to,
//! so nothing that follows from one happens: see [`Session::trailer`].
//!
//! [`Session::trailer`]: crate::ui::playback::Session::trailer

use std::sync::Arc;

use gpui::{AnyElement, Context, Window, prelude::*};
use torflix_core::catalog::{TitleKind, Video, choose_trailer};

use crate::trailers;
use crate::ui::home::{Retry, Shell};
use crate::ui::library;
use crate::ui::settings::TMDB;
use crate::ui::style;

/// Reads a title's videos from TMDB. Tests answer without the network.
pub type ReadVideos =
    fn(&torflix_providers::Http, &str, TitleKind, u64) -> torflix_providers::Result<Vec<Video>>;

#[cfg(not(test))]
pub use torflix_providers::meta::videos as read_videos;

#[cfg(test)]
pub fn read_videos(
    _: &torflix_providers::Http,
    _: &str,
    _: TitleKind,
    _: u64,
) -> torflix_providers::Result<Vec<Video>> {
    Ok(Vec::new())
}

impl Shell {
    /// The trailer of the open title, for this profile: a series' own, not
    /// one of its seasons'.
    pub(crate) fn trailer(&self) -> Option<&Video> {
        let title = &self.discover.title.as_ref()?.catalog.title;
        let settings = &self.settings;
        let mut languages = settings.audio_languages.clone();
        languages.extend(settings.understood.iter().cloned());
        choose_trailer(
            title.videos.as_deref()?,
            &languages,
            title.original_language.as_deref(),
        )
    }

    /// Ask TMDB for the videos of a title that was saved without them. One
    /// that is looked up brings them along.
    pub(crate) fn want_videos(&mut self, cx: &mut Context<Self>) {
        let Some(view) = &self.discover.title else {
            return;
        };
        let title = &view.catalog.title;
        if title.videos.is_some() {
            return;
        }
        let (id, kind) = (view.catalog.id, title.kind);
        let Some(tmdb) = torflix_store::TitleRef::of_catalog(title).map(|t| t.tmdb_id) else {
            return;
        };
        let Some(token) = self.credentials.get(TMDB).filter(|k| !k.trim().is_empty()) else {
            return;
        };
        let (http, read, store) = (self.http.clone(), self.read_videos, self.store.clone());
        let asking = cx.background_spawn(async move { read(&http, &token, kind, tmdb) });
        cx.spawn(async move |this, cx| {
            let videos = match asking.await {
                Ok(videos) => videos,
                Err(e) => {
                    log::info!("No trailers from TMDB: {e:#}");
                    return;
                }
            };
            let keep = videos.clone();
            if let Err(e) = store.run(move |r| r.save_videos(id, &keep)).await {
                log::warn!("Cannot keep a title's trailers: {e:#}");
            }
            let _ = this.update(cx, |shell, cx| {
                let view = shell.discover.title.as_mut();
                if let Some(view) = view.filter(|view| view.catalog.id == id) {
                    Arc::make_mut(&mut view.catalog).title.videos = Some(videos);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The button among the open title's others, when it has a trailer.
    pub(crate) fn trailer_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.trailer()?;
        Some(if self.starting() {
            style::unavailable(
                "title-trailer",
                "Trailer",
                "Unavailable while a source is starting",
            )
            .into_any_element()
        } else {
            style::tab_button("title-trailer", "Trailer", false)
                .track_focus(&self.discover.trailer_focus)
                .aria_description("Plays from YouTube")
                .aria_keyshortcuts("T")
                .on_click(cx.listener(|this, _, w, cx| this.play_trailer(w, cx)))
                .into_any_element()
        })
    }

    /// Play the open title's trailer.
    pub(crate) fn play_trailer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.starting() {
            return;
        }
        let (Some(key), Some(view)) = (
            self.trailer().map(|video| video.key.clone()),
            &self.discover.title,
        ) else {
            return;
        };
        let work = library::trailer(&view.catalog.title.name, key);
        self.discover.trailer_pressed = self.discover.trailer_focus.is_focused(window);
        self.play_card(&work, window, cx);
    }

    /// Whether what plays, or opens, is a trailer.
    pub(crate) fn trailer_plays(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.trailer.is_some())
    }

    /// The trailer's page is back: the keys go where they were.
    pub(crate) fn trailer_ended(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.discover.trailer_pressed) {
            self.discover.trailer_focus.focus(window, cx);
        }
    }

    /// Say why YouTube's video `key` did not play, with the browser as the
    /// way on.
    pub(crate) fn trailer_failed(&mut self, key: &str, error: &str, cx: &mut Context<Self>) {
        self.fail(
            format!("The trailer could not be played: {}.", trailers::why(error)),
            Retry::Browser(Video::page(key)),
            error.to_owned(),
            cx,
        );
    }
}
