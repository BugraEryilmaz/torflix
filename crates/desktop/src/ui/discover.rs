//! Discover: search TMDB, open a movie or series, read its details, move
//! between seasons and episodes, then compare sources from every enabled
//! provider and add or play one.
//!
//! Catalog lookups, artwork, source searches, torrent resolution and stream
//! checks run on workers. Every reply carries the generation it was asked
//! for, so leaving a page or asking again drops stale replies.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, PathPromptOptions, Role,
    ScrollHandle, SharedString, Window, div, img, prelude::*, px, rgb,
};
use torflix_core::catalog::{CatalogEpisode, TitleKind, ids};
use torflix_core::policy::health::{Health, Outcome};
use torflix_core::policy::release::{
    Candidate, Capability, Ranked, Tier, Verified, automatic, confident, merge, rank,
};
use torflix_core::policy::switch::{Compat, Cut, compatibility};
use torflix_core::policy::torrent::{named_video, videos};
use torflix_providers::Kind;
use torflix_providers::meta::Found;
use torflix_providers::search::{self, Event as SearchEvent};
use torflix_providers::tmdb::Hit;
use torflix_store::{CatalogImported, CatalogLink, SavedCatalog};
use torflix_torrent::{Cancel, Metainfo};

use crate::sources;
use crate::ui::card::{ACCENT, MUTED, SURFACE};
use crate::ui::field::{Field, Outcome as FieldOutcome};
use crate::ui::home::{Page, Retry, Shell, button_style};
use crate::ui::menu::{Command, MenuItem};
use crate::ui::motion;
use crate::ui::seasons::{Offer, can_download, offer};
use crate::ui::settings::{
    TMDB, choices, note, plain_chip as chip, section, section_beside, setting,
};
use crate::ui::status::{ahead, episode_day, now_ms, today};
use crate::ui::style;

/// The source search gives up waiting for providers after this long.
/// Long enough for a Torznab endpoint to use its whole
/// `INDEXER_TIMEOUT`, with time left for a text search after a fast refusal.
const SEARCH_DEADLINE: Duration = Duration::from_secs(75);
/// A search begun as a saved source started is the title page's own for
/// this long. Later, what the indexers list may have changed.
const EARLY_FOR: Duration = Duration::from_secs(90);

/// The search for the other releases of a movie or episode, begun when its
/// saved torrent was asked to play. A torrent can have gone silent since it
/// was saved; if this one is given up, the title page goes on with a search
/// that is seconds old rather than starting one. Nothing shows it meanwhile.
pub struct Early {
    request: search::Request,
    pub(crate) started: Instant,
    events: async_channel::Receiver<SearchEvent>,
}
/// Rows of ranked sources shown before "Show all".
const SHOWN: usize = 12;

/// How many of the ranked sources show before the viewer asks for all: the
/// first [`SHOWN`], and none past the last that surely is this title. The
/// ones that may be something else stay folded away below it, unless
/// nothing else was found.
fn folded(ranked: &[Ranked]) -> usize {
    ranked
        .iter()
        .rposition(|r| r.tier == Tier::Recommended)
        .map_or(ranked.len(), |last| last + 1)
        .min(SHOWN)
}

/// Artwork larger than this is not cached.
const ARTWORK_MAX: usize = 5 << 20;

/// One provider's part in a source search.
#[derive(Clone, Debug, PartialEq)]
pub enum ProviderState {
    Searching,
    Found {
        count: usize,
        seconds: f64,
    },
    Failed(String),
    /// In its cooldown after earlier failures.
    Skipped(String),
}

/// What kept TMDB from answering, as far as the viewer can act on it.
pub(crate) enum Trouble {
    Token,
    Connection,
    Other,
}

pub(crate) fn tmdb_trouble(error: &str) -> Trouble {
    let lower = error.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if says(&["401", "unauthori", "invalid api key"]) {
        Trouble::Token
    } else if says(&["dns", "connect", "timed out", "no answer within", "network"]) {
        Trouble::Connection
    } else {
        Trouble::Other
    }
}

/// How far a genre's popular titles, or a search's results, have been read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Browse {
    /// The last page shown, from 1.
    pub page: u32,
    /// There may be another.
    pub more: bool,
    /// It is being read.
    pub asking: bool,
    /// The last one asked for did not come.
    pub failed: bool,
    /// More was asked for, and there was no more.
    pub ended: bool,
    /// What is being read did not come the time before.
    pub again: bool,
    /// The one kind the last page lacks, when the other came.
    pub lacks: Option<Kind>,
}

/// A genre as one of its filters left it.
struct GenreRead {
    genre: String,
    kind: Option<TitleKind>,
    hits: Vec<Hit>,
    browse: Browse,
    missing: Vec<Kind>,
    selected: usize,
    scrolled: gpui::Point<gpui::Pixels>,
}

impl Browse {
    /// Left for another filter: what was being read is asked for again.
    fn left(mut self) -> Self {
        if self.asking {
            self.asking = false;
            self.failed = self.page == 0 || self.again;
        }
        self
    }

    /// A first page part of which did not come: it is asked for again
    /// before the next.
    fn partial() -> Self {
        Self {
            page: 0,
            more: true,
            failed: true,
            ..Default::default()
        }
    }
}

/// This many results are in sight together with their heading.
const ONE_WINDOW: usize = 4;

/// TMDB lists this many titles to a page: fewer are all there is.
const FULL_PAGE: usize = 20;

/// Choosing, resolving, checking and saving one candidate.
pub enum Adding {
    /// Finding the best source that works: several are asked at once.
    Choosing,
    Resolving,
    /// The torrent has several videos and none is clearly the work.
    ChoosingFile {
        metainfo: Arc<Metainfo>,
        videos: Vec<usize>,
        /// The file Up and Down moved to, as a place in `videos`.
        at: usize,
    },
    Checking,
    Saving,
}

/// Why playing a newly saved source must not take over a title's saved
/// position: it resumes, and the new source may be another cut.
fn keep_current(
    sources: &[torflix_store::SavedSource],
    (hash, file): (&str, usize),
    mut target: Cut,
    resumes: bool,
) -> Option<String> {
    let is_target =
        |s: &&torflix_store::SavedSource| s.info_hash.eq_ignore_ascii_case(hash) && s.file == file;
    let current = sources.iter().find(|s| s.current)?;
    if !resumes || is_target(&current) {
        return None;
    }
    // Only a runtime the player measured for this file counts: a listing's
    // runtime is a claim, and the title opens at the saved position with
    // no check by the player.
    target.duration = sources
        .iter()
        .find(is_target)
        .and_then(|s| s.duration_ms)
        .map(|ms| ms as f64 / 1000.);
    match compatibility(&crate::ui::switching::cut(current, None), &target) {
        Compat::Compatible => None,
        Compat::Uncertain(why) | Compat::Incompatible(why) => Some(why),
    }
}

pub struct SourceSearch {
    pub candidates: Vec<Candidate>,
    pub ranked: Vec<Ranked>,
    pub providers: Vec<(String, ProviderState)>,
    pub done: bool,
    pub show_all: bool,
    /// Each indexer's own line is unfolded.
    pub show_providers: bool,
    /// Every row shows its release's own name, and not only the chosen one.
    pub show_names: bool,
    /// The releases the Play in progress asks for their torrents, in the
    /// order it asks them, how many of them it has asked so far, and whether
    /// one of their starts is being read yet.
    pub picks: Vec<Candidate>,
    pub asked: usize,
    pub reading: bool,
    /// The releases whose starts Play is reading now, and the ones it was
    /// still reading when another played: each row that was read says how
    /// that ended.
    pub starting: Vec<Candidate>,
    pub passed: Vec<Candidate>,
    /// The candidate being added and whether to play it after. Rows can
    /// move while it runs, so it is found again by `same_release`.
    pub adding: Option<(Candidate, bool, Adding, Cancel)>,
    pub status: SharedString,
    /// The release chosen with the keyboard, by candidate index, so it
    /// stays chosen as rows move. `FIRST_ROW` stands for whichever row
    /// ranks first. None while the keys move between episodes instead.
    pub cursor: Option<usize>,
    pub(crate) started: Instant,
    /// Torznab and feed labels, most trusted first: as when the search
    /// began, or as since reordered in Settings.
    trusted: Vec<String>,
    /// What this computer can show, as last ranked for.
    capability: Capability,
}

/// The source cursor on whichever row ranks first.
const FIRST_ROW: usize = usize::MAX;

impl SourceSearch {
    /// Where the keyboard's release is in the ranked list.
    pub fn cursor_at(&self) -> Option<usize> {
        let chosen = self.cursor?;
        Some(
            self.ranked
                .iter()
                .position(|r| r.index == chosen)
                .unwrap_or(0),
        )
    }

    /// Play begins to look for the best source that works, starting from
    /// candidate `best`. The candidates as they are now, which the steps of
    /// the search refer to: rows may move while it runs.
    pub(crate) fn begin_choosing(&mut self, best: usize, cancel: Cancel) -> Arc<Vec<Candidate>> {
        let snapshot = Arc::new(self.candidates.clone());
        self.picks = sources::picks(&snapshot, &self.ranked)
            .into_iter()
            .map(|(index, _)| snapshot[index].clone())
            .collect();
        (self.asked, self.reading) = (0, false);
        self.starting.clear();
        self.passed.clear();
        self.adding = Some((snapshot[best].clone(), true, Adding::Choosing, cancel));
        self.status = "Checking which sources answer".into();
        snapshot
    }
}

pub struct TitleView {
    pub catalog: Arc<SavedCatalog>,
    pub poster: Option<PathBuf>,
    pub season: Option<u32>,
    /// Index into the catalog's episodes.
    pub episode: Option<usize>,
    /// The library title for the selected movie or episode.
    pub work: Option<torflix_core::Work>,
    pub search: Option<SourceSearch>,
    /// The active profile's follow and watched episodes, for a series.
    pub following: crate::ui::following::Following,
    /// Play the selected movie or episode once its best source is known.
    pub autoplay: bool,
    /// The saved source that just failed to play, by info hash, with why:
    /// Play does not try it again.
    pub avoid: Option<(String, String)>,
    /// The library's local file did not open: offer to locate it.
    pub missing_file: bool,
    /// The choices a follow carries are unfolded.
    pub follow_options: bool,
    /// Why the last Play did not start, in the viewer's words. It belongs
    /// to this title, and goes when another episode is chosen or Play is
    /// pressed again.
    pub trouble: Option<SharedString>,
    /// The viewer chose the season shown. Until then it follows the episode
    /// they are on.
    pub season_picked: bool,
    /// Titles like this one, under the page: what was saved as related to
    /// it, else the profile's suggestions of its genres.
    pub related: Vec<crate::ui::library::Work>,
    /// They were saved as related to this very title.
    pub related_own: bool,
    /// Why it is suggested, if it is.
    pub why: Option<SharedString>,
    /// The card of that row the keys are on, once R moved them there.
    pub related_at: Option<usize>,
    /// How many of them the row shows at this width.
    pub related_shown: usize,
    /// All of them are listed, and how many stand in a row.
    pub related_all: bool,
    pub related_columns: usize,
}

/// The poster cache's ID space for title page backdrops.
const BACKDROP: u64 = 1 << 62;
/// The space at each side of a page's content: `px_6`.
const PAGE_PAD: f32 = 24.;
/// What the button that downloads a season takes of its line, in rems.
const DOWNLOAD_REMS: f32 = 11.;
/// Shorter than this, in rems, the results page stands its parts closer.
const SHORT_REMS: f32 = 50.;
/// A title page lists at most this many titles like it.
const RELATED: usize = 12;

/// Sources the player's own panel lists; a title's page has them all.
const FOUND: usize = 6;

/// The best of the sources `ranked`, and `on`, the one the keys are on, after
/// them when it is not among them.
fn best_and(ranked: impl Iterator<Item = usize>, on: Option<usize>) -> Vec<usize> {
    ranked
        .enumerate()
        .filter(|(place, index)| *place < FOUND || Some(*index) == on)
        .map(|(_, index)| index)
        .collect()
}

impl TitleView {
    pub fn link(&self) -> CatalogLink {
        CatalogLink {
            id: self.catalog.id,
            episode: self
                .episode
                .and_then(|i| self.catalog.episodes.get(i))
                .and_then(|e| Some((e.season, e.number?))),
        }
    }

    fn selected_episode(&self) -> Option<&CatalogEpisode> {
        self.episode.and_then(|i| self.catalog.episodes.get(i))
    }

    /// Sources can be searched for a movie, or a numbered episode.
    pub(crate) fn searchable(&self) -> bool {
        match self.catalog.title.kind {
            TitleKind::Movie => true,
            TitleKind::Series => self.selected_episode().is_some_and(|e| e.number.is_some()),
        }
    }
}

pub struct DiscoverPage {
    pub focus: FocusHandle,
    /// The chosen episode's ⋯.
    pub(crate) more_focus: FocusHandle,
    /// The results and the title page scroll apart, so Back finds the
    /// results where they were left.
    pub(crate) results_scroll: ScrollHandle,
    pub(crate) title_scroll: ScrollHandle,
    /// Keeps the section in view in place as the ones above it fill in.
    pub(crate) title_hold: crate::ui::hold::Hold,
    /// Title pages left for a related title, newest last, with where each
    /// was scrolled: Back returns to them as they were.
    pub(crate) title_back: Vec<(TitleView, gpui::Point<gpui::Pixels>)>,
    pub query: Field,
    pub manual: Field,
    pub status: SharedString,
    /// The results shown: all of them, or those the filter keeps.
    pub hits: Vec<Hit>,
    /// Every result of the last search.
    pub all_hits: Vec<Hit>,
    /// What episodes are about and how long they run, by series' TMDB ID
    /// and season, as read this session.
    pub notes: std::collections::HashMap<(u64, u32), Vec<torflix_providers::tmdb::EpisodeNote>>,
    /// Seasons whose notes were asked for, answered or not.
    notes_asked: std::collections::HashSet<(u64, u32)>,
    /// Only movies or only series, when chosen.
    pub kind: Option<TitleKind>,
    /// Only suggestions of this genre, when chosen.
    pub genre: Option<String>,
    /// The genre whose popular titles across the catalog are shown, in
    /// place of search results.
    pub browsing: Option<String>,
    /// The pages of it shown, whether there may be another, and how the
    /// next one is going.
    pub browse: Browse,
    /// The same for the filters the viewer left, for this search: movies,
    /// series and all are read apart.
    aside: Vec<(Option<TitleKind>, Browse)>,
    /// The same for the genre browsed, whose kinds are lists of their own.
    genre_aside: Vec<GenreRead>,
    /// The kinds whose first titles did not come yet.
    missing: Vec<torflix_providers::Kind>,
    /// Every genre is offered, not only the common ones.
    pub more_genres: bool,
    /// The highlighted result, or suggestion before a search.
    pub selected: usize,
    pub searching: bool,
    pub title: Option<TitleView>,
    /// Result cards per row, as last laid out, for Up and Down.
    pub columns: std::rc::Rc<std::cell::Cell<usize>>,
    /// Bumped by every request, so stale replies are dropped.
    pub generation: u64,
    /// Bumped by every change to the query: a search waits for typing to
    /// pause.
    pub typed: u64,
    /// Bumped by every source search.
    pub search_generation: u64,
    /// Where the results and the episodes were laid out, to keep the one
    /// chosen with the keyboard in view.
    result_rows: Rows,
    episode_rows: Rows,
    source_rows: Rows,
    related_rows: Rows,
    /// The titles like the one open: one Tab stop, with arrows inside.
    pub(crate) related_focus: FocusHandle,
    /// The title being opened was asked for to choose its source.
    pub choosing: bool,
    /// The library title playing, while other sources for it are looked
    /// for in the player: its page loads here without being shown.
    pub in_player: Option<u64>,
    /// A source is chosen on the opening screen, in place of the one Play
    /// was trying: the candidate the keys are at.
    pub picking: Option<usize>,
    /// Bumped whenever a play request is dropped: a library lookup that
    /// was asked for before then does not play.
    pub play_epoch: u64,
    /// Bumped by every move to another page or result: a title still
    /// being opened before then is not shown.
    pub open_epoch: u64,
    /// The library title playing on activation, so a saved source that
    /// fails to open can fall back to the best release.
    pub direct: Option<u64>,
    /// A library title whose source was given up as it started somewhere
    /// else, with why: its title page finds another instead of playing it.
    pub replace: Option<(u64, String)>,
    /// What is being looked for while a saved torrent starts.
    pub early: Option<Early>,
    /// A library title's Play waits for the library to be read again.
    pub(crate) loading_saved: bool,
    /// Tests: the providers the next source search asks, and where their
    /// answers come from, in place of the network.
    #[cfg(test)]
    pub(crate) fake_sources: Option<(Vec<String>, async_channel::Receiver<SearchEvent>)>,
    /// Tests: a source asked to play, or a title looked up, never answers,
    /// with no network used.
    #[cfg(test)]
    pub(crate) mute_sources: bool,
    /// The query of the search on its way, and of the results shown: the
    /// heading names what was searched, not what is typed since.
    asking: String,
    searched: String,
    /// The title asked of TMDB to play, while its answer is waited for.
    pub(crate) looking: Option<Hit>,
    /// The Trailer button, and whether it had the keys when it was pressed:
    /// they return to it.
    pub(crate) trailer_focus: FocusHandle,
    pub(crate) trailer_pressed: bool,
}

/// A list row to bring into view once the list is laid out.
#[derive(Clone, Default)]
pub(crate) struct Rows {
    asked: std::rc::Rc<std::cell::RefCell<Option<(usize, ScrollHandle)>>>,
    /// On its way there.
    going: std::rc::Rc<std::cell::RefCell<Option<ScrollHandle>>>,
    glide: std::rc::Rc<motion::Glide>,
}

impl Rows {
    /// Listens for the list's layout and glides just enough to show the
    /// row asked for, if any.
    pub(crate) fn record(
        &self,
    ) -> impl Fn(Vec<gpui::Bounds<gpui::Pixels>>, &mut Window, &mut App) + 'static {
        let Self {
            asked,
            going,
            glide,
        } = self.clone();
        move |rows, window, cx| {
            let asked = asked.borrow_mut().take();
            if let Some((index, scroll)) = asked
                && let Some(row) = rows.get(index).copied()
            {
                let view = scroll.bounds();
                // Where the row will stand once a glide under way is over.
                let mut to = glide.target(&scroll);
                let ahead = to.y - scroll.offset().y;
                let (top, bottom) = (row.top() + ahead, row.bottom() + ahead);
                let mut by = gpui::px(0.);
                if bottom > view.bottom() {
                    by -= bottom - view.bottom();
                }
                if top + by < view.top() {
                    by += view.top() - (top + by);
                }
                to.y += by;
                glide.aim(&scroll, to);
                *going.borrow_mut() = Some(scroll);
            }
            let Some(scroll) = going.borrow().clone() else {
                return;
            };
            let before = scroll.offset();
            glide.advance(&scroll, window, cx);
            if scroll.offset() == glide.target(&scroll) {
                *going.borrow_mut() = None;
            }
            if scroll.offset() != before {
                // A refresh asked for while painting is ignored: ask after.
                let handle = window.window_handle();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.refresh());
                });
            }
        }
    }

    /// What moves the scroller to a row.
    pub(crate) fn glide(&self) -> std::rc::Rc<motion::Glide> {
        self.glide.clone()
    }

    /// Show row `index` after the next layout, which may list other rows.
    pub(crate) fn reveal(&self, scroll: &ScrollHandle, index: usize, _window: &mut Window) {
        self.show(scroll, index);
    }

    /// As `reveal`, where no window is at hand.
    pub(crate) fn show(&self, scroll: &ScrollHandle, index: usize) {
        *self.asked.borrow_mut() = Some((index, scroll.clone()));
    }
}

impl DiscoverPage {
    /// The title page from its top, as when it opens.
    #[cfg(test)]
    pub(crate) fn title_scroll_to_top(&self) {
        self.title_scroll.set_offset(gpui::Point::default());
    }

    /// How far down the title page is scrolled.
    #[cfg(test)]
    pub(crate) fn title_scrolled(&self) -> f32 {
        f32::from(self.title_scroll.offset().y)
    }

    /// Back on a title page opened from another: that one again, scrolled
    /// and selected as it was left. False when there is none.
    pub(crate) fn title_back(&mut self) -> bool {
        let Some((view, offset)) = self.title_back.pop() else {
            return false;
        };
        self.title = Some(view);
        self.title_scroll.set_offset(offset);
        true
    }

    pub fn new(cx: &mut App) -> Self {
        Self {
            // Tab comes back to the results from the field and the filters.
            focus: cx.focus_handle().tab_stop(true),
            more_focus: cx.focus_handle().tab_stop(true),
            results_scroll: ScrollHandle::new(),
            title_scroll: ScrollHandle::new(),
            title_hold: Default::default(),
            title_back: Vec::new(),
            query: Field::new(cx.focus_handle(), 200, false),
            manual: Field::new(cx.focus_handle(), 8192, false),
            status: SharedString::default(),
            hits: Vec::new(),
            all_hits: Vec::new(),
            notes: Default::default(),
            notes_asked: Default::default(),
            kind: None,
            genre: None,
            browsing: None,
            browse: Browse::default(),
            aside: Vec::new(),
            genre_aside: Vec::new(),
            missing: Vec::new(),
            more_genres: false,
            selected: 0,
            searching: false,
            title: None,
            columns: Default::default(),
            result_rows: Rows::default(),
            episode_rows: Rows::default(),
            source_rows: Rows::default(),
            related_rows: Rows::default(),
            related_focus: cx.focus_handle().tab_stop(true),
            choosing: false,
            in_player: None,
            picking: None,
            play_epoch: 0,
            open_epoch: 0,
            asking: String::new(),
            searched: String::new(),
            looking: None,
            trailer_focus: cx.focus_handle(),
            trailer_pressed: false,
            direct: None,
            replace: None,
            early: None,
            loading_saved: false,
            #[cfg(test)]
            fake_sources: None,
            #[cfg(test)]
            mute_sources: false,
            generation: 0,
            typed: 0,
            search_generation: 0,
        }
    }

    /// Drop a pending play: whatever source it was starting, and the wish
    /// to play once sources arrive.
    pub(crate) fn stop_playing_on_activation(&mut self) {
        self.cancel_adding();
        self.direct = None;
        if let Some(view) = self.title.as_mut() {
            view.autoplay = false;
        }
    }

    pub(crate) fn cancel_adding(&mut self) {
        self.play_epoch += 1;
        self.loading_saved = false;
        if let Some(search) = self.title.as_mut().and_then(|t| t.search.as_mut())
            && let Some((_, _, _, cancel)) = search.adding.take()
        {
            cancel.cancel();
        }
    }
}

/// A TMDB image path as a safe file name, if it has one.
pub fn artwork_name(path: &str) -> Option<String> {
    let name: String = path
        .trim_start_matches('/')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    (!name.is_empty() && !name.starts_with('.')).then_some(name)
}

/// The cached copy of a TMDB poster, fetched if missing.
pub fn poster(
    http: &torflix_providers::Http,
    folder: &std::path::Path,
    path: &str,
) -> Option<PathBuf> {
    let name = artwork_name(path)?;
    let file = folder.join(format!("w342-{name}"));
    if file.is_file() {
        return Some(file);
    }
    let url = format!("https://image.tmdb.org/t/p/w342/{name}");
    let bytes = http
        .send("tmdb-image", http.client().get(url))
        .inspect_err(|e| log::warn!("Cannot fetch artwork: {e}"))
        .ok()?;
    if bytes.len() > ARTWORK_MAX {
        return None;
    }
    std::fs::create_dir_all(folder).ok()?;
    let partial = folder.join(format!(".{name}.partial"));
    std::fs::write(&partial, &bytes).ok()?;
    std::fs::rename(&partial, &file).ok()?;
    Some(file)
}

/// A source named for the viewer: what it is and where it is listed, not
/// its release name. "1080p · WEB-DL · H.264 from 1337x".
pub(crate) fn source_label(candidate: &Candidate) -> String {
    // All of what its row is headed with: two releases that differ only in
    // their codec or HDR are not said as one.
    let mut what = match candidate.traits().height {
        Some(_) => candidate.quality(),
        None => "a source".into(),
    };
    if candidate.pack {
        what += " (season pack)";
    }
    match candidate.providers() {
        from if from.is_empty() => what,
        from => format!("{what} from {from}"),
    }
}

fn megabytes(bytes: u64) -> String {
    style::size(bytes)
}

/// How many share a release, as the sites report it.
fn seeders(candidate: &Candidate) -> String {
    if candidate.web_seeded {
        return "served by a web server".to_owned();
    }
    match candidate.seeders() {
        Some(1) => "1 seeder".to_owned(),
        Some(n) => format!("{n} seeders"),
        None => "seeders unknown".to_owned(),
    }
}

/// How much a release weighs. A pack's size is all of its episodes': it
/// says so, as only this episode's file is fetched.
fn weight(candidate: &Candidate) -> String {
    match (candidate.size.map(megabytes), candidate.pack) {
        (Some(size), true) => format!("{size} pack"),
        (Some(size), false) => size,
        (None, _) => "Size unknown".into(),
    }
}

/// What a viewer tells sources apart by, in the order the rows show it.
pub(crate) fn source_facts(candidate: &Candidate) -> String {
    format!(
        "{}, {}, {}, from {}",
        candidate.quality(),
        weight(candidate),
        seeders(candidate),
        candidate.providers()
    )
}

/// The one release date a film's page says: the day it can be watched at
/// home while that is ahead or a few weeks past, the day it came to cinemas
/// while it is only there, else the day it first came out. Days as the rest
/// of the app says them: counted to up to 30 days ahead, else a date. A
/// release that is ahead or recent names its country when that is not the
/// viewer's; the day a film first came out is the same day for everybody.
fn release_said(
    releases: &[&torflix_core::catalog::RegionalRelease],
    region: Option<&str>,
    today: jiff::civil::Date,
) -> Option<String> {
    use torflix_core::catalog::ReleaseKind as Kind;
    let dated: Vec<(jiff::civil::Date, &torflix_core::catalog::RegionalRelease)> = releases
        .iter()
        .filter_map(|r| Some((r.date.parse().ok()?, *r)))
        .collect();
    let back = |days: i64| {
        today
            .checked_sub(jiff::Span::new().days(days))
            .unwrap_or(today)
    };
    let home = |kind: Kind| matches!(kind, Kind::Digital | Kind::Physical | Kind::Tv);
    // Long out at home: only the day it first came out is worth a line.
    let out = dated.iter().any(|(day, r)| home(r.kind) && *day < back(90));
    let at_home = dated
        .iter()
        .find(|(_, r)| home(r.kind))
        .filter(|_| !out)
        .map(|(day, r)| {
            let what = match r.kind {
                Kind::Physical => "Disc release",
                Kind::Tv => "TV premiere",
                _ => "Digital release",
            };
            (what, *day, *r)
        });
    let cinemas = dated
        .iter()
        .find(|(_, r)| matches!(r.kind, Kind::Theatrical | Kind::Limited))
        .filter(|(day, _)| !out && *day >= back(365))
        .map(|(day, r)| {
            let what = match ahead(*day, today) {
                Some(_) => "In cinemas",
                None if *day > today => "In cinemas from",
                None => "In cinemas since",
            };
            (what, *day, *r)
        });
    let first = dated.iter().min_by_key(|(day, _)| *day).map(|(day, r)| {
        let what = match ahead(*day, today) {
            Some(_) if *day > today => "First release",
            _ => "First released",
        };
        (what, *day, *r)
    });
    let dated = at_home.or(cinemas);
    let (what, day, release) = dated.or(first)?;
    let date = ahead(day, today).unwrap_or_else(|| day.strftime("%-d %b %Y").to_string());
    Some(
        match dated.is_none() || region == Some(release.country.as_str()) {
            true => format!("{what} {date}"),
            false => format!("{what} {date} ({})", release.country),
        },
    )
}

/// The dates other listings give for an episode, kept as "tmdb lists
/// 2026-11-01", said as the page says its own date and without the
/// listing's name, which means nothing to a viewer: "Other listings say
/// 1 Nov 2026", or "Other listings say in 4 days" of one soon.
fn other_dates(conflict: &str, today: jiff::civil::Date) -> String {
    let mut days: Vec<String> = Vec::new();
    for note in conflict.split("; ") {
        let Some((_, date)) = note.split_once(" lists ") else {
            // A note of another kind is shown as it was kept.
            return conflict.to_owned();
        };
        let day = match date.parse::<jiff::civil::Date>() {
            Ok(day) => ahead(day, today).unwrap_or_else(|| day.strftime("%-d %b %Y").to_string()),
            Err(_) => date.to_owned(),
        };
        if !days.contains(&day) {
            days.push(day);
        }
    }
    format!("Other listings say {}", days.join(" and "))
}

/// Whether another listing's date for an episode is far enough from the
/// page's own (`own`, a day) to be worth a row's line: a week or more.
/// Closer than that it is the same broadcast listed for another country or
/// a day late, which the row's label still says and its line does not.
fn dates_far_apart(conflict: &str, own: Option<&str>) -> bool {
    let Some(own) = own.and_then(|day| day.parse::<jiff::civil::Date>().ok()) else {
        return true;
    };
    conflict.split("; ").any(|note| {
        let day = note
            .split_once(" lists ")
            .and_then(|(_, date)| date.parse::<jiff::civil::Date>().ok());
        match day {
            Some(day) => (day - own).get_days().abs() >= 7,
            // A note of another kind is shown.
            None => true,
        }
    })
}

impl Shell {
    pub fn show_discover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_none() {
            return;
        }
        if self.page != Page::Discover {
            // Entered fresh, not through Back: from the top.
            self.discover
                .results_scroll
                .set_offset(gpui::Point::default());
            self.discover.selected = 0;
        }
        self.navigate(Page::Discover);
        // Typing searches at once; Down reaches the results.
        self.discover.query.focus.focus(window, cx);
        // What was typed before there was a token to ask with is asked now.
        if !self.discover.query.text.trim().is_empty()
            && self.discover.searched.is_empty()
            && !self.discover.searching
            && self
                .credentials
                .get(TMDB)
                .is_some_and(|k| !k.trim().is_empty())
        {
            self.search_titles(window, cx);
        } else if let Some(genre) = self.discover.genre.clone()
            && self.discover.browsing.is_none()
            && !self.discover.searching
        {
            // A genre chosen then, or that did not load, likewise.
            self.choose_genre(Some(genre), window, cx);
        }
        cx.notify();
    }

    fn tmdb_key(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let key = self.credentials.get(TMDB).filter(|k| !k.trim().is_empty());
        if key.is_none() {
            self.discover.status =
                "Add a TMDB API read access token in Settings (S) to search the catalog.".into();
            cx.notify();
        }
        key
    }

    /// Search TMDB for movies and series.
    pub fn search_titles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.discover.query.text.trim().to_owned();
        if query.is_empty() {
            self.discover.status = "Type a title to search for".into();
            cx.notify();
            return;
        }
        let Some(key) = self.tmdb_key(cx) else {
            return;
        };
        self.discover.generation += 1;
        let generation = self.discover.generation;
        self.discover.searching = true;
        // A page of the results before is not waited for any more.
        self.discover.browse.asking = false;
        self.discover.browsing = None;
        self.discover.asking = query.clone();
        self.discover.status = "Searching TMDB".into();
        let http = self.http.clone();
        let search = self.search_catalog;
        let asking = cx.background_spawn(async move { search(&http, &key, &query, None, 1) });
        cx.spawn_in(window, async move |this, cx| {
            let found = asking.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.discover.generation != generation {
                    return;
                }
                let missing = found.as_ref().ok().map(|found| found.missing.clone());
                let found = found.map(|found| found.hits).map_err(|e| e.to_string());
                shell.titles_found(generation, found, window, cx);
                if let Some(missing) = missing {
                    shell.discover.missing = missing;
                    shell.discover.browse = shell.first_read(shell.discover.kind);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// A genre chosen before a search: its popular movies and series from
    /// the whole catalog, not only the suggestions of it. Chosen again, or
    /// without a TMDB token, the suggestions show alone.
    pub(crate) fn choose_genre(
        &mut self,
        genre: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its other filters keep what they read; another genre's go.
        let kind = self.discover.kind;
        self.discover
            .genre_aside
            .retain(|read| Some(&read.genre) == genre.as_ref() && read.kind != kind);
        self.discover.genre = genre.clone();
        self.discover.selected = 0;
        self.discover.generation += 1;
        self.discover.all_hits.clear();
        self.discover.browsing = None;
        self.discover.searched.clear();
        self.discover.searching = false;
        self.discover.status = SharedString::default();
        self.filter_results();
        cx.notify();
        let Some(genre) = genre else {
            return;
        };
        let Some(key) = self.credentials.get(TMDB) else {
            return;
        };
        let generation = self.discover.generation;
        self.discover.searching = true;
        self.discover.status = format!("Finding popular {genre} titles on TMDB").into();
        let http = self.http.clone();
        let browse = self.browse_catalog;
        let asked = genre.clone();
        let kind = self.kind_asked();
        let asking = cx.background_spawn(async move { browse(&http, &key, &asked, kind, 1) });
        cx.spawn_in(window, async move |this, cx| {
            let found = asking.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.discover.generation != generation {
                    return;
                }
                shell.discover.asking = String::new();
                let missing = found.as_ref().map(|found| found.missing.clone());
                let missing = missing.unwrap_or_default();
                match found.map(|found| found.hits) {
                    // Nothing of it: that is said in its place, and not
                    // hidden under suggestions.
                    Ok(hits) if hits.is_empty() => {
                        shell.discover.searching = false;
                        shell.discover.status = SharedString::default();
                        shell.discover.browsing = Some(genre);
                        shell.discover.browse = Browse::default();
                        cx.notify();
                    }
                    found => {
                        let found = found.map_err(|e| e.to_string());
                        shell.titles_found(generation, found, window, cx);
                        if !shell.discover.all_hits.is_empty() {
                            shell.discover.browsing = Some(genre);
                            shell.discover.browse = match missing.is_empty() {
                                false => Browse::partial(),
                                true => Browse {
                                    page: 1,
                                    more: true,
                                    ..Default::default()
                                },
                            };
                            shell.discover.missing = missing;
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// The kind of title chosen to be shown, in the catalog's words.
    fn kind_asked(&self) -> Option<torflix_providers::Kind> {
        self.discover.kind.map(|kind| match kind {
            TitleKind::Movie => torflix_providers::Kind::Movie,
            TitleKind::Series => torflix_providers::Kind::Series,
        })
    }

    /// Whether some of the first titles of `kind`, or of either, are missing.
    fn lacks(&self, kind: Option<TitleKind>) -> bool {
        use torflix_providers::Kind;
        let missing = &self.discover.missing;
        match kind {
            None => !missing.is_empty(),
            Some(TitleKind::Movie) => missing.contains(&Kind::Movie),
            Some(TitleKind::Series) => missing.contains(&Kind::Series),
        }
    }

    /// How far a search is read for `kind` when only its first page is: that
    /// one holds the first of either.
    fn first_read(&self, kind: Option<TitleKind>) -> Browse {
        match self.lacks(kind) {
            true => Browse::partial(),
            false => Browse {
                page: 1,
                more: self.discover.hits.len() >= FULL_PAGE,
                ..Default::default()
            },
        }
    }

    /// What of the titles shown did not come, as the viewer knows it.
    fn missing_said(&self) -> &'static str {
        let browse = &self.discover.browse;
        let one = match (self.discover.kind, &self.discover.missing[..]) {
            (Some(TitleKind::Movie), _) => Some(Kind::Movie),
            (Some(TitleKind::Series), _) => Some(Kind::Series),
            (None, [kind]) if browse.page == 0 => Some(*kind),
            (None, _) => browse.lacks,
        };
        match one {
            Some(Kind::Movie) => "Some movies did not load.",
            Some(Kind::Series) => "Some series did not load.",
            None => "Some titles did not load.",
        }
    }

    /// Show movies, series or both. A genre being browsed is read for the
    /// kind chosen, so its first page is full of them, and is as it was left
    /// when that kind was chosen before.
    pub(crate) fn choose_kind(
        &mut self,
        kind: Option<TitleKind>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.discover.kind == kind {
            return;
        }
        let left = std::mem::replace(&mut self.discover.kind, kind);
        let selected = std::mem::take(&mut self.discover.selected);
        let genre = self.discover.genre.clone();
        if genre.is_some() && self.discover.query.text.trim().is_empty() {
            if let Some(genre) = self.discover.browsing.clone() {
                self.discover.genre_aside.push(GenreRead {
                    genre,
                    kind: left,
                    hits: std::mem::take(&mut self.discover.all_hits),
                    browse: std::mem::take(&mut self.discover.browse).left(),
                    missing: std::mem::take(&mut self.discover.missing),
                    selected,
                    scrolled: self.discover.results_scroll.offset(),
                });
            }
            let reads = &self.discover.genre_aside;
            if let Some(at) = reads.iter().position(|read| read.kind == kind) {
                let read = self.discover.genre_aside.remove(at);
                // An answer on its way is for the filter just left.
                self.discover.generation += 1;
                self.discover.searching = false;
                self.discover.status = SharedString::default();
                self.discover.browsing = Some(read.genre);
                self.discover.all_hits = read.hits;
                self.discover.browse = read.browse;
                self.discover.missing = read.missing;
                self.discover.selected = read.selected;
                self.discover.results_scroll.set_offset(read.scrolled);
                self.filter_results();
                cx.notify();
                return;
            }
            self.choose_genre(genre, window, cx);
            return;
        }
        self.filter_results();
        if !self.discover.searched.is_empty() {
            // Each filter is read on from where it was left: what one of
            // them brought says nothing of what another still lacks.
            let before = std::mem::take(&mut self.discover.browse);
            if before.asking {
                self.discover.generation += 1;
            }
            self.discover.aside.push((left, before.left()));
            let place = self.discover.aside.iter().position(|(k, _)| *k == kind);
            let kept = place.map(|at| self.discover.aside.remove(at).1);
            self.discover.browse = kept
                // Its missing titles came with another filter's.
                .filter(|browse| browse.page > 0 || self.lacks(kind))
                .unwrap_or_else(|| self.first_read(kind));
        }
        cx.notify();
    }

    /// The next page of the genre browsed, or of the search, after the titles shown.
    pub(crate) fn browse_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from = (window.focused(cx), self.discover.selected);
        self.browse_from(from, window, cx);
    }

    /// `from` is where the keys and the selection were when more was asked
    /// for: they go on at the new titles only if the viewer has not moved
    /// them since.
    fn browse_from(
        &mut self,
        from: (Option<FocusHandle>, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A genre's popular titles, or what was searched for.
        let (what, genre) = match self.discover.browsing.clone() {
            Some(genre) => (genre, true),
            None if !self.discover.searched.is_empty() => (self.discover.searched.clone(), false),
            None => return,
        };
        let Some(key) = self.credentials.get(TMDB) else {
            return;
        };
        if self.discover.browse.asking || !self.discover.browse.more {
            return;
        }
        let page = self.discover.browse.page + 1;
        self.discover.browse.asking = true;
        self.discover.browse.again = self.discover.browse.failed;
        self.discover.browse.failed = false;
        let generation = self.discover.generation;
        let http = self.http.clone();
        let (browse, search) = (self.browse_catalog, self.search_catalog);
        let filter = self.discover.kind;
        let kind = self.kind_asked();
        let asking = cx.background_spawn(async move {
            match genre {
                true => browse(&http, &key, &what, kind, page),
                false => search(&http, &key, &what, kind, page),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = asking.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.discover.generation != generation {
                    return;
                }
                let state = &mut shell.discover.browse;
                state.asking = false;
                match found {
                    Ok(Found { hits, missing }) => {
                        // The first titles of a kind came, now or before.
                        if page == 1 {
                            shell.discover.missing.retain(|lacking| {
                                missing.contains(lacking) || kind.is_some_and(|k| k != *lacking)
                            });
                        }
                        let partial = match page {
                            1 => shell.lacks(filter),
                            _ => !missing.is_empty(),
                        };
                        let state = &mut shell.discover.browse;
                        // A page part of which did not come is asked for
                        // again, and what did come is shown.
                        state.page = if partial { page - 1 } else { page };
                        state.failed = partial;
                        state.lacks = match missing[..] {
                            [kind] if partial => Some(kind),
                            _ => None,
                        };
                        let ended = hits.is_empty();
                        // A title may have moved to a later page since.
                        let new: Vec<Hit> = hits
                            .into_iter()
                            .filter(|hit| {
                                !shell
                                    .discover
                                    .all_hits
                                    .iter()
                                    .any(|h| h.id == hit.id && h.kind == hit.kind)
                            })
                            .collect();
                        // Only a page with nothing on it is past the last.
                        shell.discover.browse.more = !ended;
                        shell.discover.browse.ended = ended;
                        let before = shell.discover.hits.len();
                        shell.discover.all_hits.extend(new);
                        shell.filter_results();
                        if shell.discover.hits.len() == before && !ended && !partial {
                            // All of it was on earlier pages, or is not
                            // shown: the press still has to bring something.
                            shell.browse_from(from, window, cx);
                            return;
                        }
                        // The button that was pressed goes with the end.
                        if ended && shell.page == Page::Discover && window.focused(cx) == from.0 {
                            shell.discover.focus.focus(window, cx);
                        }
                        // The keys go on where the button was: at the first
                        // of the new ones.
                        if shell.discover.hits.len() > before
                            && shell.page == Page::Discover
                            && (window.focused(cx), shell.discover.selected) == from
                        {
                            shell.discover.selected = before;
                            shell.discover.focus.focus(window, cx);
                        }
                    }
                    Err(e) => {
                        log::warn!("Cannot read more titles: {e}");
                        state.failed = true;
                        state.lacks = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// A TMDB search answered. An answer to an older search, or one that
    /// arrives after a title was opened, is dropped.
    pub fn titles_found(
        &mut self,
        generation: u64,
        found: Result<Vec<Hit>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.discover.generation != generation {
            return;
        }
        self.discover.searching = false;
        match found {
            Ok(hits) => {
                // Finding nothing is said where the results would be.
                self.discover.status = SharedString::default();
                // A result the viewer moved to, or whose menu is open, keeps
                // the keys while it is still found. The first one is only
                // where the search starts, until the keys are on it.
                let menu = self.menu.as_ref().and_then(|m| m.result());
                let on_results = self.discover.selected != 0
                    || menu.is_some()
                    || self.discover.focus.is_focused(window);
                let held = on_results
                    .then(|| self.result_identity(self.discover.selected))
                    .flatten();
                self.discover.all_hits = hits;
                self.filter_results();
                self.discover.missing.clear();
                self.discover.aside.clear();
                self.discover.browse = self.first_read(self.discover.kind);
                let kept = held.and_then(|id| {
                    (0..self.discover.hits.len()).find(|i| self.result_identity(*i) == Some(id))
                });
                self.discover.searched = std::mem::take(&mut self.discover.asking);
                // The menu of a result goes with it to its new place, and
                // closes with one that is gone, giving the keys back.
                if let Some(about) = menu {
                    let now = (0..self.discover.hits.len())
                        .find(|i| self.result_identity(*i) == Some(about));
                    match (now, self.menu.as_mut()) {
                        (Some(at), Some(menu)) => menu.result_moved(at),
                        _ => self.close_menu(window, cx),
                    }
                }
                self.discover.selected = kept.unwrap_or(0);
                if kept.is_none() {
                    self.discover
                        .results_scroll
                        .set_offset(gpui::Point::default());
                }
            }
            Err(e) => {
                self.discover.status = SharedString::default();
                // A genre was asked for, and nothing typed: it is asked again.
                let genre = self
                    .discover
                    .genre
                    .clone()
                    .filter(|_| self.discover.asking.is_empty());
                let (said, retry) = match (tmdb_trouble(&e), genre) {
                    (Trouble::Connection, Some(genre)) => (
                        "These titles could not be loaded: TMDB cannot be reached. Check the \
                         connection and try again.",
                        Retry::Genre(genre),
                    ),
                    (Trouble::Other, Some(genre)) => (
                        "TMDB did not send these titles. Try again in a moment.",
                        Retry::Genre(genre),
                    ),
                    (Trouble::Token, _) => (
                        "TMDB did not accept the token, so search cannot run. Saved titles \
                         still open from Home.",
                        Retry::Accounts,
                    ),
                    (Trouble::Connection, None) => (
                        "Search could not reach TMDB. Check the connection and try again; \
                         saved titles still open from Home.",
                        Retry::Search,
                    ),
                    (Trouble::Other, None) => (
                        "TMDB did not answer the search. Try again in a moment; saved titles \
                         still open from Home.",
                        Retry::Search,
                    ),
                };
                self.fail(said.into(), retry, e, cx);
            }
        }
        cx.notify();
    }

    /// Open a search result: look it up, save it, cache its poster. With
    /// `play`, a movie then plays its best source.
    pub fn open_hit(
        &mut self,
        index: usize,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(hit) = self.discover.hits.get(index).cloned() {
            self.look_up(hit, play, window, cx);
        }
    }

    /// Look a title up on TMDB, save it and show its page.
    pub(crate) fn look_up(
        &mut self,
        hit: Hit,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.tmdb_key(cx) else {
            self.end_handoff(window, cx);
            return;
        };
        let kind = match hit.kind {
            torflix_providers::Kind::Movie => TitleKind::Movie,
            torflix_providers::Kind::Series => TitleKind::Series,
        };
        // A film asked to play opens as one from Home does.
        if play && kind == TitleKind::Movie {
            self.hold_opening(hit.name.clone(), window, cx);
        }
        self.discover.looking = play.then(|| hit.clone());
        self.discover.generation += 1;
        self.discover.searching = false;
        let generation = self.discover.generation;
        // The title opens only where, and while, it was asked for.
        let from = self.page;
        let epoch = self.discover.open_epoch;
        self.discover.status = format!("Opening “{}” · Esc to stop", hit.name).into();
        #[cfg(test)]
        if self.discover.mute_sources {
            cx.notify();
            return;
        }
        let (http, store) = (self.http.clone(), self.store.clone());
        let artwork = self.paths.cache.join("artwork");
        let (send, receive) = async_channel::bounded(1);
        // Its page does not wait for its poster.
        let (send_art, art) = async_channel::bounded(1);
        let again = hit.clone();
        std::thread::spawn(move || {
            let tmdb_id = hit.id.to_string();
            let looked_up = torflix_providers::meta::lookup(&http, &key, kind, hit.id);
            let (saved, warning) = match looked_up {
                Ok((title, episodes)) => {
                    let saved = store.run_blocking(move |r| {
                        let id = r.save_catalog(&title, &episodes)?;
                        r.catalog(id)?
                            .ok_or_else(|| anyhow::anyhow!("The saved title is missing"))
                    });
                    (saved.map_err(|e| format!("{e:#}")), None)
                }
                // Keep the last successful lookup visible offline.
                Err(e) => {
                    let error = e.to_string();
                    let saved = store.run_blocking(move |r| {
                        match r.catalog_by_id(ids::tmdb(kind), &tmdb_id)? {
                            Some(id) => r.catalog(id),
                            None => Ok(None),
                        }
                    });
                    match saved {
                        Ok(Some(saved)) => {
                            log::warn!("Showing saved details: {error}");
                            let said = "TMDB did not answer: showing the details saved here.";
                            (Ok(saved), Some(said))
                        }
                        Ok(None) => (Err(error), None),
                        Err(e) => (Err(format!("{e:#}")), None),
                    }
                }
            };
            let path = saved.as_ref().ok().and_then(|s| s.title.poster.clone());
            let cached = path
                .as_ref()
                .and_then(|path| crate::ui::suggestions::cached_artwork(&artwork, path));
            let missing = path.filter(|_| cached.is_none());
            let _ = send.send_blocking((saved, warning, cached));
            if let Some(found) = missing.and_then(|path| poster(&http, &artwork, &path)) {
                let _ = send_art.send_blocking(found);
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok((saved, warning, poster)) = receive.recv().await else {
                return;
            };
            let opened = saved.as_ref().ok().map(|s| s.id);
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.discover.generation != generation {
                    return;
                }
                if shell.page != from || shell.discover.open_epoch != epoch {
                    shell.discover.choosing = false;
                    shell.discover.status = SharedString::default();
                    if shell.notice.starts_with("Opening") {
                        shell.notice = SharedString::default();
                    }
                    cx.notify();
                    return;
                }
                match saved {
                    Ok(catalog) => {
                        shell.discover.status = warning.unwrap_or_default().into();
                        shell.show_title(catalog, poster, play, window, cx);
                    }
                    Err(e) => {
                        shell.discover.choosing = false;
                        shell.discover.status = SharedString::default();
                        // Held on the player: back where Play was pressed,
                        // told why.
                        if shell.handoff && shell.session.is_none() {
                            shell.end_handoff(window, cx);
                        }
                        let name = &again.name;
                        let (said, retry) = match tmdb_trouble(&e) {
                            Trouble::Token => (
                                format!("TMDB did not accept the token, so “{name}” cannot open."),
                                Retry::Accounts,
                            ),
                            Trouble::Connection => (
                                format!(
                                    "“{name}” is not saved on this computer, and TMDB could not \
                                     be reached. Check the connection and try again."
                                ),
                                Retry::OpenHit(Box::new(again), play),
                            ),
                            Trouble::Other => (
                                format!("“{name}” could not be opened. Try again in a moment."),
                                Retry::OpenHit(Box::new(again), play),
                            ),
                        };
                        shell.fail(said, retry, e, cx);
                    }
                }
            });
            let Ok(found) = art.recv().await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                if let Some(view) = shell
                    .discover
                    .title
                    .as_mut()
                    .filter(|view| Some(view.catalog.id) == opened && view.poster.is_none())
                {
                    view.poster = Some(found);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Show a saved catalog title. With `play`, a movie plays its best
    /// source as soon as one is found; a series waits for an episode.
    pub fn show_title(
        &mut self,
        catalog: Arc<SavedCatalog>,
        poster: Option<PathBuf>,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let play = play && catalog.title.kind == TitleKind::Movie;
        let title = torflix_store::TitleRef::of_catalog(&catalog.title);
        let opened = self.profile.as_ref().map(|p| p.id).zip(title);
        self.discover.cancel_adding();
        // A title opened from another's page: Back returns to that one, as
        // it was. Opened from anywhere else, the trail starts again.
        let left = self
            .discover
            .title
            .take()
            .filter(|view| self.page == Page::Title && view.catalog.id != catalog.id);
        match left {
            Some(mut view) => {
                view.autoplay = false;
                // A search cut off here would never finish: it runs again.
                if view.search.as_ref().is_some_and(|s| !s.done) {
                    view.search = None;
                }
                let offset = self.discover.title_scroll.offset();
                self.discover.title_back.push((view, offset));
                if self.discover.title_back.len() > 20 {
                    self.discover.title_back.remove(0);
                }
            }
            None if self.finding_in_player() => {}
            None if self.page != Page::Title => self.discover.title_back.clear(),
            None => {}
        }
        // What was said about the title open before is not about this one.
        self.discover.status = SharedString::default();
        let season = match catalog.title.kind {
            TitleKind::Movie => None,
            // The first regular season, else specials.
            TitleKind::Series => catalog
                .episodes
                .iter()
                .map(|e| e.season)
                .filter(|s| *s > 0)
                .min()
                .or_else(|| catalog.episodes.first().map(|e| e.season)),
        };
        self.discover.title = Some(TitleView {
            catalog,
            poster,
            season,
            episode: None,
            work: None,
            search: None,
            following: Default::default(),
            autoplay: play,
            avoid: None,
            missing_file: false,
            follow_options: false,
            trouble: None,
            season_picked: false,
            related: Vec::new(),
            related_own: false,
            why: None,
            related_at: None,
            related_shown: 0,
            related_all: false,
            related_columns: 1,
        });
        if self.notice.starts_with("Opening") {
            self.notice = SharedString::default();
        }
        // Looked up for the player's Sources: the picture stays.
        if !self.finding_in_player() {
            self.navigate(Page::Title);
            if let Some((profile, title)) = opened {
                // Opened, so not passed over. Home said before that it was shown.
                drop(self.store.run(move |r| r.opened(profile, title.key())));
            }
            self.touch_series(cx);
            self.discover.focus.focus(window, cx);
        }
        self.discover
            .title_scroll
            .set_offset(gpui::Point::default());
        self.load_work(window, cx);
        self.load_following(cx);
        self.load_related(cx);
        self.want_videos(cx);
        // The wish to choose a source belongs to this page alone. A series
        // waits for its episode to be chosen first.
        let choosing = std::mem::take(&mut self.discover.choosing);
        if choosing && !play && self.discover.title.as_ref().is_some_and(|t| t.searchable()) {
            self.choose_source(window, cx);
        }
        cx.notify();
    }

    /// Titles like the open one, from the database: what was saved as
    /// related to it, or else what Discover suggests of its genres.
    fn load_related(&mut self, cx: &mut Context<Self>) {
        use crate::ui::library::{Open, Work};
        use crate::ui::suggestions::{card_id, kind_name};
        let Some(view) = &self.discover.title else {
            return;
        };
        let Some(title) = torflix_store::TitleRef::of_catalog(&view.catalog.title) else {
            return;
        };
        let catalog = view.catalog.id;
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let key = title.key();
        let genres = view.catalog.title.genres.clone();
        let alike: Vec<Work> = self
            .suggested
            .iter()
            .filter(|card| {
                card.open.as_ref().is_some_and(|open| {
                    open.title.key() != key && open.title.genres.iter().any(|g| genres.contains(g))
                })
            })
            .take(RELATED)
            .cloned()
            .collect();
        let reply = self.store.run(move |r| {
            let mut cards = Vec::new();
            let hidden = r.suppressed(profile, torflix_store::now_ms())?;
            for row in r.suggestions(&[torflix_store::seed_name(key)])? {
                if row.title.key() == key || hidden.contains(&row.title.key()) {
                    continue;
                }
                let year = row
                    .title
                    .year
                    .map(|y| format!(" · {y}"))
                    .unwrap_or_default();
                let saved =
                    r.catalog_by_id(ids::tmdb(row.title.kind), &row.title.tmdb_id.to_string())?;
                cards.push(Work::opening(
                    card_id(6, row.title.key(), None),
                    &row.title.name.clone(),
                    format!("{}{year}", kind_name(row.title.kind)),
                    Open {
                        catalog: saved,
                        title: row.title,
                        episode: None,
                    },
                ));
                if cards.len() == RELATED {
                    break;
                }
            }
            Ok((cards, crate::recommend::why(r, profile, key)?))
        });
        cx.spawn(async move |this, cx| {
            let read = reply.await;
            let _ = this.update(cx, |shell, cx| {
                let Some(view) = shell
                    .discover
                    .title
                    .as_mut()
                    .filter(|view| view.catalog.id == catalog)
                else {
                    return;
                };
                match read {
                    Ok((cards, why)) => {
                        let own = !cards.is_empty();
                        view.related = if own { cards } else { alike };
                        view.related_own = own;
                        view.why = why.map(SharedString::from);
                    }
                    Err(e) => log::warn!("Cannot read the titles like this one: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The titles like the open one, in one row that ends where the page
    /// does. A click opens one.
    fn related_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.discover.title.as_ref()?;
        if view.related.is_empty() {
            return None;
        }
        let heading = if view.related_own {
            "More like this"
        } else {
            "You might also like"
        };
        let room = f32::from(window.viewport_size().width) - 2. * PAGE_PAD;
        let (per_row, width) = crate::ui::card::fill(room, window.rem_size());
        let (poster_w, poster_h) = crate::ui::card::poster_size(width, window.scale_factor());
        let (all, total) = (view.related_all, view.related.len());
        let shown = if all { total } else { per_row };
        let cards: Vec<_> = view.related.iter().take(shown).cloned().collect();
        let count = cards.len();
        // The card the keys are on, while they are in the row.
        let at = self
            .discover
            .related_focus
            .is_focused(window)
            .then(|| view.related_at.unwrap_or(0).min(count.saturating_sub(1)));
        if let Some(view) = self.discover.title.as_mut() {
            view.related_shown = count;
            view.related_columns = per_row.max(1);
        }
        let mut row = div()
            .on_children_prepainted(self.discover.related_rows.record())
            .id("related")
            .track_focus(&self.discover.related_focus)
            .role(Role::ListBox)
            .aria_label(heading)
            .flex()
            .when(all, |row| row.flex_wrap())
            .gap(px(crate::ui::card::GAP))
            .w_full()
            .overflow_hidden();
        for (i, card) in cards.into_iter().enumerate() {
            let poster = self
                .posters
                .get(card.id, card.artwork.as_deref(), poster_w, poster_h, cx);
            let open = card.open.clone();
            row = row.child(
                div()
                    .flex_none()
                    .debug_selector(move || format!("related-{i}"))
                    .child(
                        crate::ui::card::PosterCard::new(("related", i), card, poster)
                            .width(width)
                            .selected(at == Some(i), true)
                            .position(i, count)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                if let Some(open) = open.clone() {
                                    this.open_card(open, false, w, cx);
                                }
                            })),
                    ),
            );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .pt_2()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .id("related-heading")
                                .role(Role::Heading)
                                .aria_level(2)
                                .aria_label(heading)
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(heading),
                        )
                        .when(total > per_row, |line| {
                            let label = match all {
                                true => "Show fewer".to_owned(),
                                false => format!("Show all {total}"),
                            };
                            line.child(
                                style::quiet("related-all", &label)
                                    .debug_selector(|| "related-all".into())
                                    .aria_expanded(all)
                                    .text_sm()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(view) = this.discover.title.as_mut() {
                                            view.related_all = !view.related_all;
                                        }
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .child(row)
                .into_any_element(),
        )
    }

    /// Look up the library title for the selected movie or episode.
    fn load_work(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.discover.title else {
            return;
        };
        let link = view.link();
        if view.catalog.title.kind == TitleKind::Series && link.episode.is_none() {
            return;
        }
        let generation = self.discover.generation;
        let wanted = link.clone();
        let reply = self.store.run(move |r| r.work_for(&link));
        cx.spawn_in(window, async move |this, cx| {
            let work = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.discover.generation != generation {
                    return;
                }
                // Another episode may be selected by now.
                if let Some(view) = shell.discover.title.as_mut()
                    && view.link() == wanted
                {
                    match work {
                        Ok(work) => view.work = work,
                        Err(e) => log::warn!("Cannot read the library: {e:#}"),
                    }
                    shell.continue_autoplay(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read whether the open film is in the library by now.
    pub(crate) fn load_film(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.discover.title.as_ref();
        if view.is_some_and(|v| v.catalog.title.kind == TitleKind::Movie && v.work.is_none()) {
            self.load_work(window, cx);
        }
    }

    /// Playing on activation, once the library was asked: a title in it
    /// plays its saved source, anything else searches for the best one.
    fn continue_autoplay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        if !view.autoplay {
            return;
        }
        if let Some(work) = &view.work {
            let card = work.id.0 as u64;
            view.autoplay = false;
            self.discover.direct = Some(card);
            match self
                .discover
                .replace
                .take_if(|(given_up, _)| *given_up == card)
            {
                // It was given up a moment ago: not started again.
                Some((_, error)) => {
                    self.saved_source_failed(card, &error, window, cx);
                }
                // Its card is on a shelf, as the library has it: it starts
                // now, in this frame.
                None => match self.card(card).filter(|c| c.source.is_some()) {
                    Some(found) => self.play_card(&found, window, cx),
                    None => self.play_saved(card, window, cx),
                },
            }
            return;
        }
        if view.search.is_none() {
            self.find_sources(window, cx);
        }
    }

    /// The library source that played on activation failed before it
    /// showed anything: try the best release instead, as if the title were
    /// not in the library. False when the failure is not one of these.
    pub(crate) fn saved_source_failed(
        &mut self,
        card: u64,
        error: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.discover.direct.take() != Some(card) || self.page != Page::Title {
            return false;
        }
        let Some(view) = self.discover.title.as_mut() else {
            return false;
        };
        let Some(work) = view.work.as_ref().filter(|w| w.id.0 as u64 == card) else {
            return false;
        };
        if let torflix_core::WorkKind::LocalFile { path, .. } = &work.kind {
            // A file's title takes no torrent sources: say how to fix it.
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            view.missing_file = true;
            let detail = format!("{error}\n{}", path.display());
            self.fail(
                format!(
                    "“{name}” did not play. If the file moved, “Locate the file…” on this page \
                     points the title at its new place."
                ),
                Retry::Nothing,
                detail,
                cx,
            );
            return true;
        }
        if !view.searchable() {
            return false;
        }
        let why = sources::plain(error);
        if let torflix_core::WorkKind::Torrent { info_hash, .. } = &work.kind {
            view.avoid = Some((info_hash.clone(), why.clone()));
        }
        self.notice = SharedString::default();
        view.autoplay = true;
        view.trouble = None;
        let status: SharedString =
            format!("The saved source did not play: {why}. Finding another.").into();
        if view.search.is_none() {
            self.find_sources(window, cx);
        }
        if let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) {
            search.status = status;
        }
        self.reveal_sources();
        self.autoplay_check(window, cx);
        // The opening card stays on screen while another is found: the
        // start goes on, not back to the page.
        self.hold_from_title(window, cx);
        cx.notify();
        true
    }

    /// A source that played from Home, or anywhere but its title page, was
    /// given up as it started: open the title page, which finds another.
    pub(crate) fn replace_source(
        &mut self,
        card: u64,
        error: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.card(card).and_then(|work| work.open) else {
            return;
        };
        self.discover.replace = Some((card, error.to_owned()));
        self.open_card(open, true, window, cx);
    }

    /// Playing on activation, as sources arrive: play the best one once it
    /// is confident and the search is done or has had its time, or say
    /// that none is confident.
    pub(crate) fn autoplay_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        let Some(search) = view.search.as_mut() else {
            return;
        };
        if !view.autoplay || search.adding.is_some() {
            return;
        }
        let shared = sources::well_shared(&search.ranked, &search.candidates);
        let waited = search.started.elapsed();
        let pending = |awaited: bool| {
            !search.done
                && search.providers.iter().any(|(name, state)| {
                    *state == ProviderState::Searching
                        && (!awaited || sources::awaited(self.health.get(name), waited, shared))
                })
        };
        let searching = pending(false);
        // An indexer that is always slower than Play's wait is not waited
        // for once a confident source that is well shared is known, and one
        // never timed is waited for half as long. While only barely shared
        // ones are known, every indexer is waited for, and for longer.
        if sources::play_starts(&search.ranked, pending(true)) {
            view.autoplay = false;
            self.play_best(window, cx);
        } else if !searching {
            let none = search.candidates.is_empty();
            self.play_failed(if none {
                "No site lists a source for it yet. Try again later, or add a link of your own \
                 at the end of this page."
            } else {
                "No source is a confident match, so nothing started on its own. Choose one \
                 below: each says why it is uncertain."
            });
        }
        cx.notify();
    }

    /// Stop playing on activation and whatever source it was starting.
    pub(crate) fn cancel_autoplay_start(&mut self, cx: &mut Context<Self>) {
        self.discover.cancel_adding();
        if let Some(view) = self.discover.title.as_mut() {
            view.autoplay = false;
            if let Some(search) = view.search.as_mut() {
                search.status = match search.candidates.is_empty() {
                    true => "Stopped.".into(),
                    false => "Stopped. Choose a source below.".into(),
                };
            }
        }
        self.reveal_sources();
        cx.notify();
    }

    /// Scroll the title page to its sources.
    pub(crate) fn reveal_sources(&self) {
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        // Sections, in order: the top, Episodes for a series, then
        // Sources.
        let index = match view.catalog.title.kind {
            TitleKind::Movie => 1,
            TitleKind::Series => 2,
        };
        self.discover.title_scroll.scroll_to_top_of_item(index);
    }

    pub fn select_season(&mut self, season: u32, cx: &mut Context<Self>) {
        if let Some(view) = self.discover.title.as_mut() {
            view.autoplay = false;
            view.trouble = None;
            view.season_picked = true;
            view.season = Some(season);
            view.episode = None;
            view.work = None;
            view.search = None;
            self.discover.search_generation += 1;
        }
        cx.notify();
    }

    pub fn select_episode(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.discover.cancel_adding();
        if let Some(view) = self.discover.title.as_mut() {
            // A play request belongs to the episode it was made for.
            if view.episode != Some(index) {
                view.autoplay = false;
                view.trouble = None;
            }
            view.episode = Some(index);
            view.work = None;
            view.search = None;
            self.discover.search_generation += 1;
        }
        self.load_work(window, cx);
        cx.notify();
    }

    fn capability(&self, window: &Window, cx: &App) -> Capability {
        Capability {
            hdr_output: None,
            display_height: window
                .display(cx)
                .map(|d| (f32::from(d.bounds().size.height) * window.scale_factor()) as u32),
        }
    }

    /// The sources found so far and `more`, each once. The rows the keys are
    /// on, here and on the opening screen, stay the releases they were.
    fn merge_found(&mut self, more: Vec<Candidate>, first: bool) {
        let picking = self.discover.picking;
        let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) else {
            return;
        };
        let on =
            [search.cursor, picking].map(|at| at.and_then(|at| search.candidates.get(at)).cloned());
        let mut all = std::mem::take(&mut search.candidates);
        match first {
            true => drop(all.splice(0..0, more)),
            false => all.extend(more),
        }
        search.candidates = merge(all);
        let [cursor, picked] = on.map(|on| {
            let on = on?;
            search.candidates.iter().position(|c| c.same_release(&on))
        });
        search.cursor = cursor.or(search.cursor);
        self.discover.picking = picked.or(picking);
    }

    /// Source `at` of those found for the title.
    pub(crate) fn found(&self, at: usize) -> Option<&Candidate> {
        let search = self.discover.title.as_ref()?.search.as_ref()?;
        search.candidates.get(at)
    }

    fn rerank(&mut self, capability: Capability) {
        let mut prefs = sources::preferences(&self.settings);
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        let want = sources::want(&view.catalog.title);
        if let Some(search) = view.search.as_mut() {
            prefs.trusted = search.trusted.clone();
            search.capability = capability;
            search.ranked = rank(&search.candidates, &prefs, &capability, &want);
        }
    }

    /// The viewer reordered the indexers: sources already found rank by
    /// the new order straight away.
    pub(crate) fn trust_changed(&mut self, saved: &sources::Saved) {
        let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) else {
            return;
        };
        search.trusted = sources::trusted(saved);
        let capability = search.capability;
        self.rerank(capability);
    }

    /// Ask these providers, apart from those that are cooling off. What
    /// they answer is kept until it is read.
    fn ask_providers(
        &self,
        enabled: search::Sources,
        request: search::Request,
    ) -> async_channel::Receiver<SearchEvent> {
        let now = torflix_store::now_ms();
        let skipped: Vec<String> = self
            .health
            .iter()
            .filter(|(_, h)| h.cooling(now))
            .map(|(name, _)| name.clone())
            .collect();
        let events = search::search(
            self.http.clone(),
            enabled,
            request,
            SEARCH_DEADLINE,
            move |provider| skipped.iter().any(|s| s == provider),
        );
        let (send, receive) = async_channel::unbounded();
        std::thread::spawn(move || {
            for event in events {
                let done = matches!(event, SearchEvent::Done);
                if send.send_blocking(event).is_err() || done {
                    break;
                }
            }
        });
        receive
    }

    /// Look for the other releases of what a saved torrent is starting to
    /// play: see [`Early`]. A page that already lists them needs no more.
    pub(crate) fn search_early(
        &mut self,
        open: &crate::ui::library::Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = open.catalog else {
            return;
        };
        let wanted = open.episode;
        let reply = self.store.run(move |r| r.catalog(id));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(catalog)) = reply.await else {
                return;
            };
            let _ = this.update_in(cx, |shell, _, _| {
                let episode = wanted.and_then(|(season, number)| {
                    catalog
                        .episodes
                        .iter()
                        .find(|e| e.season == season && e.number == Some(number))
                });
                if wanted.is_some() && episode.is_none() {
                    return;
                }
                let request = sources::request(&catalog.title, episode);
                let listed = shell.discover.title.as_ref().is_some_and(|view| {
                    view.search.is_some()
                        && sources::request(&view.catalog.title, view.selected_episode()) == request
                });
                if listed {
                    return;
                }
                let saved = sources::Saved::load(&shell.credentials);
                let enabled = sources::sources(&shell.device, &saved);
                shell.discover.early = Some(Early {
                    request: request.clone(),
                    started: Instant::now(),
                    events: shell.ask_providers(enabled, request),
                });
            });
        })
        .detach();
    }

    /// Ask every enabled provider for sources of the selected movie or
    /// episode. Results appear as each provider answers.
    pub fn find_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let capability = self.capability(window, cx);
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        if !view.searchable() {
            self.discover.status = "Choose an episode first".into();
            cx.notify();
            return;
        }
        let saved = sources::Saved::load(&self.credentials);
        let enabled = sources::sources(&self.device, &saved);
        #[cfg(test)]
        let faked = self.discover.fake_sources.take();
        #[cfg(test)]
        let names = match &faked {
            Some((names, _)) => names.clone(),
            None => sources::provider_names(&enabled),
        };
        #[cfg(not(test))]
        let names = sources::provider_names(&enabled);
        let request = sources::request(&view.catalog.title, view.selected_episode());
        // The search begun as its saved source started is this one.
        let early = self
            .discover
            .early
            .take()
            .filter(|e| e.request == request && e.started.elapsed() < EARLY_FOR);
        let now = torflix_store::now_ms();
        let providers: Vec<(String, ProviderState)> = names
            .iter()
            .map(|name| {
                let state = match self.health.get(name) {
                    Some(h) if h.cooling(now) => ProviderState::Skipped(h.describe(now)),
                    _ => ProviderState::Searching,
                };
                (name.clone(), state)
            })
            .collect();
        let none = providers.is_empty();
        // Nothing will answer, so nothing can start on its own: said where
        // Play was pressed, or else with the sources.
        let stopped = none && view.autoplay;
        if stopped {
            view.autoplay = false;
            view.trouble = Some(
                "No source providers are turned on, so there is nowhere to look. Turn some on \
                 in Settings."
                    .into(),
            );
            self.discover
                .title_scroll
                .set_offset(gpui::Point::default());
        }
        view.search = Some(SourceSearch {
            candidates: Vec::new(),
            ranked: Vec::new(),
            providers,
            done: none,
            show_all: false,
            show_providers: false,
            show_names: false,
            picks: Vec::new(),
            asked: 0,
            reading: false,
            starting: Vec::new(),
            passed: Vec::new(),
            adding: None,
            // With nowhere to look, the empty list says so.
            status: SharedString::default(),
            cursor: None,
            started: early.as_ref().map_or_else(Instant::now, |e| e.started),
            trusted: sources::trusted(&saved),
            capability,
        });
        self.discover.search_generation += 1;
        if none {
            // What stopped Play is told at the top.
            if !stopped {
                self.reveal_sources();
            }
            cx.notify();
            return;
        }
        let generation = self.discover.search_generation;
        #[cfg(test)]
        let early = match faked {
            Some((_, events)) => Some(Early {
                request: request.clone(),
                started: Instant::now(),
                events,
            }),
            None => early,
        };
        let receive = match early {
            Some(early) => early.events,
            None => self.ask_providers(enabled, request),
        };
        if self.discover.title.as_ref().is_some_and(|t| t.autoplay) {
            // Slow providers get this long once a confident source is
            // known, ones never timed the shorter wait, and every provider
            // the longer one while nothing well shared is known: Play looks
            // again when each is over.
            cx.spawn_in(window, async move |this, cx| {
                let waits = [
                    sources::FRESH_WAIT,
                    sources::PLAY_WAIT - sources::FRESH_WAIT,
                    sources::WEAK_WAIT - sources::PLAY_WAIT,
                ];
                for wait in waits {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update_in(cx, |shell, window, cx| {
                        if shell.discover.search_generation == generation {
                            shell.autoplay_check(window, cx);
                        }
                    });
                }
            })
            .detach();
        } else {
            self.reveal_sources();
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receive.recv().await {
                let applied = this.update_in(cx, |shell, window, cx| {
                    if shell.discover.search_generation == generation {
                        shell.apply_search(event, window, cx);
                        true
                    } else {
                        false
                    }
                });
                if !matches!(applied, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Record how a provider's call ended and, for an answer, how long it
    /// took: Play does not wait for one that is always slow.
    fn record_health(
        &mut self,
        provider: &str,
        outcome: &Outcome,
        answered: Option<Duration>,
        cx: &mut Context<Self>,
    ) {
        let health = self
            .health
            .entry(provider.to_owned())
            .or_insert_with(|| Health::new(provider));
        health.record(outcome, torflix_store::now_ms());
        if let Some(elapsed) = answered {
            health.answered(elapsed.as_millis() as i64);
        }
        let saved = health.clone();
        let reply = self.store.run(move |r| r.save_health(&saved));
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = reply.await {
                    log::warn!("Cannot save provider health: {e:#}");
                }
            })
            .detach();
    }

    /// Apply one provider's answer to the source search.
    pub fn apply_search(
        &mut self,
        event: SearchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let capability = self.capability(window, cx);
        match event {
            SearchEvent::Results {
                provider,
                candidates,
                elapsed,
            } => {
                self.record_health(&provider, &Outcome::Ok, Some(elapsed), cx);
                if let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) {
                    set_state(
                        &mut search.providers,
                        &provider,
                        ProviderState::Found {
                            count: candidates.len(),
                            seconds: elapsed.as_secs_f64(),
                        },
                    );
                }
                self.merge_found(candidates, false);
                self.rerank(capability);
            }
            SearchEvent::Failed {
                provider,
                message,
                outcome,
                ..
            } => {
                self.record_health(&provider, &outcome, None, cx);
                if let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) {
                    set_state(
                        &mut search.providers,
                        &provider,
                        ProviderState::Failed(message),
                    );
                }
            }
            SearchEvent::Done => {
                if let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) {
                    search.done = true;
                    for (_, state) in &mut search.providers {
                        if *state == ProviderState::Searching {
                            *state = ProviderState::Failed(format!(
                                "No answer within {} s",
                                SEARCH_DEADLINE.as_secs()
                            ));
                        }
                    }
                    log::info!(
                        "Source search finished in {:.1} s with {} releases",
                        search.started.elapsed().as_secs_f64(),
                        search.candidates.len()
                    );
                }
            }
        }
        self.autoplay_check(window, cx);
        cx.notify();
    }

    /// Add a magnet link or `.torrent` URL the viewer pasted as a candidate.
    pub fn add_manual(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.discover.manual.text.trim().to_owned();
        let capability = self.capability(window, cx);
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        let Some(search) = view.search.as_mut() else {
            return;
        };
        if search.adding.is_some() {
            search.status = "Wait until the source being added is done".into();
            cx.notify();
            return;
        }
        match search::manual(&text) {
            Some(mut candidate) => {
                candidate.title = view.catalog.title.name.clone();
                search.status = "Added. Choose it below to check and play it.".into();
                self.discover.manual.text.clear();
                self.merge_found(vec![candidate], true);
                self.rerank(capability);
            }
            None => search.status = "Paste a magnet link or an http(s) .torrent address".into(),
        }
        cx.notify();
    }

    /// Whether torrents may transfer. Otherwise says so where Play was
    /// pressed, and nothing more is tried on its own.
    fn transfers_allowed(&mut self, play: bool, cx: &mut Context<Self>) -> bool {
        if !self.config.peers.is_empty() || self.device.torrents_allowed {
            return true;
        }
        if let Some(view) = self.discover.title.as_mut() {
            view.autoplay = false;
            if let Some(search) = view.search.as_mut() {
                search.status =
                    format!("{}. See Peers below.", crate::torrents::NOT_ALLOWED).into();
            }
        }
        if play {
            // Said at the top of the page, not only down in Sources.
            self.play_failed(format!(
                "{}. Peers, at the end of this page, allows them.",
                crate::torrents::NOT_ALLOWED
            ));
        }
        cx.notify();
        false
    }

    /// Play the best source that works, if any is a confident match: the
    /// best ones are asked at once, and the first whose start arrives fast
    /// enough plays. Else say why not.
    pub fn play_best(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The source that just failed to play is not the one to try.
        let capability = self.capability(window, cx);
        if let Some(view) = self.discover.title.as_mut()
            && let Some((hash, why)) = &view.avoid
            && let Some(search) = view.search.as_mut()
        {
            let mut marked = false;
            for candidate in &mut search.candidates {
                let same = candidate
                    .info_hash
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(hash));
                if same && !matches!(candidate.verified, Some(Verified::Failed(_))) {
                    candidate.verified =
                        Some(Verified::Failed(format!("It did not play just now: {why}")));
                    marked = true;
                }
            }
            if marked {
                self.rerank(capability);
            }
        }
        let Some(search) = self.discover.title.as_ref().and_then(|t| t.search.as_ref()) else {
            return;
        };
        let Some(best) = automatic(&search.ranked).map(|r| r.index) else {
            // With nothing found, the search's own status says why and what
            // to do; it stays.
            if !search.ranked.is_empty()
                && let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut())
            {
                search.status =
                    "No source is a confident match. Choose one below after reading why.".into();
                cx.notify();
            }
            return;
        };
        if !self.transfers_allowed(true, cx) {
            return;
        }
        self.discover.cancel_adding();
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        let (title, episode) = (view.catalog.title.clone(), view.selected_episode().cloned());
        view.trouble = None;
        let Some(search) = view.search.as_mut() else {
            return;
        };
        let ranked = search.ranked.clone();
        let cancel = Cancel::new();
        let snapshot = search.begin_choosing(best, cancel.clone());
        let generation = self.discover.search_generation;
        let (http, config, device) = (self.http.clone(), self.config.clone(), self.device.clone());
        let limit = self.config.limit.unwrap_or(self.device.cache_limit_mib);
        let (send, receive) = async_channel::unbounded();
        let (worker, asked) = (cancel.clone(), snapshot.clone());
        let background = self.background.clone();
        #[cfg(test)]
        if self.discover.mute_sources {
            self.hold_from_title(window, cx);
            cx.notify();
            return;
        }
        std::thread::spawn(move || {
            // A preparation gives way while starts are read: it would
            // share the line with them, and the cache entry with one. It
            // stays away while the engine that read them waits for the
            // player.
            let foreground = background.as_ref().map(|b| b.foreground());
            let hold = foreground.map(|held| Box::new(held) as Box<dyn std::any::Any + Send>);
            let fetch = sources::Fetch {
                http: &http,
                config: &config,
                device: &device,
                limit,
                patient: false,
            };
            let steps = send.clone();
            let chosen = sources::choose_to_play(
                &asked,
                &ranked,
                &title,
                episode.as_ref(),
                &fetch,
                &worker,
                hold,
                &mut |step| {
                    let _ = steps.send_blocking(Ok(step));
                },
            );
            let _ = send.send_blocking(Err(chosen));
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(reply) = receive.recv().await {
                let current = this.update_in(cx, |shell, window, cx| {
                    if shell.discover.search_generation != generation || cancel.is_cancelled() {
                        return false;
                    }
                    match reply {
                        Ok(step) => shell.choosing_step(&snapshot, step, window, cx),
                        Err(chosen) => shell.chosen(&snapshot, chosen, window, cx),
                    }
                    true
                });
                if !matches!(current, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        self.hold_from_title(window, cx);
        cx.notify();
    }

    /// Finding the best source that works moved on: say so, and mark the
    /// release it learned about. `asked` are the candidates as they were
    /// when it began; rows may have moved since.
    pub(crate) fn choosing_step(
        &mut self,
        asked: &[Candidate],
        step: sources::Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let capability = self.capability(window, cx);
        let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) else {
            return;
        };
        let measured = matches!(step, sources::Step::Measured(..));
        match step {
            sources::Step::Asking(count) => {
                search.asked = count;
                search.status = match count {
                    1 => "Checking the best source".into(),
                    n if n <= torflix_core::policy::availability::WIDTH => {
                        format!("Checking the {n} best sources at once").into()
                    }
                    n => format!("The first choices did not answer. Checking {n} sources.").into(),
                };
            }
            sources::Step::Measuring(index) => {
                let Some(candidate) = asked.get(index) else {
                    return;
                };
                // One whose start was too slow is read once more when nothing
                // else is left.
                let again = search.candidates.iter().any(|c| {
                    c.same_release(candidate) && matches!(c.verified, Some(Verified::Slow { .. }))
                });
                search.status = match again {
                    true => format!("Trying {} once more", source_label(candidate)),
                    false => format!("Starting {}", source_label(candidate)),
                }
                .into();
                search.reading = true;
                if !search.starting.iter().any(|s| s.same_release(candidate)) {
                    search.starting.push(candidate.clone());
                }
                if let Some(adding) = search.adding.as_mut() {
                    adding.0 = candidate.clone();
                }
            }
            sources::Step::Passed(index) => {
                let Some(candidate) = asked.get(index) else {
                    return;
                };
                search.starting.retain(|s| !s.same_release(candidate));
                search.passed.push(candidate.clone());
            }
            sources::Step::Marked(index, verified) | sources::Step::Measured(index, verified) => {
                let Some(candidate) = asked.get(index) else {
                    return;
                };
                search.starting.retain(|s| !s.same_release(candidate));
                // Only a start that was being read changes what is said: the
                // others failed quietly beside it.
                match (&verified, measured) {
                    (
                        Verified::Slow {
                            rate_bps,
                            needed_bps,
                        },
                        true,
                    ) => {
                        search.status = format!(
                            "{} is too slow right now ({:.1} of {:.1} Mbit/s). Trying another.",
                            source_label(candidate),
                            *rate_bps as f64 / 1e6,
                            *needed_bps as f64 / 1e6
                        )
                        .into();
                    }
                    (Verified::Failed(_), true) => {
                        search.status =
                            format!("{} sent nothing. Trying another.", source_label(candidate))
                                .into();
                    }
                    _ => {}
                }
                if let Some(row) = search
                    .candidates
                    .iter_mut()
                    .find(|c| c.same_release(candidate))
                {
                    row.verified = Some(verified);
                }
                self.rerank(capability);
            }
        }
        cx.notify();
    }

    /// Finding the best source that works ended: save and play it, or say
    /// why nothing plays.
    pub(crate) fn chosen(
        &mut self,
        asked: &[Candidate],
        chosen: sources::Chosen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        let Some(search) = view.search.as_mut() else {
            return;
        };
        match chosen {
            sources::Chosen::Play(picked) => {
                let Some(candidate) = asked.get(picked.index) else {
                    search.adding = None;
                    return;
                };
                if let Some(adding) = search.adding.as_mut() {
                    adding.0 = candidate.clone();
                    adding.2 = Adding::Checking;
                }
                if let Verified::Slow {
                    rate_bps,
                    needed_bps,
                } = &picked.verified
                {
                    // Nothing kept up: the least slow plays, and says so.
                    self.notice = format!(
                        "Every source is slow right now. Playing the best of them at {:.1} of \
                         the {:.1} Mbit/s it needs, so expect pauses.",
                        *rate_bps as f64 / 1e6,
                        *needed_bps as f64 / 1e6
                    )
                    .into();
                }
                self.save_candidate(picked.verified, &picked.metainfo, picked.file, window, cx);
            }
            sources::Chosen::Nothing(why) | sources::Chosen::TooSlow(why) => {
                search.adding = None;
                // Said once, at the top of the page. Each source's row says
                // what was found for it.
                search.status = SharedString::default();
                self.play_failed(why);
            }
            sources::Chosen::Cancelled => search.adding = None,
        }
        cx.notify();
    }

    /// Resolve candidate `index`, choose its file, check its stream, save
    /// it as the title's source and optionally play it.
    pub fn add_candidate(
        &mut self,
        index: usize,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.transfers_allowed(play, cx) {
            return;
        }
        self.discover.cancel_adding();
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        view.trouble = None;
        let Some(search) = view.search.as_mut() else {
            return;
        };
        let Some(candidate) = search.candidates.get(index).cloned() else {
            return;
        };
        let cancel = Cancel::new();
        (search.asked, search.reading) = (0, false);
        search.picks.clear();
        search.adding = Some((candidate.clone(), play, Adding::Resolving, cancel.clone()));
        search.status = format!("Asking for {}", source_label(&candidate)).into();
        let generation = self.discover.search_generation;
        let (http, config, device) = (self.http.clone(), self.config.clone(), self.device.clone());
        let (send, receive) = async_channel::bounded(1);
        let worker = cancel.clone();
        #[cfg(test)]
        if self.discover.mute_sources {
            if play {
                self.hold_from_title(window, cx);
            }
            cx.notify();
            return;
        }
        std::thread::spawn(move || {
            let _ = send.send_blocking(sources::resolve(
                &candidate, &http, &config, &device, &worker,
            ));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(resolved) = receive.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.discover.search_generation != generation || cancel.is_cancelled() {
                    return;
                }
                shell.candidate_resolved(resolved, window, cx);
            });
        })
        .detach();
        if play {
            self.hold_from_title(window, cx);
        }
        cx.notify();
    }

    /// The source being added is to play once it answers.
    fn play_adding(&self) -> bool {
        self.discover
            .title
            .as_ref()
            .and_then(|view| view.search.as_ref())
            .and_then(|search| search.adding.as_ref())
            .is_some_and(|(_, play, ..)| *play)
    }

    /// The file list of the source being added arrived: choose its video,
    /// ask the viewer when that is unclear, or fail it.
    fn candidate_resolved(
        &mut self,
        resolved: Result<Metainfo, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let metainfo = match resolved {
            Ok(metainfo) => metainfo,
            Err(e) => return self.candidate_failed(e, window, cx),
        };
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        let Some((candidate, ..)) = view.search.as_ref().and_then(|s| s.adding.as_ref()) else {
            return;
        };
        let chosen = sources::video_for(
            candidate,
            &metainfo.files,
            &view.catalog.title,
            view.selected_episode(),
        );
        match chosen {
            // A pack without this episode.
            Err(why) => self.candidate_failed(why, window, cx),
            Ok(Some(file)) => self.check_candidate(Arc::new(metainfo), file, window, cx),
            Ok(None) => {
                let found = videos(&metainfo.files);
                if found.is_empty() {
                    self.candidate_failed(
                        "That torrent has no .mkv or .mp4 file".into(),
                        window,
                        cx,
                    );
                    return;
                }
                let search = self.discover.title.as_mut().and_then(|t| t.search.as_mut());
                if let Some(search) = search
                    && let Some(adding) = search.adding.as_mut()
                {
                    search.status = "Choose the file that holds this title".into();
                    adding.2 = Adding::ChoosingFile {
                        metainfo: Arc::new(metainfo),
                        videos: found,
                        at: 0,
                    };
                }
                cx.notify();
            }
        }
    }

    /// As if candidate `index` had been asked to play and its file list
    /// had arrived: tests use it without a swarm.
    #[cfg(test)]
    pub(crate) fn resolved_candidate(
        &mut self,
        index: usize,
        metainfo: Metainfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) else {
            return;
        };
        let candidate = search.candidates[index].clone();
        search.adding = Some((candidate, true, Adding::Resolving, Cancel::new()));
        self.candidate_resolved(Ok(metainfo), window, cx);
    }

    /// The viewer chose the file of an ambiguous torrent.
    pub fn choose_candidate_file(
        &mut self,
        file: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let metainfo = self
            .discover
            .title
            .as_ref()
            .and_then(|t| t.search.as_ref())
            .and_then(|s| s.adding.as_ref())
            .and_then(|(_, _, adding, _)| match adding {
                Adding::ChoosingFile { metainfo, .. } => Some(metainfo.clone()),
                _ => None,
            });
        if let Some(metainfo) = metainfo {
            self.check_candidate(metainfo, file, window, cx);
            if self.play_adding() {
                self.hold_from_title(window, cx);
            }
        }
    }

    /// The source the viewer chose did not work: say why in their words,
    /// and mark its row. Nothing else starts in its place.
    pub(crate) fn candidate_failed(
        &mut self,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let capability = self.capability(window, cx);
        // On the opening screen the list comes back, as it was.
        let picking = self.handoff && self.discover.picking.is_some();
        if let Some(view) = self.discover.title.as_mut()
            && let Some(search) = view.search.as_mut()
        {
            search.status = format!(
                "That source did not work: {}. Choose another{}",
                sources::plain(&error),
                match picking {
                    true => ".",
                    false => " below, or Play picks the best one that answers.",
                }
            )
            .into();
            if let Some((added, ..)) = search.adding.take()
                && let Some(candidate) = search
                    .candidates
                    .iter_mut()
                    .find(|c| c.same_release(&added))
            {
                candidate.verified = Some(Verified::Failed(error));
            }
        }
        self.rerank(capability);
        cx.notify();
    }

    /// Read the start of the chosen file, then save it.
    fn check_candidate(
        &mut self,
        metainfo: Arc<Metainfo>,
        file: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        let title = &view.catalog.title;
        let Some(search) = view.search.as_mut() else {
            return;
        };
        let Some((candidate, play, adding, cancel)) = search.adding.as_mut() else {
            return;
        };
        let play = *play;
        *adding = Adding::Checking;
        let cancel = cancel.clone();
        search.status = "Checking that it plays".into();
        let needed = metainfo.files.get(file).and_then(|f| {
            torflix_core::policy::availability::bitrate(
                f.size,
                sources::runtime_seconds(candidate, title),
            )
        });
        let generation = self.discover.search_generation;
        let (config, device) = (self.config.clone(), self.device.clone());
        let limit = self.config.limit.unwrap_or(self.device.cache_limit_mib);
        let (send, receive) = async_channel::bounded(1);
        let worker = cancel.clone();
        let checked = metainfo.clone();
        let background = self.background.clone();
        #[cfg(test)]
        if self.discover.mute_sources {
            cx.notify();
            return;
        }
        std::thread::spawn(move || {
            let verified = if play {
                // The engine that reads its start plays it, as for a source
                // Play chose itself, and preparations give way meanwhile.
                let foreground = background.as_ref().map(|b| b.foreground());
                let hold = foreground.map(|held| Box::new(held) as Box<dyn std::any::Any + Send>);
                sources::verify_to_play(
                    &checked, file, needed, &config, &device, limit, &worker, hold,
                )
            } else {
                sources::verify(&checked, file, needed, &config, &device, limit, &worker)
            };
            let _ = send.send_blocking(verified);
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(verified) = receive.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.discover.search_generation != generation || cancel.is_cancelled() {
                    return;
                }
                match verified {
                    Verified::Failed(why) => shell.candidate_failed(why, window, cx),
                    // The viewer chose it: a slow one plays too, and says so.
                    Verified::Slow {
                        rate_bps,
                        needed_bps,
                    } => {
                        shell.notice = format!(
                            "This source is slow right now: {:.1} of the {:.1} Mbit/s it                              needs, so expect pauses.",
                            rate_bps as f64 / 1e6,
                            needed_bps as f64 / 1e6
                        )
                        .into();
                        shell.save_candidate(verified, &metainfo, file, window, cx)
                    }
                    readable => shell.save_candidate(readable, &metainfo, file, window, cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// As if candidate `index` had resolved to `metainfo` and its file had
    /// been read: tests use it to save and play without a swarm.
    #[cfg(test)]
    pub(crate) fn checked(
        &mut self,
        index: usize,
        metainfo: Metainfo,
        file: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) else {
            return;
        };
        let candidate = search.candidates[index].clone();
        search.adding = Some((candidate, true, Adding::Checking, Cancel::new()));
        self.save_candidate(
            Verified::Readable {
                rate_bps: 8_000_000,
                needed_bps: None,
            },
            &metainfo,
            file,
            window,
            cx,
        );
    }

    fn save_candidate(
        &mut self,
        verified: Verified,
        metainfo: &Metainfo,
        file: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let capability = self.capability(window, cx);
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        let link = view.link();
        let title = sources::work_title(&view.catalog.title, view.selected_episode());
        let Some(search) = view.search.as_mut() else {
            return;
        };
        let Some((added, play, adding, cancel)) = search.adding.as_mut() else {
            return;
        };
        *adding = Adding::Saving;
        let cancel = cancel.clone();
        added.verified = Some(verified.clone());
        let play = *play;
        // Save the row as it is now: listings merged into it while it was
        // checked add their provenance. A row that came to name another
        // file of the torrent describes that file, not this one.
        let row = search.candidates.iter_mut().find(|c| {
            c.same_release(added)
                && (c.file.is_none()
                    || named_video(&metainfo.files, c.file.as_deref()) == Some(file))
        });
        let latest = match row {
            Some(candidate) => {
                candidate.verified = Some(verified);
                candidate.clone()
            }
            None => added.clone(),
        };
        let Some(source) = sources::new_source(&latest, metainfo, file) else {
            search.adding = None;
            return;
        };
        // Playing it means watching this source, not the one saved before.
        let choose = play && self.session.is_none();
        let profile = self.profile.as_ref().map(|p| p.id);
        let target = Cut {
            edition: source.edition.clone(),
            duration: latest.seconds.map(f64::from),
            episode: None,
        };
        let (hash, index) = (source.torrent.info_hash.clone(), source.torrent.file);
        let wanted = (hash.clone(), index);
        self.rerank(capability);
        let reply = self.store.run(move |r| {
            let imported = r.add_catalog_torrent(&link, &title, &source)?;
            let work = match &imported {
                CatalogImported::AddedSource(work) | CatalogImported::Existing(work) if choose => {
                    work.id
                }
                _ => return Ok((imported, None)),
            };
            let resumes = match profile {
                Some(profile) => r.progress(profile, work)?.position_ms > 0,
                None => false,
            };
            let sources = r.sources(work)?;
            if let Some(why) = keep_current(&sources, (&hash, index), target, resumes) {
                return Ok((imported, Some(why)));
            }
            let chosen = r.use_source(work, &hash, index)?;
            Ok((
                match imported {
                    CatalogImported::AddedSource(_) => CatalogImported::AddedSource(chosen),
                    _ => CatalogImported::Existing(chosen),
                },
                None,
            ))
        });
        let generation = self.discover.search_generation;
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                // Cancelled while saving: keep what was saved, play nothing.
                let current =
                    shell.discover.search_generation == generation && !cancel.is_cancelled();
                let (saved, kept) = match saved {
                    Ok((imported, kept)) => (Ok(imported), kept),
                    Err(e) => (Err(e), None),
                };
                let message = match (&saved, &kept) {
                    (Ok(_), Some(why)) => format!(
                        "Saved as another source but not played: {why}. Its saved position \
                         belongs to the source it played before. Choose it under Sources (O) \
                         while playing: the player checks its runtime and asks before \
                         starting another cut from the beginning."
                    ),
                    _ => match &saved {
                        Ok(CatalogImported::Added(work)) => {
                            format!("Added “{}” to the library", work.title)
                        }
                        Ok(CatalogImported::AddedSource(work)) => {
                            format!("Added another source to “{}”", work.title)
                        }
                        Ok(CatalogImported::Existing(work)) => {
                            format!("“{}” already plays from this source", work.title)
                        }
                        Err(e) => {
                            log::warn!("Cannot save the source: {e:#}");
                            "This source could not be saved, so it does not play. Try again."
                                .to_owned()
                        }
                    },
                };
                if current && let Some(view) = shell.discover.title.as_mut() {
                    if let Ok(imported) = &saved {
                        view.work = Some(imported.work().clone());
                    }
                    if let Some(search) = view.search.as_mut() {
                        search.adding = None;
                        search.status = message.clone().into();
                    }
                }
                let Ok(imported) = saved else {
                    cx.notify();
                    return;
                };
                // A download of it may be waiting for a source.
                shell.background(crate::background::Command::Reconcile);
                let card = imported.work().id.0 as u64;
                let playing = shell.session.as_ref().is_some_and(|s| s.card == card);
                if play && current && playing {
                    // Chosen for the title playing: it takes over there, at
                    // the same moment.
                    if let Some(session) = shell.session.as_mut() {
                        session.switcher.want = Some(wanted.clone());
                    }
                    shell.show_controls(window, cx);
                    shell.panel = Some(crate::ui::controls::Panel::Sources);
                    shell.load_sources(window, cx);
                } else if play && current && kept.is_none() {
                    shell.play_saved(card, window, cx);
                } else {
                    shell.refresh(Some(card), window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Play a library title by its card once Home has it.
    pub fn play_saved(&mut self, card: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        // It plays only for the title and episode it was asked for, if
        // nothing dropped the request meanwhile.
        self.discover.loading_saved = true;
        let epoch = self.discover.play_epoch;
        let link = self.discover.title.as_ref().map(|t| t.link());
        let fullscreen = self.held_by_fullscreen();
        let reply = self
            .store
            .run(move |r| crate::ui::home::load_saved(r, profile, fullscreen));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                // Another Play, or a way out of this one, came since: what
                // opens now is not this answer's to select, end or explain.
                let current = shell.discover.play_epoch == epoch;
                if current {
                    shell.discover.loading_saved = false;
                }
                let wanted = current
                    && shell.page == Page::Title
                    && shell.discover.title.as_ref().map(|t| t.link()) == link;
                match saved {
                    Ok(saved) => {
                        let data = crate::ui::library::shelves(&saved, shell.samples);
                        shell.set_shelves(data, wanted.then_some(card), window, cx);
                        if !wanted {
                            cx.notify();
                            return;
                        }
                        match shell.card(card) {
                            Some(found) => shell.play_card(&found, window, cx),
                            None => shell.report("The new title is not in the library".into(), cx),
                        }
                    }
                    Err(e) if !wanted => log::warn!("Cannot load the library: {e:#}"),
                    Err(e) => {
                        shell.end_handoff(window, cx);
                        shell.report(format!("Cannot load the library: {e:#}"), cx)
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn discover_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A key a field left to the platform to make text of.
        if self.deferred {
            return;
        }
        let key = event.keystroke.key.as_str();
        if self.autoplay.is_some() {
            match key {
                "escape" => {
                    self.cancel_autoplay(cx);
                    self.restore_focus(window, cx);
                    return;
                }
                // A focused button, its own Cancel too, takes Enter itself.
                "enter" if self.page == Page::Title && self.discover.focus.is_focused(window) => {
                    self.autoplay_now(window, cx);
                    return;
                }
                _ => {}
            }
        }
        if key == "escape" && self.page == Page::Discover && self.result_opening() {
            // Stop the result on its way and stay on the results.
            self.drop_opening();
            cx.notify();
            return;
        }
        if key == "escape" && self.page == Page::Title && self.starting() {
            // Stop what is starting and stay on the title.
            self.cancel_autoplay_start(cx);
            return;
        }
        if matches!(key, "escape" | "backspace") {
            // Escape leaves the source list first; Backspace is Back, as
            // the button at the top.
            if key == "escape" && self.page == Page::Title && self.leave_source_list() {
                cx.notify();
                return;
            }
            if key == "escape" && self.page == Page::Title && self.leave_related(window, cx) {
                cx.notify();
                return;
            }
            self.go_back(window, cx);
            return;
        }
        if event.keystroke.modifiers.modified() {
            return;
        }
        if self.page == Page::Title && self.file_key(key, window, cx) {
            cx.notify();
            return;
        }
        if self.page == Page::Title && self.source_key(key, window, cx) {
            cx.notify();
            return;
        }
        if self.page == Page::Title && self.related_key(key, window, cx) {
            cx.notify();
            return;
        }
        if self.page != Page::Title {
            // A focused filter or button takes Enter and Space itself.
            let control = !self.discover.focus.is_focused(window)
                && !self.discover.query.focus.is_focused(window);
            if control && matches!(key, "enter" | "space") {
                return;
            }
            let count = self.results_count();
            let columns = self.discover.columns.get().max(1);
            let selected = self.discover.selected;
            match key {
                "right" if count > 0 => self.discover.selected = (selected + 1).min(count - 1),
                "left" => self.discover.selected = selected.saturating_sub(1),
                "down" if count > 0 => self.discover.selected = (selected + columns).min(count - 1),
                "up" if selected < columns => self.discover.query.focus.focus(window, cx),
                "up" => self.discover.selected -= columns,
                "home" => self.discover.selected = 0,
                "end" if count > 0 => self.discover.selected = count - 1,
                // A result opens its page, as a click does; P plays.
                "enter" | "space" | "t" => self.activate_result(selected, false, window, cx),
                "p" => self.activate_result(selected, true, window, cx),
                "/" => self.discover.query.focus.focus(window, cx),
                _ => return,
            }
            if self.discover.selected != selected {
                // Another result chosen: one still opening is not shown.
                self.drop_opening();
            }
            self.discover.result_rows.reveal(
                &self.discover.results_scroll,
                self.discover.selected,
                window,
            );
            cx.notify();
            return;
        }
        // A focused button (Favorite, Back, a source's Play) takes Enter
        // and Space itself, on their release: the page's own Enter is for
        // when the page has the keys.
        if matches!(key, "enter" | "space") && !self.discover.focus.is_focused(window) {
            return;
        }
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        let series = view.catalog.title.kind == TitleKind::Series;
        let busy = view.search.as_ref().is_some_and(|s| s.adding.is_some());
        match key {
            "f" => self.find_sources(window, cx),
            // As the Play best button: not while a source is starting.
            "b" if busy => {}
            "b" => self.play_best(window, cx),
            "s" => self.choose_title_source(window, cx),
            "enter" | "p" if series => match view.episode {
                Some(index) => self.play_episode(index, window, cx),
                None => self.step_episode(1, window, cx),
            },
            "enter" | "p" => self.play_title(window, cx),
            "t" => self.play_trailer(window, cx),
            "l" => self.toggle_title_favorite(window, cx),
            "v" => self.toggle_title_watchlist(window, cx),
            "y" => self.rate_selected(window, cx),
            "w" if series => self.download_season(window, cx),
            "w" => self.download_film(window, cx),
            "m" if series => {
                if let Some(index) = view.episode {
                    let watched = view
                        .catalog
                        .episodes
                        .get(index)
                        .and_then(|e| Some((e.season, e.number?)))
                        .is_some_and(|n| view.following.watched.contains(&n));
                    self.mark_episode(index, !watched, window, cx);
                }
            }
            "down" => self.step_episode(1, window, cx),
            "up" => self.step_episode(-1, window, cx),
            "]" => self.step_season(1, cx),
            "[" => self.step_season(-1, cx),
            _ => return,
        }
        cx.notify();
    }

    /// A play on activation or a source being added is under way.
    pub(crate) fn starting(&self) -> bool {
        self.discover.title.as_ref().is_some_and(|view| {
            view.autoplay || view.search.as_ref().is_some_and(|s| s.adding.is_some())
        })
    }

    /// The viewer is asked which file of a torrent holds the title.
    pub(crate) fn asking_file(&self) -> bool {
        self.discover
            .title
            .as_ref()
            .and_then(|view| view.search.as_ref())
            .and_then(|search| search.adding.as_ref())
            .is_some_and(|(_, _, adding, _)| matches!(adding, Adding::ChoosingFile { .. }))
    }

    /// Up, Down and Enter while the viewer is asked which file of a
    /// torrent holds the title. False when no file is being chosen.
    pub(crate) fn file_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) else {
            return false;
        };
        let Some((_, _, Adding::ChoosingFile { videos, at, .. }, _)) = search.adding.as_mut()
        else {
            return false;
        };
        let last = videos.len().saturating_sub(1);
        match key {
            "down" => *at = (*at + 1).min(last),
            "up" => *at = at.saturating_sub(1),
            "home" => *at = 0,
            "end" => *at = last,
            "enter" => {
                if let Some(&file) = videos.get(*at) {
                    self.choose_candidate_file(file, window, cx);
                }
            }
            _ => return false,
        }
        // Asked over the player, the list scrolls on its own.
        if self.handoff
            && let Some((_, _, Adding::ChoosingFile { at, .. }, _)) = self
                .discover
                .title
                .as_ref()
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.adding.as_ref())
        {
            self.chrome.panel_rows.show(&self.chrome.panel_scroll, *at);
        }
        true
    }

    /// Tab moves on: the source list and the related titles give the
    /// arrows back.
    fn leave_lists(&mut self) {
        if self.page != Page::Title {
            return;
        }
        if let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) {
            search.cursor = None;
        }
    }

    /// Give the keys back to the page. False if they were not on the titles
    /// like this one.
    fn leave_related(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let inside = self.discover.related_focus.is_focused(window);
        if inside {
            self.discover.focus.focus(window, cx);
        }
        inside
    }

    /// Tab came to the titles like this one: they are at the page's end.
    fn reveal_related(&mut self, window: &mut Window) {
        if self.page == Page::Title && self.discover.related_focus.is_focused(window) {
            self.discover.title_scroll.scroll_to_bottom();
        }
    }

    /// The keys of the row of titles like this one. Tab or R moves into it,
    /// at the end of the page; there Left and Right move, Enter opens the
    /// title, and Up or R give the keys back. False for a key that is not its
    /// own.
    fn related_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.discover.title.as_mut() else {
            return false;
        };
        let shown = view.related_shown.min(view.related.len());
        if !self.discover.related_focus.is_focused(window) {
            if key != "r" || shown == 0 {
                return false;
            }
            view.related_at = Some(0);
            self.discover.related_focus.focus(window, cx);
            self.discover.title_scroll.scroll_to_bottom();
            return true;
        }
        let last = shown.saturating_sub(1);
        let at = view.related_at.unwrap_or(0).min(last);
        let columns = view.related_columns.max(1);
        match key {
            // All of them: rows above and below as in any grid.
            "down" if shown > columns => view.related_at = Some((at + columns).min(last)),
            "up" if at >= columns => view.related_at = Some(at - columns),
            "right" => view.related_at = Some((at + 1).min(last)),
            "left" => view.related_at = Some(at.saturating_sub(1)),
            "home" => view.related_at = Some(0),
            "end" => view.related_at = Some(last),
            "up" | "r" => self.discover.focus.focus(window, cx),
            "enter" | "space" => {
                if let Some(open) = view.related.get(at.min(last)).and_then(|c| c.open.clone()) {
                    self.open_card(open, false, window, cx);
                }
            }
            // Every other key keeps its meaning on the page.
            _ => return false,
        }
        let view = self.discover.title.as_ref();
        if shown > columns
            && let Some(at) = view.and_then(|v| v.related_at)
        {
            self.discover
                .related_rows
                .show(&self.discover.title_scroll, at);
        }
        true
    }

    /// Give the keys back to the episodes. False if they were not in the
    /// source list.
    fn leave_source_list(&mut self) -> bool {
        self.discover
            .title
            .as_mut()
            .and_then(|t| t.search.as_mut())
            .and_then(|s| s.cursor.take())
            .is_some()
    }

    /// A key while the source list has the keys. False if it is not the
    /// list's to handle.
    fn source_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.discover.title.as_mut() else {
            return false;
        };
        let Some(search) = view.search.as_mut() else {
            return false;
        };
        let Some(at) = search.cursor_at() else {
            return false;
        };
        // As the row's buttons: not while another source is starting.
        let busy = search.adding.is_some();
        let count = search.ranked.len();
        let last = count.saturating_sub(1);
        let index = search.ranked.get(at).map(|r| r.index);
        let offered = search
            .ranked
            .get(at)
            .is_some_and(|r| !matches!(r.tier, Tier::Rejected(_)));
        let to = match key {
            "down" | "j" => Some((at + 1).min(last)),
            "up" | "k" if at == 0 => {
                search.cursor = None;
                return true;
            }
            "up" | "k" => Some(at - 1),
            "home" => Some(0),
            "end" => Some(last),
            "tab" => {
                search.cursor = None;
                return true;
            }
            "enter" | "space" | "p" | "a" => {
                let Some(index) = index.filter(|_| offered && !busy) else {
                    return true;
                };
                let play = key != "a";
                if play {
                    // The viewer's own choice: no other is tried after it.
                    view.autoplay = false;
                }
                self.add_candidate(index, play, window, cx);
                return true;
            }
            _ => return false,
        };
        if let Some(to) = to {
            if to >= folded(&search.ranked) {
                search.show_all = true;
            }
            search.cursor = search.ranked.get(to).map(|r| r.index).or(search.cursor);
            self.discover
                .source_rows
                .reveal(&self.discover.title_scroll, to, window);
        }
        true
    }

    /// Ask where the title's local file is now.
    pub(crate) fn locate_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self
            .discover
            .title
            .as_ref()
            .and_then(|v| v.work.as_ref())
            .map(|w| w.id)
        {
            self.locate_work(id, window, cx);
        }
    }

    /// Ask where library work `id`'s local file is now, and point it there.
    pub(crate) fn locate_work(
        &mut self,
        id: torflix_core::WorkId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Locate".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update_in(cx, |shell, window, cx| {
                    shell.relocate_work(id, path, window, cx)
                });
            }
        })
        .detach();
    }

    /// Point library work `id`'s local file at `path`, keeping its title,
    /// links and history. Said where it was asked: on the title page, or
    /// on the Correct page.
    pub(crate) fn relocate_work(
        &mut self,
        id: torflix_core::WorkId,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let say = |shell: &mut Self, text: SharedString| {
            if shell.page == Page::Import {
                shell.import.status = text;
            } else {
                shell.notice = text;
            }
        };
        // Its drive may take a while to answer.
        let looked = cx.background_spawn(async move { crate::local_media(&path) });
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (path, size) = match looked.await {
                Ok(found) => found,
                Err(e) => {
                    let _ = this.update(cx, |shell, cx| {
                        say(shell, format!("{e}.").into());
                        cx.notify();
                    });
                    return;
                }
            };
            let moved = store.run(move |r| r.move_local_file(id, &path, size)).await;
            let _ = this.update_in(cx, |shell, window, cx| {
                match moved {
                    Ok(work) => {
                        if let Some(view) = shell.discover.title.as_mut()
                            && view.work.as_ref().is_some_and(|w| w.id == id)
                        {
                            view.work = Some(work);
                            view.missing_file = false;
                        }
                        if shell.notice.contains("did not play")
                            || shell.notice.starts_with("Playback failed")
                        {
                            shell.notice = SharedString::default();
                        }
                        let found = if shell.page == Page::Import {
                            "Found it. Its history stays; Escape goes back."
                        } else {
                            "Found it. ▶ Play plays it from its new place."
                        };
                        say(shell, found.into());
                        shell.refresh(Some(id.0 as u64), window, cx);
                    }
                    Err(e) => shell.report(format!("That file could not be used: {e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forget a result that is still opening: its reply is dropped when it
    /// comes, and nothing says it is on its way.
    pub(crate) fn drop_opening(&mut self) {
        self.discover.open_epoch += 1;
        self.discover.choosing = false;
        if self.notice.starts_with("Opening") {
            self.notice = SharedString::default();
        }
        if self.discover.status.starts_with("Opening") {
            self.discover.status = SharedString::default();
        }
    }

    /// Whether a result is on its way to its page.
    pub(crate) fn result_opening(&self) -> bool {
        self.discover.status.starts_with("Opening")
    }

    /// Which result is at `index` now: its card's ID.
    pub(crate) fn result_identity(&self, index: usize) -> Option<u64> {
        if !self.showing_hits() {
            self.suggested.get(index).map(|card| card.id)
        } else {
            self.discover.hits.get(index).map(hit_identity)
        }
    }

    /// Search results, or before a search the profile's suggestions.
    fn results_count(&self) -> usize {
        if !self.showing_hits() {
            self.suggested.len()
        } else {
            self.discover.hits.len()
        }
    }

    /// Open a result's page. With `play`, a movie also plays its best
    /// source.
    pub(crate) fn activate_result(
        &mut self,
        index: usize,
        play: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_result(index, play, false, window, cx);
    }

    /// Open result `index`; with `choosing`, its page then offers its
    /// sources.
    fn open_result(
        &mut self,
        index: usize,
        play: bool,
        choosing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only the latest request opens, and only it may choose a source.
        self.drop_opening();
        self.discover.choosing = choosing;
        self.discover.selected = index;
        if self.showing_hits() {
            self.open_hit(index, play, window, cx);
        } else if let Some(card) = self.suggested.get(index).cloned() {
            match card.open {
                Some(open) => self.open_card(open, play, window, cx),
                None if play => self.play_card(&card, window, cx),
                None => {}
            }
        }
    }

    /// The menu of Discover's result `index`.
    pub(crate) fn result_menu(
        &mut self,
        index: usize,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.discover.selected != index {
            self.drop_opening();
        }
        self.discover.selected = index;
        let Some(id) = self.result_identity(index) else {
            return;
        };
        let (movie, tmdb) = if !self.showing_hits() {
            let open = self.suggested.get(index).and_then(|c| c.open.as_ref());
            (
                open.is_some_and(|o| o.title.kind == TitleKind::Movie),
                open.map(|o| o.title.tmdb_id),
            )
        } else {
            let hit = self.discover.hits.get(index);
            (
                hit.is_some_and(|h| h.kind == torflix_providers::Kind::Movie),
                hit.map(|h| h.id),
            )
        };
        // A film already in the library offers what its Home card does.
        let saved = tmdb
            .filter(|t| movie && *t != 0)
            .and_then(|t| self.saved_movie(t));
        let resumes = saved.as_ref().is_some_and(|w| w.played > 0. && !w.watched);
        let mut items = Vec::new();
        if movie {
            items.push(MenuItem::new(
                if resumes { "Resume" } else { "Play" },
                Some("Enter"),
                Command::PlayResult(index, id),
            ));
            items.push(MenuItem::new(
                "Details",
                Some("T"),
                Command::OpenResult(index, id),
            ));
            items.push(MenuItem::new(
                "Choose a source…",
                None,
                Command::ChooseResultSource(index, id),
            ));
            if let Some(work) = &saved {
                items.extend(
                    crate::ui::menu::card_items(work, false, false, None)
                        .into_iter()
                        .filter(|i| {
                            matches!(i.command, Command::Watched(..) | Command::ClearPosition(_))
                        }),
                );
            }
        } else {
            items.push(MenuItem::new(
                "Open episodes",
                Some("Enter"),
                Command::OpenResult(index, id),
            ));
        }
        if self.showing_hits()
            && let Some(title) = self.hit_title(index)
        {
            items.push(crate::ui::taste::rate_item(
                self.marks.rating(title.key(), None),
                Command::RateResult(index, id),
            ));
        }
        if !self.showing_hits()
            && let Some(card) = self.suggested.get(index)
        {
            if let Some(open) = card.open.as_ref().filter(|o| o.title.tmdb_id != 0) {
                items.push(crate::ui::menu::watchlist_item(
                    card.id,
                    self.watchlist.contains(&open.title.key()),
                ));
                items.push(MenuItem::new(
                    "Add to favorites",
                    Some("F"),
                    Command::Favorite(card.id),
                ));
                items.push(crate::ui::taste::rate_item(
                    self.marks.rating(open.title.key(), None),
                    Command::Rate(card.id),
                ));
            }
            if card.suggestion {
                items.push(MenuItem::new(
                    "Not for me…",
                    Some("X"),
                    Command::Dismiss(card.id),
                ));
            }
        }
        self.open_menu(position, items, window, cx);
    }

    /// The title of a search result.
    pub(crate) fn hit_title(&self, index: usize) -> Option<torflix_store::TitleRef> {
        let hit = self.discover.hits.get(index)?;
        Some(torflix_store::TitleRef {
            kind: match hit.kind {
                torflix_providers::Kind::Movie => TitleKind::Movie,
                torflix_providers::Kind::Series => TitleKind::Series,
            },
            tmdb_id: hit.id,
            name: hit.name.clone(),
            year: hit.year,
            overview: hit.overview.clone(),
            poster: hit.poster.clone(),
            genres: Vec::new(),
        })
    }

    /// The library's card for the film with TMDB ID `tmdb`, if saved.
    fn saved_movie(&self, tmdb: u64) -> Option<crate::ui::library::Work> {
        self.shelves
            .iter()
            .flat_map(|shelf| &shelf.works)
            .find(|w| {
                w.work.is_some()
                    && w.open.as_ref().is_some_and(|o| {
                        o.title.tmdb_id == tmdb
                            && o.title.kind == TitleKind::Movie
                            && o.episode.is_none()
                    })
            })
            .cloned()
    }

    /// The episode before or after the selected one, in viewing order:
    /// seasons in order, specials last.
    fn step_episode(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        let mut order: Vec<usize> = (0..view.catalog.episodes.len()).collect();
        let episodes = &view.catalog.episodes;
        order.sort_by_key(|&i| {
            let e = &episodes[i];
            (e.season == 0, e.season, e.number.is_none(), e.number, i)
        });
        let at = view
            .episode
            .and_then(|current| order.iter().position(|&i| i == current));
        let next = match at {
            Some(at) => at.checked_add_signed(delta).filter(|n| *n < order.len()),
            // Start in the season shown.
            None => order
                .iter()
                .position(|&i| Some(episodes[i].season) == view.season),
        };
        let Some(index) = next.map(|n| order[n]) else {
            return;
        };
        let season = episodes[index].season;
        let row = episodes[..index]
            .iter()
            .filter(|e| e.season == season)
            .count();
        if let Some(view) = self.discover.title.as_mut() {
            view.season = Some(season);
        }
        self.select_episode(index, window, cx);
        self.discover
            .episode_rows
            .reveal(&self.discover.title_scroll, row, window);
    }

    fn step_season(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        let mut seasons: Vec<u32> = view.catalog.episodes.iter().map(|e| e.season).collect();
        seasons.sort_by_key(|s| (*s == 0, *s));
        seasons.dedup();
        let at = seasons.iter().position(|s| Some(*s) == view.season);
        let next = at
            .and_then(|at| at.checked_add_signed(delta))
            .and_then(|n| seasons.get(n).copied());
        if let Some(season) = next {
            self.select_season(season, cx);
        }
    }

    /// L on a title page: like the title, or stop liking it.
    pub(crate) fn toggle_title_favorite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self
            .discover
            .title
            .as_ref()
            .and_then(|v| torflix_store::TitleRef::of_catalog(&v.catalog.title))
        else {
            return;
        };
        let on = !self.favorites.contains(&title.key());
        self.set_favorite(title, on, window, cx);
    }

    /// V on a title page: keep the title for later, or no longer.
    pub(crate) fn toggle_title_watchlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.discover.title.as_ref();
        if let Some(title) =
            view.and_then(|v| torflix_store::TitleRef::of_catalog(&v.catalog.title))
        {
            self.toggle_watchlist(title, window, cx);
        }
    }

    pub(crate) fn query_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.discover.query.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        // Plain Down goes to the results; with a modifier it is the
        // field's (Cmd+Down and Shift+Down move or select to the end).
        if event.keystroke.key == "down"
            && !event.keystroke.modifiers.modified()
            && self.results_count() > 0
        {
            self.discover.focus.focus(window, cx);
            cx.notify();
            return;
        }
        let before = self.discover.query.text.clone();
        match self.discover.query.key(event, cx) {
            FieldOutcome::Submit => {
                self.discover.typed += 1;
                self.search_titles(window, cx)
            }
            FieldOutcome::Cancel => self.go_back(window, cx),
            // Only an edit searches: moving the caret or selecting does not.
            FieldOutcome::Changed if self.discover.query.text != before => {
                self.search_soon(window, cx)
            }
            FieldOutcome::Changed | FieldOutcome::Ignored => {}
        }
        cx.notify();
    }

    /// Search once typing pauses, as a search box does. An emptied query
    /// goes back to the suggestions.
    pub(crate) fn search_soon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discover.typed += 1;
        let typed = self.discover.typed;
        let query = self.discover.query.text.trim().to_owned();
        // Whatever was asked before this edit no longer answers it.
        self.discover.generation += 1;
        self.discover.searching = false;
        if query.chars().count() < 2 {
            // Too little to ask: suggestions again.
            self.discover.hits.clear();
            self.discover.all_hits.clear();
            self.discover.browsing = None;
            self.filter_results();
            self.discover.searched.clear();
            self.discover.status = SharedString::default();
            return;
        }
        if !self.credentials.has(TMDB) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(TYPING_PAUSE).await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.discover.typed == typed && shell.page == Page::Discover {
                    shell.search_titles(window, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn manual_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.discover.manual.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.discover.manual.key(event, cx) {
            FieldOutcome::Submit => self.add_manual(window, cx),
            FieldOutcome::Cancel => self.discover.focus.focus(window, cx),
            FieldOutcome::Changed | FieldOutcome::Ignored => {}
        }
        cx.notify();
    }

    /// The cards Discover lists: search results, or before a search the
    /// profile's suggestions.
    /// Search results are up, rather than suggestions, even if there are
    /// none or the filter keeps none of them.
    pub(crate) fn showing_hits(&self) -> bool {
        !self.discover.all_hits.is_empty()
            || !self.discover.searched.is_empty()
            || self.discover.browsing.is_some()
    }

    /// Show the results and suggestions the filter keeps.
    pub(crate) fn filter_results(&mut self) {
        let kind = self.discover.kind;
        let genre = self.discover.genre.clone();
        self.discover.hits = self
            .discover
            .all_hits
            .iter()
            .filter(|hit| {
                kind.is_none_or(|kind| {
                    matches!(
                        (kind, hit.kind),
                        (TitleKind::Movie, torflix_providers::Kind::Movie)
                            | (TitleKind::Series, torflix_providers::Kind::Series)
                    )
                })
            })
            .cloned()
            .collect();
        self.suggested = self
            .all_suggested
            .iter()
            .filter(|card| {
                let title = card.open.as_ref().map(|o| &o.title);
                kind.is_none_or(|kind| title.is_some_and(|t| t.kind == kind))
                    && genre
                        .as_ref()
                        .is_none_or(|g| title.is_some_and(|t| t.genres.contains(g)))
            })
            .cloned()
            .collect();
    }

    /// The genres offered, always in the same order: the common ones,
    /// then, once More is pressed, the rest of the catalog's. The one
    /// chosen is always among them.
    fn offered_genres(&self) -> Vec<&'static str> {
        const COMMON: [&str; 8] = [
            "Action",
            "Comedy",
            "Drama",
            "Thriller",
            "Science Fiction",
            "Animation",
            "Horror",
            "Documentary",
        ];
        let chosen = self.discover.genre.as_deref();
        torflix_core::settings::GENRES
            .iter()
            .copied()
            .filter(|g| self.discover.more_genres || COMMON.contains(g) || chosen == Some(g))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn result_cards(&self) -> Vec<crate::ui::library::Work> {
        self.result_cards_at(0..self.results_count())
    }

    /// What the results from one place to another show.
    fn result_cards_at(&self, places: std::ops::Range<usize>) -> Vec<crate::ui::library::Work> {
        if !self.showing_hits() {
            return self.suggested[places].to_vec();
        }
        let owned: std::collections::HashSet<(TitleKind, u64)> = self
            .shelves
            .iter()
            .flat_map(|shelf| &shelf.works)
            .filter(|work| work.source.is_some())
            .filter_map(|work| work.open.as_ref())
            .map(|open| (open.title.kind, open.title.tmdb_id))
            .collect();
        self.discover.hits[places]
            .iter()
            .map(|hit| {
                let kind = match hit.kind {
                    torflix_providers::Kind::Movie => TitleKind::Movie,
                    torflix_providers::Kind::Series => TitleKind::Series,
                };
                let mut detail = vec![match kind {
                    TitleKind::Movie => "Movie".to_owned(),
                    TitleKind::Series => "Series".to_owned(),
                }];
                // Same-named results tell apart by year, beside the name.
                let name = match hit.year {
                    Some(year) => format!("{} ({year})", hit.name),
                    None => hit.name.clone(),
                };
                if self.favorites.contains(&(kind, hit.id)) {
                    detail.push("★ Favorite".into());
                }
                if self.watchlist.contains(&(kind, hit.id)) {
                    detail.push("On the watchlist".into());
                }
                let title = torflix_store::TitleRef {
                    kind,
                    tmdb_id: hit.id,
                    name: hit.name.clone(),
                    year: hit.year,
                    overview: hit.overview.clone(),
                    poster: hit.poster.clone(),
                    genres: Vec::new(),
                };
                let id = hit_identity(hit);
                let mine = owned.contains(&(kind, hit.id));
                let mut card = crate::ui::library::Work::opening(
                    id,
                    &name,
                    detail.join(" · "),
                    crate::ui::library::Open {
                        title,
                        catalog: None,
                        episode: None,
                    },
                );
                // Plays from what is here already, with nothing to find.
                if mine {
                    card.badge = Some(crate::ui::library::Badge::new(
                        "In your library",
                        style::Tone::Good,
                    ));
                }
                card
            })
            .collect()
    }

    fn results_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let field = self
            .discover
            .query
            .render(
                "discover-query",
                "Search movies and series",
                "Search movies and series",
                window,
            )
            .on_key_down(cx.listener(Self::query_key))
            .on_click(cx.listener(|this, _, window, cx| {
                this.discover.query.focus.focus(window, cx);
                cx.notify();
            }));
        let connected = self.credentials.has(TMDB);
        let mut search = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().w(px(420.)).max_w_full().child(field))
            .child(
                style::button(
                    "discover-search",
                    if self.discover.searching {
                        "Searching…"
                    } else {
                        "Search"
                    },
                    // One button leads: what is missing, or went wrong,
                    // comes before another search.
                    connected && self.failure.is_none(),
                )
                .aria_label("Search")
                .on_click(cx.listener(|this, _, w, cx| this.search_titles(w, cx))),
            );
        let suggesting = !self.showing_hits();
        let count = self.results_count();
        let focused = self.discover.focus.is_focused(window);
        let scale = window.scale_factor();
        // The cards share the row out between them, so the grid ends where
        // the page does and leaves no gutter at its right.
        let room = f32::from(window.viewport_size().width) - 2. * PAGE_PAD;
        // A short window keeps the first row's names in view: closer
        // parts, and cards no wider than a shelf's by more than a little.
        let short = window.viewport_size().height / window.rem_size() < SHORT_REMS;
        let (_, card_width) = crate::ui::card::fill(room, window.rem_size());
        let card_width = if short {
            card_width.min(crate::ui::card::card_width(window.rem_size()) * 1.15)
        } else {
            card_width
        };
        let (poster_w, poster_h) = crate::ui::card::poster_size(card_width, scale);
        let heading = if suggesting {
            "Suggested for you".to_owned()
        } else if let Some(genre) = &self.discover.browsing {
            let kind = match self.discover.kind {
                Some(TitleKind::Movie) => " movies",
                Some(TitleKind::Series) => " series",
                None => "",
            };
            format!("Popular {genre}{kind} on TMDB")
        } else {
            let searched = match self.discover.searched.as_str() {
                "" => self.discover.query.text.trim(),
                searched => searched,
            };
            match count {
                0 => format!("No results for “{searched}”"),
                // The rest is a press away, so this is no total.
                _ if self.discover.browse.more => format!("Results for “{searched}”"),
                1 => format!("1 result for “{searched}”"),
                n => format!("{n} results for “{searched}”"),
            }
        };
        let selected = self.discover.selected.min(count.saturating_sub(1));
        let mut grid = div()
            .on_children_prepainted({
                let record = self.discover.result_rows.record();
                let columns = self.discover.columns.clone();
                move |bounds: Vec<gpui::Bounds<gpui::Pixels>>, window: &mut Window, cx: &mut App| {
                    // Cards in the first row share its top.
                    let first = bounds.first().map(|b| b.top());
                    let per_row = bounds.iter().take_while(|b| Some(b.top()) == first).count();
                    columns.set(per_row.max(1));
                    record(bounds, window, cx)
                }
            })
            .id("discover-results")
            .role(Role::ListBox)
            .aria_label(SharedString::from(heading.clone()))
            .flex()
            .flex_wrap()
            .gap(px(crate::ui::card::GAP))
            .w_full();
        // The cards far above and below what is in view are not made, unless a
        // screen reader goes through them. Every row is as high as the next,
        // and what is above them is lower than the window.
        let height = crate::ui::card::card_height(card_width, window.rem_size(), false);
        let row = height + px(crate::ui::card::GAP);
        let per_row = (room + crate::ui::card::GAP) / (card_width + crate::ui::card::GAP);
        let per_row = (per_row.floor() as usize).max(1);
        let view = window.viewport_size().height * 1.5;
        let at = -self.discover.results_scroll.offset().y;
        let rows = |y: gpui::Pixels| (y.max(px(0.)) / row) as usize * per_row;
        let near = match window.is_a11y_active() {
            true => 0..count,
            false => rows(at - view).min(count)..(rows(at + view) + per_row).min(count),
        };
        let mut cards = self.result_cards_at(near.clone()).into_iter();
        for i in 0..count {
            let card = match near.contains(&i) {
                true => cards.next(),
                // The keys are on the chosen one.
                false if i == selected => self.result_cards_at(i..i + 1).pop(),
                false => None,
            };
            let Some(card) = card else {
                grid = grid.child(div().w(px(card_width)).h(height));
                continue;
            };
            let poster = self
                .posters
                .get(card.id, card.artwork.as_deref(), poster_w, poster_h, cx);
            grid = grid.child(
                crate::ui::card::PosterCard::new(("result", i), card, poster)
                    .width(card_width)
                    .selected(i == selected, focused)
                    .position(i, count)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.discover.focus.focus(w, cx);
                        this.activate_result(i, false, w, cx)
                    }))
                    .on_menu(
                        cx.listener(move |this, event: &gpui::MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            this.result_menu(i, event.position, w, cx)
                        }),
                    )
                    .extra(style::record(
                        &self.card_bounds,
                        crate::ui::menu::result_key(i),
                    )),
            );
        }
        // Movies or series, beside the search, and before a search a genre
        // under it: chips that narrow what is shown.
        let chip = |id: String, text: String, on: bool| {
            crate::ui::style::tabbable(crate::ui::settings::plain_chip(
                id,
                text,
                Role::RadioButton,
                on,
            ))
        };
        let mut kinds = div()
            .id("discover-kinds")
            .role(Role::Group)
            .aria_label("Show")
            .ml_2()
            .flex()
            .flex_wrap()
            .gap_2();
        for (name, kind) in [
            ("All", None),
            ("Movies", Some(TitleKind::Movie)),
            ("Series", Some(TitleKind::Series)),
        ] {
            kinds = kinds.child(
                chip(
                    format!("filter-{}", name.to_lowercase()),
                    name.into(),
                    self.discover.kind == kind,
                )
                .on_click(cx.listener(move |this, _, w, cx| this.choose_kind(kind, w, cx))),
            );
        }
        search = search.child(kinds);
        let mut filters = None;
        if suggesting || self.discover.browsing.is_some() {
            let mut genres = div()
                .id("discover-filters")
                .role(Role::Group)
                .aria_label("Genre")
                .flex()
                .flex_wrap()
                .gap_2();
            for genre in self.offered_genres() {
                let on = self.discover.genre.as_deref() == Some(genre);
                genres = genres.child(
                    chip(format!("filter-genre-{genre}"), genre.into(), on).on_click(cx.listener(
                        move |this, _, window, cx| {
                            // A second press shows every genre again.
                            this.choose_genre((!on).then(|| genre.to_owned()), window, cx);
                        },
                    )),
                );
            }
            let more = self.discover.more_genres;
            genres = genres.child(
                chip(
                    "filter-genre-more".into(),
                    if more {
                        "Fewer genres ▴"
                    } else {
                        "More genres ▾"
                    }
                    .into(),
                    false,
                )
                .aria_expanded(more)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.discover.more_genres = !this.discover.more_genres;
                    cx.notify();
                })),
            );
            filters = Some(genres);
        }
        let mut parts = vec![search.into_any_element()];
        parts.extend(filters.map(IntoElement::into_any_element));
        let heading = div()
            .id("results-heading")
            .role(Role::Heading)
            .aria_level(2)
            .aria_label(SharedString::from(heading.clone()))
            .when(!short, |heading| heading.pt_2())
            .text_lg()
            .font_weight(FontWeight::SEMIBOLD)
            .child(heading)
            .into_any_element();
        if !connected {
            parts.push(
                div()
                    .id("connect-tmdb")
                    .role(Role::Group)
                    .aria_label("Search needs TMDB")
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .map(|line| match short {
                        true => line.px_3().py_1().text_sm(),
                        false => line.p_4(),
                    })
                    .rounded_lg()
                    .bg(rgb(style::PANEL))
                    .child(div().flex_1().min_w(px(240.)).child(match short {
                        true => "Search and suggestions come from TMDB, with a free token.",
                        false => {
                            "Search and suggestions come from TMDB. Connect it once with a free \
                             token; the library, files and torrents work without it."
                        }
                    }))
                    .child(
                        style::button(
                            "connect-tmdb-button",
                            "Connect TMDB…",
                            self.failure.is_none(),
                        )
                        .when(short, |button| button.py_1())
                        .aria_label("Connect TMDB")
                        .on_click(cx.listener(|this, _, w, cx| this.connect_catalog(w, cx))),
                    )
                    .into_any_element(),
            );
        }
        parts.push(heading);
        // Part of the first page is missing: said where the viewer starts to
        // read, and again under a list that is longer than the window.
        let lacking = self.missing_said();
        let missing = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Status)
                .aria_label(lacking)
                .text_sm()
                .text_color(rgb(style::CAUTION))
                .child(lacking)
        };
        let (told_above, again) = {
            let browse = &self.discover.browse;
            let first = browse.page == 0 && !suggesting && !self.discover.searching;
            (
                first && (browse.failed || (browse.asking && browse.again)),
                browse.asking,
            )
        };
        if told_above {
            parts.push(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(missing("browse-partial"))
                    // Under way where it was pressed.
                    .child(match again {
                        true => style::busy(
                            "browse-again",
                            "Trying again…",
                            "Unavailable while the missing titles are asked for",
                        )
                        .debug_selector(|| "browse-again-busy".into())
                        .text_sm()
                        .py_1(),
                        false => style::tabbable(style::button("browse-again", "Try again", false))
                            .debug_selector(|| "browse-again".into())
                            .aria_label("Try again to load the titles that are missing")
                            .text_sm()
                            .py_1()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.browse_more(window, cx)),
                            ),
                    })
                    .into_any_element(),
            );
        }
        if self.discover.searching {
            // The results before stay until the new ones are in.
            parts.push(
                motion::waiting("searching-ring", "Searching TMDB…", 0xffffff)
                    .id("results-searching")
                    .role(Role::Status)
                    .aria_label("Searching TMDB")
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .into_any_element(),
            );
        } else if connected && count == 0 {
            parts.push(
                div()
                    .id("results-empty")
                    .role(Role::Status)
                    .text_color(rgb(MUTED))
                    .debug_selector(|| "results-empty".into())
                    .child(if suggesting {
                        "Type a title above: results come as you type.".to_owned()
                    } else if let Some(genre) = &self.discover.browsing {
                        let kind = match self.discover.kind {
                            Some(TitleKind::Movie) => "movies",
                            Some(TitleKind::Series) => "series",
                            None => "titles",
                        };
                        match self.discover.browse {
                            Browse { asking: true, .. } => {
                                format!("Looking further for {kind} in {genre}.")
                            }
                            Browse { more: true, .. } => format!(
                                "No {kind} among the most popular {genre} titles so far. Show \
                                 more looks further."
                            ),
                            _ => format!("TMDB lists no popular {kind} in {genre}."),
                        }
                    } else if self.discover.all_hits.is_empty() {
                        "Nothing found. Try the original title or fewer words.".to_owned()
                    } else {
                        // Some were found: the filter hides them.
                        match self.discover.kind {
                            Some(TitleKind::Movie) => "Only series were found. All shows them.",
                            _ => "Only movies were found. All shows them.",
                        }
                        .to_owned()
                    })
                    .into_any_element(),
            );
            if !suggesting {
                parts.push(
                    div()
                        .flex()
                        .child(
                            style::tab_button("results-clear", "Back to suggestions", false)
                                .debug_selector(|| "results-clear".into())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.discover.browsing.is_some() {
                                        this.choose_genre(None, window, cx);
                                    } else {
                                        this.discover.query.text.clear();
                                        this.search_soon(window, cx);
                                    }
                                    this.discover.focus.focus(window, cx);
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                );
            }
        }
        parts.push(grid.into_any_element());
        let kinds = match self.discover.kind {
            Some(TitleKind::Movie) => Some("movies"),
            Some(TitleKind::Series) => Some("series"),
            None => None,
        };
        let paged = match &self.discover.browsing {
            Some(genre) => Some(format!("{genre} {}", kinds.unwrap_or("titles"))),
            None => (!self.discover.searched.is_empty()).then(|| {
                format!(
                    "{} for “{}”",
                    kinds.unwrap_or("results"),
                    self.discover.searched
                )
            }),
        };
        if let Some(titles) = paged {
            let browse = &self.discover.browse;
            let row = div().flex().flex_wrap().items_center().gap_3();
            if browse.asking && told_above && count <= ONE_WINDOW {
                // Its line above says so, in the same view.
            } else if browse.asking {
                parts.push(
                    row.child(
                        style::busy(
                            "browse-more",
                            "Finding more…",
                            "Unavailable while more titles are found",
                        )
                        .debug_selector(|| "browse-more".into()),
                    )
                    .into_any_element(),
                );
            } else if browse.more && !(told_above && count <= ONE_WINDOW) {
                parts.push(
                    row.when(browse.failed, |row| row.child(missing("browse-failed")))
                        .child(
                            style::tabbable(style::button(
                                "browse-more",
                                if browse.failed {
                                    "Try again"
                                } else {
                                    "Show more"
                                },
                                false,
                            ))
                            .debug_selector(|| "browse-more".into())
                            .aria_label(SharedString::from(match browse.failed {
                                true => format!("Try again to show more {titles}"),
                                false => format!("Show more {titles}"),
                            }))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.browse_more(window, cx)),
                            ),
                        )
                        .into_any_element(),
                );
            } else if browse.ended {
                let said = SharedString::from(format!("TMDB has no more {titles}."));
                parts.push(
                    div()
                        .id("browse-ended")
                        .debug_selector(|| "browse-ended".into())
                        .role(Role::Status)
                        .aria_label(said.clone())
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(said)
                        .into_any_element(),
                );
            }
        }
        parts.push(
            note(
                "tmdb-credit",
                "This product uses the TMDB API but is not endorsed or certified by TMDB. \
                 Episode schedules come from TVmaze.",
            )
            .text_xs()
            .into_any_element(),
        );
        parts
    }

    /// The episode Play on a series page starts: the selected one, else
    /// the next to watch, else the first.
    fn episode_to_play(&self) -> Option<usize> {
        let view = self.discover.title.as_ref()?;
        let episodes = &view.catalog.episodes;
        view.episode
            .or_else(|| {
                let (season, number) = view.following.next?;
                episodes
                    .iter()
                    .position(|e| e.season == season && e.number == Some(number))
            })
            .or_else(|| {
                episodes
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.season > 0 && e.number.is_some())
                    .min_by_key(|(_, e)| (e.season, e.number))
                    .map(|(i, _)| i)
            })
    }

    /// Play the movie on its page: from the library, or its best source.
    pub(crate) fn play_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        if view.catalog.title.kind == TitleKind::Series {
            if let Some(index) = self.episode_to_play() {
                self.play_episode(index, window, cx);
            }
            return;
        }
        view.autoplay = true;
        view.trouble = None;
        if view.work.is_some() || view.search.is_none() {
            self.continue_autoplay(window, cx);
        } else {
            self.autoplay_check(window, cx);
        }
        self.hold_from_title(window, cx);
        cx.notify();
    }

    /// Play pressed on the title page, and nothing plays yet: the player's
    /// opening card holds the screen while its source is found, as it does
    /// for Play anywhere else. Escape stops there and stays on this page.
    fn hold_from_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The next episode's Up next card holds the screen already.
        if self.handoff || self.session.is_some() || self.page != Page::Title || !self.starting() {
            return;
        }
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        self.holding = Some(view.catalog.title.name.clone().into());
        self.handoff = true;
        self.hold_here = true;
        self.ask(window, cx);
        self.player_focus.focus(window, cx);
    }

    /// Play an episode: from the library, or its best source.
    pub(crate) fn play_episode(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .discover
            .title
            .as_ref()
            .is_some_and(|v| v.episode == Some(index));
        if !same {
            self.select_episode(index, window, cx);
        }
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        if !view.searchable() {
            self.discover.status = "That episode has no number to search for".into();
            cx.notify();
            return;
        }
        view.autoplay = true;
        view.trouble = None;
        // A new selection asks the library first; the answer continues.
        if same {
            if view.search.is_some() && view.work.is_none() {
                self.autoplay_check(window, cx);
            } else {
                self.continue_autoplay(window, cx);
            }
        }
        self.hold_from_title(window, cx);
        cx.notify();
    }

    /// The title page's Choose a source, from its button or S: a series
    /// chooses for the selected episode, else the one Play would play.
    pub(crate) fn choose_title_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let series = self
            .discover
            .title
            .as_ref()
            .is_some_and(|t| t.catalog.title.kind == TitleKind::Series);
        match (series, self.episode_to_play()) {
            (true, Some(index)) => self.choose_episode_source(index, window, cx),
            _ => self.choose_source(window, cx),
        }
    }

    /// Find sources for an episode and show them, without playing.
    pub(crate) fn choose_episode_source(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.discover.title.as_ref().map(|v| v.episode) != Some(Some(index)) {
            self.select_episode(index, window, cx);
        }
        self.choose_source(window, cx);
    }

    /// Search for sources if not yet searched, show them, and give the
    /// source list the keys.
    pub(crate) fn choose_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let searched = self
            .discover
            .title
            .as_ref()
            .is_some_and(|v| v.search.is_some());
        if !searched {
            self.find_sources(window, cx);
        }
        if let Some(search) = self.discover.title.as_mut().and_then(|t| t.search.as_mut()) {
            search.cursor = Some(search.ranked.first().map_or(FIRST_ROW, |r| r.index));
        }
        self.reveal_sources();
        cx.notify();
    }

    /// Open a Home card's title page to choose one of its sources.
    pub(crate) fn choose_card_source(
        &mut self,
        open: crate::ui::library::Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.discover.choosing = true;
        self.open_card(open, false, window, cx);
    }

    /// Whether the title being looked up is for the player's Sources panel,
    /// over the picture, rather than for its page.
    pub(crate) fn finding_in_player(&self) -> bool {
        self.page == Page::Player
            && self.session.is_some()
            && self.discover.in_player == self.session.as_ref().map(|s| s.card)
    }

    /// Look for other sources of the title playing, in the player's
    /// Sources panel: the picture stays, and one chosen takes over at the
    /// same moment.
    pub(crate) fn find_in_player(
        &mut self,
        open: crate::ui::library::Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self.session.as_ref().map(|s| s.card) else {
            return;
        };
        self.discover.in_player = Some(card);
        self.panel = Some(crate::ui::controls::Panel::Sources);
        self.chrome.panel_on = None;
        // Its page may be open under the player already, sources and all.
        let ready = self.discover.title.as_ref().is_some_and(|view| {
            Some(view.catalog.id) == open.catalog
                && view.selected_episode().map(|e| (e.season, e.number))
                    == open.episode.map(|(season, number)| (season, Some(number)))
        });
        if ready {
            self.choose_source(window, cx);
        } else {
            self.choose_card_source(open, window, cx);
        }
        self.load_sources(window, cx);
        self.activity(window, cx);
    }

    /// The sources found for the title playing, best first, that can play
    /// and are not saved with it already.
    pub(crate) fn found_in_player(&self) -> Vec<usize> {
        if !self.finding_in_player() {
            return Vec::new();
        }
        let Some(search) = self.discover.title.as_ref().and_then(|t| t.search.as_ref()) else {
            return Vec::new();
        };
        let saved = self.session.iter().flat_map(|s| &s.switcher.sources);
        let saved: Vec<&str> = saved.map(|s| s.info_hash.as_str()).collect();
        // The one the keys are on stays listed when better ones come.
        let on = match &self.chrome.panel_on {
            Some(crate::ui::controls::PanelRow::Found(on)) => {
                search.candidates.iter().position(|c| c.same_release(on))
            }
            _ => None,
        };
        let playable = search
            .ranked
            .iter()
            .filter(|r| !matches!(r.tier, Tier::Rejected(_)))
            .filter(|r| {
                let hash = search.candidates[r.index].info_hash.as_deref();
                !hash.is_some_and(|h| saved.iter().any(|s| s.eq_ignore_ascii_case(h)))
            })
            .map(|r| r.index);
        best_and(playable, on)
    }

    /// The sources of the title being opened, best first, that can play.
    pub(crate) fn offered_here(&self) -> Vec<usize> {
        let Some(search) = self.discover.title.as_ref().and_then(|t| t.search.as_ref()) else {
            return Vec::new();
        };
        let playable = search
            .ranked
            .iter()
            .filter(|r| !matches!(r.tier, Tier::Rejected(_)))
            .map(|r| r.index);
        best_and(playable, self.discover.picking)
    }

    /// Whether the opening screen asks which source to play.
    pub(crate) fn asking_source(&self) -> bool {
        self.discover.picking.is_some() && self.finding_next() && !self.starting()
    }

    /// Choose a source without leaving the opening screen: the one being
    /// tried is let go, and what was found is listed there.
    pub(crate) fn pick_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discover.cancel_adding();
        if let Some(view) = self.discover.title.as_mut() {
            view.autoplay = false;
            if let Some(search) = view.search.as_mut() {
                search.status = SharedString::default();
            }
        }
        self.discover.picking = Some(self.offered_here().first().copied().unwrap_or(FIRST_ROW));
        self.chrome.panel_scroll.set_offset(gpui::Point::default());
        self.player_focus.focus(window, cx);
        cx.notify();
    }

    /// Play source `index` from the opening screen, which counts from this
    /// press. One that fails comes back to the list, which says why.
    pub(crate) fn take_here(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.discover.picking = None;
        if !self.transfers_allowed(true, cx) {
            return;
        }
        self.ask(window, cx);
        self.discover.picking = Some(index);
        self.player_focus.focus(window, cx);
        self.add_candidate(index, true, window, cx);
    }

    /// Up, Down and Enter in the opening screen's list of sources.
    pub(crate) fn pick_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let offered = self.offered_here();
        let Some(last) = offered.len().checked_sub(1) else {
            return;
        };
        let at = offered
            .iter()
            .position(|i| Some(*i) == self.discover.picking)
            .unwrap_or(0);
        let to = match key {
            "down" => (at + 1).min(last),
            "up" => at.saturating_sub(1),
            "home" => 0,
            "end" => last,
            "enter" => return self.take_here(offered[at], window, cx),
            _ => return,
        };
        self.discover.picking = Some(offered[to]);
        self.chrome.panel_rows.show(&self.chrome.panel_scroll, to);
        cx.notify();
    }

    /// The opening screen's list of sources, and what it says above them.
    pub(crate) fn pick_view(
        &self,
        keys_here: bool,
        cx: &mut Context<Self>,
    ) -> Option<(String, Option<AnyElement>)> {
        if !self.asking_source() {
            return None;
        }
        let search = self.discover.title.as_ref()?.search.as_ref()?;
        let offered = self.offered_here();
        let said = if !search.status.is_empty() {
            search.status.trim_end_matches('.').to_owned()
        } else if !search.done {
            let answered =
                |(_, state): &&(String, ProviderState)| !matches!(state, ProviderState::Searching);
            format!(
                "Looking for sources · {} of {} answered",
                search.providers.iter().filter(answered).count(),
                search.providers.len()
            )
        } else if offered.is_empty() {
            "No source was found for it".to_owned()
        } else {
            "Choose a source to play. Best first".to_owned()
        };
        if offered.is_empty() {
            return Some((said, None));
        }
        let at = offered
            .iter()
            .position(|i| Some(*i) == self.discover.picking)
            .unwrap_or(0);
        let rows: Vec<_> = offered
            .iter()
            .enumerate()
            .map(|(place, &index)| {
                source_offer(
                    &search.candidates[index],
                    ("handoff-source", index),
                    "Play",
                    keys_here && place == at,
                    false,
                )
                .map(style::tabbable)
                .debug_selector(move || format!("handoff-source-{place}"))
                .on_click(cx.listener(move |this, _, w, cx| this.take_here(index, w, cx)))
            })
            .collect();
        let list = div()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .child(
                div()
                    .on_children_prepainted(self.chrome.panel_rows.record())
                    .id("handoff-pick")
                    .debug_selector(|| "handoff-pick".into())
                    .role(Role::List)
                    .aria_label("Which source?")
                    .w_full()
                    .min_h_0()
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .track_scroll(&self.chrome.panel_scroll)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(rows),
            )
            .child(self.chrome.list_hint(cx));
        Some((said, Some(list.into_any_element())))
    }

    /// Check found source `index` and, once it answers, switch to it.
    pub(crate) fn take_found(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let switching = self
            .session
            .as_ref()
            .is_some_and(|s| s.switcher.pending.is_some());
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        if switching || view.search.as_ref().is_some_and(|s| s.adding.is_some()) {
            return;
        }
        view.autoplay = false;
        self.add_candidate(index, true, window, cx);
    }

    /// What was found for the title playing, for the Sources panel: how
    /// the search goes, the best of it, and the way to all of it. None
    /// until the viewer asked. `first` is the first row's place in the
    /// panel's keys.
    pub(crate) fn found_view(
        &self,
        first: usize,
        cursor: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.finding_in_player() {
            return None;
        }
        let search = self.discover.title.as_ref().and_then(|t| t.search.as_ref());
        let found = self.found_in_player();
        let adding = search.and_then(|s| s.adding.as_ref());
        let looking = search.is_none_or(|s| !s.done);
        let status: SharedString = match (search, looking) {
            (Some(s), _) if adding.is_some() || (s.done && !s.status.is_empty()) => {
                s.status.clone()
            }
            (Some(s), true) => {
                let asked = s.providers.len();
                let waiting = s
                    .providers
                    .iter()
                    .filter(|(_, state)| matches!(state, ProviderState::Searching))
                    .count();
                format!(
                    "Looking for sources · {} of {asked} answered",
                    asked - waiting
                )
                .into()
            }
            (None, _) => "Looking for sources".into(),
            (Some(_), false) if found.is_empty() => {
                match self.opening() || self.session.as_ref().is_some_and(|s| s.stuck()) {
                    true => {
                        "No other source was found. This one goes on by itself if it sends \
                             again."
                    }
                    false => "Nothing else was found. This one plays on.",
                }
                .into()
            }
            (Some(_), false) => "Best first. One you choose takes over at this moment.".into(),
        };
        let busy = adding.is_some()
            || self
                .session
                .as_ref()
                .is_some_and(|s| s.switcher.pending.is_some());
        let mut rows = div()
            .id("found-list")
            .role(Role::List)
            .aria_label("Sources found")
            .flex()
            .flex_col()
            .gap_2();
        if let (
            Some(search),
            Some((
                _,
                _,
                Adding::ChoosingFile {
                    metainfo, videos, ..
                },
                _,
            )),
        ) = (search, adding)
        {
            let _ = search;
            for &index in videos {
                let file = &metainfo.files[index];
                rows = rows.child(
                    chip(
                        format!("found-file-{index}"),
                        format!("{} · {}", file.path, megabytes(file.size)),
                        Role::Button,
                        false,
                    )
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.choose_candidate_file(index, w, cx)),
                    ),
                );
            }
        } else if let Some(search) = search {
            for (place, &index) in found.iter().enumerate() {
                let candidate = &search.candidates[index];
                let taking = adding.is_some_and(|(a, ..)| a.same_release(candidate));
                rows = rows.child(
                    source_offer(
                        candidate,
                        ("found-source", index),
                        "Switch to",
                        cursor == Some(first + place),
                        taking,
                    )
                    .debug_selector(move || format!("found-source-{place}"))
                    .when(busy && !taking, |b| b.opacity(0.55))
                    .when(!busy, |b| {
                        b.on_click(cx.listener(move |this, _, w, cx| this.take_found(index, w, cx)))
                    }),
                );
            }
        }
        let open = self
            .session
            .as_ref()
            .and_then(|s| self.card(s.card))
            .and_then(|card| card.open);
        let nowhere = search.is_some_and(|s| s.providers.is_empty());
        Some(
            div()
                .id("found-sources")
                .debug_selector(|| "found-sources".into())
                .flex()
                .flex_col()
                .gap_2()
                .child(div().h_px().bg(rgb(0x333142)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(looking || adding.is_some(), |line| {
                            line.child(crate::ui::motion::spinner("found-ring", 14., 0xffffff))
                        })
                        .child(
                            div()
                                .id("found-status")
                                .debug_selector(|| "found-status".into())
                                .role(Role::Status)
                                .aria_label(status.clone())
                                .flex_1()
                                .min_w_0()
                                .child(status),
                        ),
                )
                .child(rows)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .when(adding.is_some(), |line| {
                            line.child(
                                style::tab_button("found-stop", "Stop checking", false)
                                    .debug_selector(|| "found-stop".into())
                                    .text_sm()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.discover.cancel_adding();
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(nowhere, |line| {
                            line.child(
                                style::tab_button("found-settings", "Open Sources settings", false)
                                    .text_sm()
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.show_settings_at(
                                            crate::ui::settings::Category::Sources,
                                            w,
                                            cx,
                                        )
                                    })),
                            )
                        })
                        .when_some(open.filter(|_| !nowhere), |line, open| {
                            line.child(
                                style::tab_button("found-page", "All sources on its page", false)
                                    .debug_selector(|| "found-page".into())
                                    .aria_label("All its sources, on its page")
                                    .text_sm()
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.discover.in_player = None;
                                        this.panel = None;
                                        this.choose_card_source(open.clone(), w, cx);
                                    })),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    /// Open result `index` to choose one of its sources.
    pub(crate) fn choose_result_source(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_result(index, false, true, window, cx);
    }

    /// The menu of episode `index`.
    pub(crate) fn episode_menu(
        &mut self,
        index: usize,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.discover.title.as_ref() else {
            return;
        };
        let Some(episode) = view.catalog.episodes.get(index) else {
            return;
        };
        let season = episode.season;
        let watched = episode
            .number
            .is_some_and(|n| view.following.watched.contains(&(season, n)));
        let season_watched = view
            .catalog
            .episodes
            .iter()
            .filter(|e| e.season == season)
            .filter_map(|e| Some((e.season, e.number?)))
            .all(|n| view.following.watched.contains(&n));
        // Only offered when it would mark something.
        let through = episode.number.map(|n| (season, n));
        let through_changes = through.is_some_and(|through| {
            view.catalog
                .episodes
                .iter()
                .filter(|e| e.season > 0)
                .filter_map(|e| Some((e.season, e.number?)))
                .filter(|n| *n <= through)
                .any(|n| !view.following.watched.contains(&n))
        });
        let season_name = if season == 0 {
            "specials".to_owned()
        } else {
            format!("season {season}")
        };
        let mut items = Vec::new();
        // An episode without a number cannot be searched for, so it offers
        // only what applies to it.
        if episode.number.is_some() {
            items.push(MenuItem::new(
                "Play",
                Some("Enter"),
                Command::PlayEpisode(index),
            ));
            items.push(if watched {
                MenuItem::new(
                    "Mark unwatched",
                    Some("M"),
                    Command::EpisodeWatched(index, false),
                )
            } else {
                MenuItem::new(
                    "Mark watched",
                    Some("M"),
                    Command::EpisodeWatched(index, true),
                )
            });
            let number = through.and_then(|number| {
                let title = torflix_store::TitleRef::of_catalog(&view.catalog.title)?;
                self.marks.rating(title.key(), Some(number))
            });
            items.push(MenuItem::new(
                match number {
                    Some(rating) => format!("Rated {rating} of 10…"),
                    None => "Rate this episode…".into(),
                },
                None,
                Command::RateEpisode(index),
            ));
            if season > 0 && through_changes {
                items.push(MenuItem::new(
                    "Mark watched up to here",
                    None,
                    Command::WatchedThrough(index),
                ));
            }
        }
        items.push(MenuItem::new(
            if season_watched {
                format!("Mark {season_name} unwatched")
            } else {
                format!("Mark {season_name} watched")
            },
            None,
            Command::SeasonWatched(season, !season_watched),
        ));
        let now = torflix_store::now_ms();
        if can_download(episode, now)
            && !through.is_some_and(|n| view.following.offline.contains(&n))
        {
            items.push(MenuItem::new(
                "Download for offline",
                None,
                Command::DownloadEpisode(index),
            ));
        }
        // The season the page shows, which is the one of its rows.
        if let Some(offer) = offer(&view.catalog.episodes, &view.following, season, now)
            .filter(|offer| *offer != Offer::Here && view.season == Some(season))
        {
            items.push(MenuItem::new(
                offer.of(season),
                Some("W"),
                Command::DownloadSeason,
            ));
        }
        if episode.number.is_some() {
            items.push(MenuItem::new(
                "Choose a source…",
                Some("S"),
                Command::ChooseSource(index),
            ));
        }
        // Opened from the row's own button by the keys, it gives them back
        // there; otherwise to the list.
        let from = self.discover.more_focus.is_focused(window);
        if !from {
            self.discover.focus.focus(window, cx);
        }
        if let Some(view) = self.discover.title.as_mut()
            && view.episode != Some(index)
        {
            self.select_episode(index, window, cx);
        }
        self.open_menu(position, items, window, cx);
        if let Some(menu) = self.menu.as_mut().filter(|_| from) {
            menu.return_to = Some((self.discover.more_focus.clone(), Page::Title));
        }
    }

    /// What Play is doing on this page, with a way out, or why it did not
    /// start, with what to do next. Said once, where Play was pressed.
    fn play_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.discover.title.as_ref()?;
        let adding_to_play = view
            .search
            .as_ref()
            .and_then(|s| s.adding.as_ref())
            .is_some_and(|(_, play, ..)| *play);
        let name = match (view.catalog.title.kind, view.selected_episode()) {
            (TitleKind::Series, Some(e)) => match e.number {
                Some(n) if e.name.is_empty() => format!("S{} E{n}", e.season),
                Some(n) => format!("S{} E{n} · {}", e.season, e.name),
                None => e.name.clone(),
            },
            _ => view.catalog.title.name.clone(),
        };
        let panel = |id: &'static str, heading: gpui::Div, lines: Vec<SharedString>| {
            let mut words = div()
                .flex_1()
                .min_w(px(240.))
                .flex()
                .flex_col()
                .gap_1()
                .child(heading.font_weight(FontWeight::SEMIBOLD));
            for line in lines {
                words = words.child(
                    div()
                        .debug_selector(move || format!("{id}-words"))
                        .text_sm()
                        .text_color(rgb(0xcfcde6))
                        .child(line),
                );
            }
            div()
                .id(id)
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .px_5()
                .py_4()
                .rounded_lg()
                .border_1()
                .child(words)
        };
        if !view.autoplay && !adding_to_play {
            let why = view.trouble.clone()?;
            // With no provider on, the one way on is Settings' Sources.
            let unsourced = view.search.as_ref().is_some_and(|s| s.providers.is_empty());
            let nothing = view
                .search
                .as_ref()
                .is_some_and(|s| s.done && s.candidates.is_empty());
            let ways = if unsourced {
                div().child(
                    style::button("trouble-settings", "Open Sources settings", true)
                        .text_sm()
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.show_settings_at(crate::ui::settings::Category::Sources, w, cx)
                        })),
                )
            } else {
                div()
                    .child(
                        style::button("trouble-retry", "Try again", true)
                            .debug_selector(|| "trouble-retry".into())
                            .aria_label("Try again: look for sources afresh and play the best")
                            .text_sm()
                            .on_click(cx.listener(|this, _, w, cx| this.retry_play(w, cx))),
                    )
                    // Only where there is one to choose.
                    .when(!nothing, |row| {
                        row.child(
                            style::button("trouble-sources", "Choose a source", false)
                                .text_sm()
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.choose_title_source(w, cx)),
                                ),
                        )
                    })
            };
            return Some(
                motion::appear(
                    "trouble-in",
                    panel(
                        "play-trouble",
                        div().child(format!("{name} did not start")),
                        vec![why.clone()],
                    )
                    .role(Role::Alert)
                    .aria_label(SharedString::from(format!("{name} did not start. {why}")))
                    .bg(rgb(0x29231a))
                    .border_color(rgb(0x6b5630))
                    // The two ways on stay side by side: in a narrow window
                    // they go under the words together, not one of them alone.
                    .child(ways.flex().flex_none().items_center().gap_3()),
                )
                .into_any_element(),
            );
        }
        let mut lines: Vec<SharedString> = Vec::new();
        match &view.search {
            _ if view.autoplay && view.search.is_none() => {
                lines.push("Checking the library".into())
            }
            Some(search) if view.autoplay => {
                // Why it is looking at all, when a saved source gave out.
                if !search.status.is_empty() {
                    lines.push(search.status.clone());
                }
                let asked = search.providers.len();
                let answered = search
                    .providers
                    .iter()
                    .filter(|(_, s)| *s != ProviderState::Searching)
                    .count();
                lines.push(
                    match answered < asked {
                        true => format!(
                            "Finding the best source · {} found so far",
                            search.candidates.len()
                        ),
                        false => format!(
                            "Finding the best source · {} found",
                            search.candidates.len()
                        ),
                    }
                    .into(),
                );
            }
            Some(search) => lines.push(search.status.clone()),
            None => {}
        }
        // What became of the sources tried before this one: the list that
        // shows it row by row is a scroll away.
        if let Some(search) = &view.search {
            let passed = passed_over(&search.candidates);
            if !passed.is_empty() {
                lines.push(format!("Passed over so far: {}", passed.join(", ")).into());
            }
            // While one start is read, the others asked with it are still
            // being checked: a long start is not one source being waited on.
            let reading = search.adding.as_ref().map(|(candidate, ..)| candidate);
            let checking = search
                .picks
                .iter()
                .take(search.asked)
                .filter(|pick| !reading.is_some_and(|r| r.same_release(pick)))
                .filter(|pick| {
                    search
                        .candidates
                        .iter()
                        .any(|c| c.same_release(pick) && c.verified.is_none())
                })
                .count();
            match checking {
                _ if !search.reading => {}
                0 => {}
                1 => lines.push("1 other is still being checked".into()),
                n => lines.push(format!("{n} others are still being checked").into()),
            }
        }
        let said = lines
            .iter()
            .map(|l| l.as_ref())
            .collect::<Vec<_>>()
            .join(". ");
        Some(
            motion::appear(
                "starting-in",
                panel(
                    "starting",
                    motion::waiting("starting-ring", format!("Starting {name}"), 0xffffff),
                    lines,
                )
                .role(Role::Status)
                .aria_label(SharedString::from(format!("Starting {name}. {said}")))
                .bg(rgb(0x2a1d24))
                .border_color(rgb(ACCENT))
                .child(
                    style::button("starting-choose", "Stop · Esc", false)
                        .aria_label("Stop and choose a source")
                        .aria_keyshortcuts("Escape")
                        .text_sm()
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_autoplay_start(cx))),
                ),
            )
            .into_any_element(),
        )
    }

    /// Whether Play is starting something on this page: the banner at its
    /// top says what, so nothing below says it again.
    fn play_starting(&self) -> bool {
        self.discover.title.as_ref().is_some_and(|view| {
            view.autoplay
                || view
                    .search
                    .as_ref()
                    .and_then(|s| s.adding.as_ref())
                    .is_some_and(|(_, play, ..)| *play)
        })
    }

    /// Play did not start on this page: say why once, at its top, where
    /// the ways on are.
    fn play_failed(&mut self, why: impl Into<SharedString>) {
        if let Some(view) = self.discover.title.as_mut() {
            view.autoplay = false;
            view.trouble = Some(why.into());
        }
        self.discover
            .title_scroll
            .set_offset(gpui::Point::default());
    }

    /// Play again after it did not start. Sources are looked up afresh, so
    /// one that has come back since is found.
    pub(crate) fn retry_play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.discover.title.as_mut() else {
            return;
        };
        view.trouble = None;
        if view.work.is_none() {
            view.search = None;
            self.discover.search_generation += 1;
        }
        self.play_title(window, cx);
    }

    fn title_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let region = self.settings.region.clone();
        let banner = self.play_banner(cx);
        let to_play = self.episode_to_play();
        // The poster out of focus, behind the title's own words.
        let backdrop = {
            let view = self.discover.title.as_ref().expect("a title");
            let id = BACKDROP | view.catalog.id as u64;
            let art = view.catalog.title.poster.clone();
            let scale = window.scale_factor();
            let width = (f32::from(window.viewport_size().width) * scale) as u32;
            art.and_then(|art| {
                match self
                    .posters
                    .backdrop(id, Some(&art), width, (360. * scale) as u32, cx)
                {
                    crate::ui::poster::Poster::Ready(image, _) => Some(image),
                    _ => None,
                }
            })
        };
        let tight = window.viewport_size().height / window.rem_size() < SHORT_REMS;
        let follow = self.follow_toggle(cx);
        let next = self.follow_strip(banner.is_some(), cx);
        let view = self.discover.title.as_ref().expect("a title");
        let t = &view.catalog.title;
        let series = t.kind == TitleKind::Series;
        let mut facts: Vec<String> = Vec::new();
        facts.push(match t.kind {
            TitleKind::Movie => "Movie".into(),
            TitleKind::Series => "Series".into(),
        });
        // Its year is in the page's heading.
        if let Some(runtime) = t.runtime {
            facts.push(format!("{runtime} min"));
        }
        if !t.genres.is_empty() {
            facts.push(t.genres.join(", "));
        }
        if let Some(network) = &t.network {
            facts.push(network.clone());
        }
        // A film that is out says so by its year and its release date.
        if !t.status.is_empty() && t.status != "Released" {
            facts.push(t.status.clone());
        }
        // In a short window a series leads to its episodes: a smaller
        // poster, and who made it after them.
        let tight = tight && series;
        let poster = div()
            .flex_none()
            .w(px(if tight { 132. } else { 200. }))
            .h(px(if tight { 198. } else { 300. }))
            .rounded_lg()
            .bg(rgb(SURFACE))
            .overflow_hidden()
            .shadow_lg()
            // An episode's row has the menu of a series.
            .when(!series, |poster| {
                poster
                    .relative()
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(|this, event: &gpui::MouseDownEvent, w, cx| {
                            // The page would take the keys from the menu.
                            cx.stop_propagation();
                            this.film_menu(event.position, w, cx)
                        }),
                    )
                    .child(style::record(&self.card_bounds, crate::ui::menu::FILM_KEY))
            })
            .child(match view.poster.clone() {
                Some(path) => motion::fade(
                    SharedString::from(format!("title-poster-{}", view.catalog.id)),
                    img(path).size_full(),
                )
                .into_any_element(),
                // As its cards show it.
                None => crate::ui::card::placeholder(&t.name.clone().into(), "").into_any_element(),
            });
        // Play and its alternatives, beside the title.
        let mut rewatch = false;
        let play_label = match to_play.and_then(|i| view.catalog.episodes.get(i)) {
            Some(e) if series => match e.number {
                Some(n) => {
                    let number = (e.season, n);
                    let started = !view.following.watched.contains(&number)
                        && view
                            .following
                            .progress
                            .get(&number)
                            .is_some_and(|(position, _)| *position > 0);
                    // One that was watched is watched again: with a series
                    // the viewer is caught up on, that is all Play can do.
                    let seen = view.following.watched.contains(&number);
                    rewatch = seen && !started;
                    format!(
                        "▶  {} S{} E{n}",
                        match (started, seen) {
                            (true, _) => "Resume",
                            (false, true) => "Rewatch",
                            (false, false) => "Play",
                        },
                        e.season
                    )
                }
                None => "▶  Play".to_owned(),
            },
            _ => "▶  Play".to_owned(),
        };
        let busy = view.autoplay || view.search.as_ref().is_some_and(|s| s.adding.is_some());
        let play_description = if series {
            format!(
                "{}: plays from the library or its best source",
                play_label.trim_start_matches("▶  ")
            )
        } else {
            format!("Play “{}”: from the library, or its best source", t.name)
        };
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(if busy {
                // While Play starts an episode the button names that one,
                // not the one it would offer next.
                let starting = match view.selected_episode().filter(|_| series) {
                    Some(e) => match e.number {
                        Some(n) => format!("Starting S{} E{n}…", e.season),
                        None => "Starting…".to_owned(),
                    },
                    None => "Starting…".to_owned(),
                };
                const WHY: &str = "Unavailable while a source is starting";
                match self.play_starting() {
                    true => style::busy("title-play", &starting, WHY),
                    false => style::unavailable("title-play", &play_label, WHY),
                }
                .px_5()
                .py(px(10.))
            } else {
                // Nothing new to watch: watching again is on offer, and is
                // not what the page leads with.
                // After a failure the banner's Try again leads: it is the
                // same step, and a page has one button that does.
                style::button(
                    "title-play",
                    &play_label,
                    !rewatch && view.trouble.is_none(),
                )
                .aria_label(SharedString::from(play_description))
                .aria_keyshortcuts("Enter")
                .px_5()
                .py(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(|this, _, w, cx| this.play_title(w, cx)))
            })
            .when(view.missing_file, |actions| {
                actions.child(
                    style::button("title-locate", "Locate the file…", true)
                        .aria_label("Locate the file: choose where it is now")
                        .on_click(cx.listener(|this, _, w, cx| this.locate_file(w, cx))),
                )
            })
            .children(self.trailer_button(cx))
            .children(follow);
        if let Some(title) = torflix_store::TitleRef::of_catalog(t) {
            let liked = self.favorites.contains(&title.key());
            let later = self.watchlist.contains(&title.key());
            actions = actions.child(
                style::toggle(
                    "watchlist",
                    "Watchlist",
                    if later {
                        crate::ui::icons::Icon::Check
                    } else {
                        crate::ui::icons::Icon::Plus
                    },
                    "Watchlist",
                    later,
                )
                .aria_keyshortcuts("V")
                .on_click(cx.listener(|this, _, w, cx| this.toggle_title_watchlist(w, cx))),
            );
            actions = actions.child(
                style::toggle(
                    "favorite",
                    "Favorite",
                    if liked {
                        crate::ui::icons::Icon::Starred
                    } else {
                        crate::ui::icons::Icon::Star
                    },
                    "Favorite",
                    liked,
                )
                .aria_keyshortcuts("L")
                .on_click(cx.listener(|this, _, w, cx| this.toggle_title_favorite(w, cx))),
            );
            let rating = self.marks.rating(title.key(), None);
            let shown = match rating {
                Some(rating) => format!("{rating} of 10"),
                None if self.marks.stopped.contains(&title.key()) => "Stopped".into(),
                None if self.marks.seen.contains(&title.key()) => "Seen".into(),
                None => "Rate".into(),
            };
            let name = match rating {
                Some(rating) => format!("Your rating: {rating} of 10. Change it"),
                None if shown == "Rate" => "Rate it, or say you have seen or stopped it".into(),
                None => format!("{shown}. Rate it or change that"),
            };
            let bounds = self.card_bounds.clone();
            actions = actions.child(
                style::toggle(
                    "rate",
                    &name,
                    crate::ui::icons::Icon::Rating,
                    &shown,
                    shown != "Rate",
                )
                .role(Role::Button)
                .aria_keyshortcuts("Y")
                .child(
                    // Where its menu opens.
                    gpui::canvas(
                        move |laid, _, _| {
                            bounds.borrow_mut().insert(crate::ui::taste::RATE_KEY, laid);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .on_click(cx.listener(|this, _, w, cx| this.rate_selected(w, cx))),
            );
        }
        actions = actions.children(self.film_button(cx));
        // Offered once: while the banner above says Play did not start,
        // it is the banner's own next step. S chooses a source either way.
        let troubled = view.trouble.is_some() && !self.play_starting();
        if !troubled {
            actions = actions.child(
                style::quiet("title-sources", "Choose a source")
                    .debug_selector(|| "title-sources".into())
                    .aria_keyshortcuts("S")
                    .on_click(cx.listener(|this, _, w, cx| this.choose_title_source(w, cx))),
            );
        }
        // Caught up: that is said first, above what can still be done.
        let (lead, after) = match rewatch {
            true => (next, None),
            false => (None, next),
        };
        // The catalog's own text has stray double spaces.
        let overview = t.overview.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut about = div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_w(px(260.))
            .max_w(px(860.))
            .child(
                div()
                    .id("title-facts")
                    .role(Role::Paragraph)
                    .aria_label(SharedString::from(facts.join(" · ")))
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(facts.join("  ·  ")),
            )
            .children(lead)
            .child(actions)
            .children(after)
            .when_some(view.why.clone(), |about, why| {
                about.child(
                    div()
                        .id("title-why")
                        .debug_selector(|| "title-why".into())
                        .role(Role::Paragraph)
                        .aria_label(why.clone())
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(why),
                )
            })
            .child(
                div()
                    .id("title-overview")
                    .role(Role::Paragraph)
                    .aria_label(SharedString::from(overview.clone()))
                    .when(!tight, |words| words.mt_1().line_height(gpui::rems(1.6)))
                    .when(tight, |words| {
                        words.text_sm().line_height(gpui::rems(1.35)).line_clamp(4)
                    })
                    .text_color(rgb(0xe6e5f5))
                    .child(if overview.is_empty() {
                        "No synopsis.".to_owned()
                    } else {
                        overview.clone()
                    }),
            );
        let mut credits = div().flex().flex_col().gap_3();
        // Cut short above, it is whole here.
        if tight && overview.chars().count() > 300 {
            credits = credits.child(div().text_sm().child(overview.clone()));
        }
        let releases = t.releases_in(region.as_deref());
        if let Some(line) = release_said(&releases, region.as_deref(), today(now_ms())) {
            credits = credits.child(
                div()
                    .id("title-releases")
                    .role(Role::Paragraph)
                    .aria_label(SharedString::from(line.clone()))
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(line),
            );
        }
        let cast: Vec<String> = t
            .credits
            .iter()
            .filter(|c| c.cast)
            .take(6)
            .map(|c| c.name.clone())
            .collect();
        let crew: Vec<String> = t
            .credits
            .iter()
            .filter(|c| !c.cast)
            .take(3)
            .map(|c| format!("{} ({})", c.name, c.role))
            .collect();
        // Who made it and who is in it: a label, then the names.
        let credit = |label: &'static str, names: String| {
            div()
                .flex()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .flex_none()
                        // In rems, so larger text keeps it on one line.
                        .w(gpui::rems(2.75))
                        .text_color(rgb(style::FAINT))
                        .child(label),
                )
                .child(div().flex_1().min_w_0().text_color(rgb(MUTED)).child(names))
        };
        if !crew.is_empty() {
            credits = credits.child(credit("By", crew.join(", ")));
        }
        if !cast.is_empty() {
            credits = credits.child(credit("With", cast.join(", ")));
        }
        let after_all = match tight {
            true => Some(section("About").child(credits)),
            false => {
                about = about.child(credits);
                None
            }
        };
        let backdrop_id = SharedString::from(format!("title-backdrop-{}", view.catalog.id));
        let top = div()
            .relative()
            .rounded_xl()
            .overflow_hidden()
            .bg(rgb(style::PANEL))
            .when_some(backdrop, |top, image| {
                let over = || div().absolute().top_0().left_0().size_full().rounded_xl();
                // It arrives after the words, so it comes up behind them.
                top.child(motion::fade(
                    backdrop_id,
                    over()
                        .debug_selector(|| "title-backdrop".into())
                        .child(
                            img(image)
                                .size_full()
                                .rounded_xl()
                                .object_fit(gpui::ObjectFit::Cover),
                        )
                        // The page's colour over the art, so the words read.
                        .child(over().bg(gpui::linear_gradient(
                            90.,
                            gpui::linear_color_stop(gpui::rgba(0x100f1ce6), 0.),
                            gpui::linear_color_stop(gpui::rgba(0x100f1cb3), 1.),
                        ))),
                ))
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_wrap()
                    .map(|top| match tight {
                        true => top.gap_5().p_4(),
                        false => top.gap_6().p_6(),
                    })
                    .child(poster)
                    .child(about),
            );
        // One child of the page whatever it holds, so the sections after it
        // keep their places.
        let lead = div().flex().flex_col().gap_5().children(banner).child(top);
        let mut parts = vec![lead.into_any_element()];
        if series {
            parts.push(self.episodes_view(window, cx).into_any_element());
        }
        parts.push(self.sources_view(window, cx).into_any_element());
        // Last, so the sections above keep their places.
        parts.extend(after_all.map(IntoElement::into_any_element));
        parts.extend(self.related_view(window, cx));
        parts
    }

    /// The series and season shown, by TMDB ID, when its notes can be read.
    fn notes_key(&self) -> Option<(u64, u32)> {
        let view = self.discover.title.as_ref()?;
        let tmdb = torflix_store::TitleRef::of_catalog(&view.catalog.title)?.tmdb_id;
        Some((tmdb, view.season?))
    }

    /// Read what the shown season's episodes are about, once a session.
    fn want_notes(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.notes_key() else {
            return;
        };
        if !self.credentials.has(TMDB) || !self.discover.notes_asked.insert(key) {
            return;
        }
        // Once the page is drawn: the store may take a while to answer.
        cx.spawn(async move |this, cx| {
            let asking = this.update(cx, |shell, cx| {
                let Some(token) = shell.credentials.get(TMDB) else {
                    // The store may answer the next time.
                    shell.discover.notes_asked.remove(&key);
                    return None;
                };
                let (http, read) = (shell.http.clone(), shell.season_notes);
                Some(cx.background_spawn(async move { read(&http, &token, key.0, key.1) }))
            });
            let Ok(Some(asking)) = asking else {
                return;
            };
            let found = asking.await;
            let _ = this.update(cx, |shell, cx| match found {
                Ok(notes) => {
                    shell.discover.notes.insert(key, notes);
                    cx.notify();
                }
                Err(e) => log::info!("No episode notes for season {}: {e:#}", key.1),
            });
        })
        .detach();
    }

    fn episodes_view(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.want_notes(cx);
        let notes = self
            .notes_key()
            .and_then(|key| self.discover.notes.get(&key))
            .map_or(&[][..], Vec::as_slice);
        let rows = self.discover.episode_rows.record();
        let hold = self.discover.title_hold.clone();
        let laid = self.card_bounds.clone();
        let view = self.discover.title.as_ref().expect("a title");
        // The keys are on the episodes unless the source list has them.
        let focused = self.discover.focus.is_focused(_window)
            && !self.asking_file()
            && view.search.as_ref().is_none_or(|s| s.cursor.is_none());
        let mut seasons: Vec<u32> = view.catalog.episodes.iter().map(|e| e.season).collect();
        seasons.sort_by_key(|s| (*s == 0, *s));
        seasons.dedup();
        // Where they would wrap, the word is said once and the numbers stay
        // on one line, so the episodes begin as high as they can.
        let room = f32::from(_window.viewport_size().width) - 2. * PAGE_PAD;
        let rem = f32::from(_window.rem_size());
        // Beside them is what downloads the season.
        let brief = seasons.len() as f32 * 5.75 * rem + 2.5 * rem + DOWNLOAD_REMS * rem > room;
        let mut chips = choices();
        if brief {
            chips = chips
                .items_center()
                .child(div().text_sm().text_color(rgb(MUTED)).child("Season"));
        }
        for season in seasons {
            let text = match season {
                0 => "Specials".to_owned(),
                _ if brief => season.to_string(),
                _ => format!("Season {season}"),
            };
            chips = chips.child(
                chip(
                    format!("season-{season}"),
                    text,
                    Role::RadioButton,
                    view.season == Some(season),
                )
                .when(brief && season != 0, |chip| {
                    chip.aria_label(SharedString::from(format!("Season {season}")))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.select_season(season, cx))),
            );
        }
        let mut list = div()
            .on_children_prepainted(rows)
            .id("episodes")
            .role(Role::List)
            .aria_label("Episodes. Click one to play it; its ⋯ has more.")
            .flex()
            .flex_col()
            .gap_1();
        let now = now_ms();
        let play_starting = self.play_starting();
        // Of the rows only the chosen one is a stop for Tab.
        let far = hold.far(&self.discover.title_scroll, !_window.is_a11y_active());
        let usual = _window.rem_size() * 4.;
        let title = view.catalog.id;
        let shown = view.catalog.episodes.iter().enumerate();
        let shown = shown.filter(|(_, e)| Some(e.season) == view.season);
        for (at, (i, e)) in shown.enumerate() {
            let which = match e.number {
                Some(n) => format!("episode-{title}-{}-{n}", e.season),
                None => format!("episode-{title}-{i}"),
            };
            if view.episode != Some(i)
                && let Some(height) = far.gap(&which, at, usual)
            {
                list = list.child(hold.gap(which, height));
                continue;
            }
            let number = e.number.map(|n| (e.season, n));
            let seen = number.is_some_and(|n| view.following.watched.contains(&n));
            let next = number.is_some() && view.following.next == number;
            // The one Play is starting says that, whatever was known of it
            // before: the banner above and its row tell one story.
            let starting = play_starting && view.episode == Some(i);
            // And the one Play did not start says that too, while the
            // banner above says why: not what the background makes of it.
            let failed = !starting && view.trouble.is_some() && view.episode == Some(i);
            let status = match (starting, failed) {
                (true, _) => Some("Starting…".to_owned()),
                (_, true) => Some("Did not start".to_owned()),
                _ => number.and_then(|n| view.following.status(n)),
            };
            let name = if e.name.is_empty() {
                "Untitled".to_owned()
            } else {
                e.name.clone()
            };
            let when = episode_day(e.date.as_deref(), e.stamp_ms, now);
            // What it is about and how long it runs, where TMDB says.
            let note = e
                .number
                .and_then(|n| notes.iter().find(|x| x.season == e.season && x.number == n));
            let runtime = note.and_then(|x| x.runtime).map(|m| format!("{m} min"));
            let overview = note.map(|x| x.overview.clone()).filter(|o| !o.is_empty());
            // The row's line says another listing's date only when it is
            // far from the page's own; its label says it either way.
            let mut detail = vec![when];
            detail.extend(runtime.clone());
            let rated = e.number.and_then(|n| {
                let title = torflix_store::TitleRef::of_catalog(&view.catalog.title)?;
                self.marks.rating(title.key(), Some((e.season, n)))
            });
            detail.extend(rated.map(|rating| format!("You rated it {rating} of 10")));
            let mut said = detail.clone();
            if let Some(conflict) = &e.conflict {
                let other = other_dates(conflict, today(now));
                said.push(other.clone());
                if dates_far_apart(conflict, e.date.as_deref()) {
                    detail.push(other);
                }
            }
            let code = match e.number {
                Some(n) => format!("E{n}"),
                None => "Special".into(),
            };
            let code_said = code.clone();
            let label = format!(
                "{code} · {name} · {}{}{}",
                said.join(" · "),
                status
                    .as_ref()
                    .map(|s| format!(" · {s}"))
                    .unwrap_or_default(),
                overview
                    .as_ref()
                    .map(|o| format!(". {o}"))
                    .unwrap_or_default()
            );
            let selected = view.episode == Some(i);
            let group = SharedString::from(format!("episode-{i}"));
            let row = div()
                .id(("episode", i))
                .role(Role::Button)
                .aria_label(SharedString::from(label))
                .aria_selected(selected)
                .when(selected && focused, |row| row.aria_active_descendant())
                .group(group.clone())
                .relative()
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .bg(rgb(if selected { 0x2f2d4a } else { style::ROW }))
                .border_1()
                .border_color(rgb(match (selected, focused) {
                    (true, true) => style::FOCUS,
                    (true, false) => 0x8a88a6,
                    _ => style::ROW,
                }))
                .hover(|s| s.bg(rgb(style::ROW_HOVER)))
                .active(|s| s.bg(rgb(style::PRESSED)))
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.discover.focus.focus(w, cx);
                    this.play_episode(i, w, cx)
                }))
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        this.episode_menu(i, event.position, w, cx)
                    }),
                )
                .child(
                    // Play, as on every list of episodes.
                    div()
                        .flex_none()
                        .size(px(30.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .pl(px(2.))
                        .text_xs()
                        .bg(rgb(if next { ACCENT } else { style::TRACK }))
                        .text_color(rgb(if next { 0x1a1a22 } else { 0xcfcde6 }))
                        .group_hover(group.clone(), |s| {
                            s.bg(rgb(ACCENT)).text_color(rgb(0x1a1a22))
                        })
                        .child("▶"),
                )
                .child(
                    div()
                        .w(px(34.))
                        .flex_none()
                        .text_sm()
                        .text_color(rgb(if seen { 0x6d6b85 } else { MUTED }))
                        .child(code),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        // The whole name: it wraps at a large text size.
                        .child(
                            div()
                                .text_color(rgb(if seen { 0x9a98b4 } else { 0xf6f5ff }))
                                .when(next, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(name),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x8a88a6))
                                .truncate()
                                .child(detail.join(" · ")),
                        )
                        // The chosen one says it all; the rest two lines.
                        .when_some(overview, |words, overview| {
                            words.child(
                                div()
                                    .mt_1()
                                    .text_xs()
                                    .text_color(rgb(0xb4b2cc))
                                    .when(!selected, |d| d.line_clamp(2))
                                    .child(overview),
                            )
                        }),
                )
                .children(status.map(|status| {
                    // The followed next episode in the colour its state
                    // has everywhere else.
                    let said = number.and_then(|n| view.following.tone(n));
                    let tone = match said {
                        _ if starting => style::Tone::Accent,
                        _ if failed => style::Tone::Caution,
                        _ if seen => style::Tone::Good,
                        Some(tone) => tone,
                        None if next => style::Tone::Accent,
                        None => style::Tone::Quiet,
                    };
                    style::pill(
                        if seen && !starting {
                            "✓ Watched".to_owned()
                        } else {
                            status
                        },
                        tone,
                    )
                }))
                .child(
                    // What else can be done with it: the menu a right
                    // click opens too.
                    div()
                        .id(("episode-more", i))
                        .debug_selector(move || format!("episode-more-{i}"))
                        // One Tab stop for the list, as the list itself
                        // is: the chosen episode's.
                        .when(selected, |more| {
                            more.track_focus(&self.discover.more_focus)
                                .tab_index(0)
                                .focus_visible(|s| s.border_color(rgb(style::FOCUS)))
                        })
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!(
                            "More for {code_said}: mark it watched or choose its source"
                        )))
                        .flex_none()
                        .size(px(30.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.bg(rgb(style::HOVER)).text_color(rgb(0xf4f3ff)))
                        // The row under it plays: not from here.
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, event: &gpui::ClickEvent, w, cx| {
                            cx.stop_propagation();
                            this.episode_menu(i, event.position(), w, cx)
                        }))
                        .child("⋯"),
                )
                .child(style::record(&laid, crate::ui::menu::episode_key(i)));
            list = list.child(hold.part(which, row));
        }
        // The rows play on a click, as their play marks say, and each has
        // its menu: nothing is left to explain.
        let left = view.following.left.map(|left| {
            let left = SharedString::from(left.label());
            div()
                .id("episodes-left")
                .debug_selector(|| "episodes-left".into())
                .role(Role::Paragraph)
                .aria_label(left.clone())
                .text_sm()
                .text_color(rgb(MUTED))
                .child(left)
                .into_any_element()
        });
        section_beside("Episodes", left)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(chips.flex_1().min_w_0())
                    .children(self.season_button(cx)),
            )
            .child(list)
    }

    fn sources_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = self.discover.title.as_ref().expect("a title");
        let in_library = view.work.as_ref().map(|w| w.title.clone());
        let find_button = style::button("find-sources", "Refresh", false)
            .aria_keyshortcuts("F")
            .text_sm()
            .on_click(cx.listener(|this, _, w, cx| this.find_sources(w, cx)));
        // Not while Play is trying sources: it may be starting another.
        let trying = view
            .search
            .as_ref()
            .and_then(|s| s.adding.as_ref())
            .is_some_and(|(_, play, ..)| *play);
        // With a saved source, Play is the page's own button and uses that
        // source. The list's button starts the starred one instead, and
        // says so; it does not lead a page that already has its Play. Nor
        // does it after a failure, where Try again leads.
        let leads = in_library.is_none() && view.trouble.is_none();
        let starred = view
            .search
            .as_ref()
            .is_some_and(|s| automatic(&s.ranked).is_some());
        let saved_note = in_library.filter(|_| !trying && starred).map(|title| {
            div().text_sm().text_color(rgb(MUTED)).child(format!(
                "“{title}” is in your library, and Play uses its saved source. Play best match \
                 starts the starred source instead."
            ))
        });
        let starting = trying || view.autoplay;
        // Until sources are asked for, the page has one way to them: Choose
        // a source, beside Play.
        let Some(search) = view.search.as_ref() else {
            return div().id("sources-unasked");
        };
        // Which episode they are for: its row may be scrolled out of sight.
        let which = view
            .episode
            .and_then(|i| view.catalog.episodes.get(i))
            .map(|e| match (e.number, e.name.is_empty()) {
                (Some(n), true) => format!("S{} E{n}", e.season),
                (Some(n), false) => format!("S{} E{n} · {}", e.season, e.name),
                (None, _) => e.name.clone(),
            });
        let mut group = section("Sources").when_some(which.clone(), |group, which| {
            group.child(
                div()
                    .debug_selector(|| "sources-for".into())
                    .text_color(rgb(MUTED))
                    .child(format!("For {which}")),
            )
        });
        // One line for the whole search. Each indexer's own line is there
        // on request: which one is slow or failing is not the viewer's job.
        let waiting = search
            .providers
            .iter()
            .filter(|(_, s)| *s == ProviderState::Searching)
            .count();
        let count =
            |of: fn(&ProviderState) -> bool| search.providers.iter().filter(|(_, s)| of(s)).count();
        let troubled = count(|s| matches!(s, ProviderState::Failed(_)));
        let skipped = count(|s| matches!(s, ProviderState::Skipped(_)));
        let summary = {
            let mut parts = vec![match (search.candidates.len(), waiting) {
                (0, 1..) => "Searching…".to_owned(),
                (0, 0) => "No sources found".to_owned(),
                (1, _) => "1 source found".to_owned(),
                (n, _) => format!("{n} sources found"),
            }];
            // Which site is slow or failing is a click away, not the
            // viewer's job: the line only says when the list may still grow
            // or is missing a part.
            if waiting > 0 && !search.candidates.is_empty() {
                parts.push("still searching".to_owned());
            }
            match troubled {
                0 => {}
                1 => parts.push("1 site did not answer".to_owned()),
                n => parts.push(format!("{n} sites did not answer")),
            }
            match skipped {
                0 => {}
                1 => parts.push("1 site was not asked".to_owned()),
                n => parts.push(format!("{n} sites were not asked")),
            }
            parts.join(" · ")
        };
        let unfolded = search.show_providers;
        let mut providers = div().flex().flex_col().gap_1().text_sm().child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("providers-summary")
                        .role(Role::Status)
                        .aria_label(SharedString::from(summary.clone()))
                        .text_color(rgb(MUTED))
                        .child(if waiting > 0 {
                            motion::waiting("providers-ring", summary, 0xffffff).gap_2()
                        } else {
                            div().child(summary)
                        }),
                )
                .child(
                    style::quiet(
                        "providers-details",
                        if unfolded { "Hide sites" } else { "Show sites" },
                    )
                    .debug_selector(|| "providers-details".into())
                    .aria_expanded(unfolded)
                    .text_xs()
                    .py_1()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) =
                            this.discover.title.as_mut().and_then(|t| t.search.as_mut())
                        {
                            s.show_providers = !s.show_providers;
                        }
                        cx.notify();
                    })),
                )
                .child(
                    // Two rows that read alike are told apart by their
                    // releases' names, which stay out of the way otherwise.
                    style::quiet(
                        "release-names",
                        if search.show_names {
                            "Hide details"
                        } else {
                            "Show details"
                        },
                    )
                    .debug_selector(|| "release-names".into())
                    .aria_expanded(search.show_names)
                    .text_xs()
                    .py_1()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) =
                            this.discover.title.as_mut().and_then(|t| t.search.as_mut())
                        {
                            s.show_names = !s.show_names;
                        }
                        cx.notify();
                    })),
                ),
        );
        let answered: Vec<String> = search
            .providers
            .iter()
            .filter_map(|(name, state)| match state {
                ProviderState::Found { count, .. } => {
                    Some(format!("{} {count}", provider_name(name)))
                }
                _ => None,
            })
            .collect();
        if unfolded && !answered.is_empty() {
            let line = format!("Found: {}", answered.join(" · "));
            providers = providers.child(
                div()
                    .id("providers-found")
                    .role(Role::Status)
                    .aria_label(SharedString::from(line.clone()))
                    // Every indexer's count, however many and however long.
                    .text_color(rgb(MUTED))
                    .child(line),
            );
        }
        for (name, state) in &search.providers {
            if !unfolded || matches!(state, ProviderState::Found { .. }) {
                continue;
            }
            let text = match state {
                ProviderState::Searching => "Searching…".to_owned(),
                ProviderState::Found { count, seconds } if *seconds < 0.05 => {
                    format!("{count} found at once")
                }
                ProviderState::Found { count, seconds } => {
                    format!("{count} found in {seconds:.1} s")
                }
                ProviderState::Failed(why) => format!("Failed: {why}"),
                ProviderState::Skipped(why) => format!("Skipped: {why}"),
            };
            let line = format!("{}: {text}", provider_name(name));
            providers = providers.child(
                div()
                    .id(SharedString::from(format!("provider-{name}")))
                    .role(Role::Status)
                    .aria_label(SharedString::from(line.clone()))
                    .text_color(rgb(match state {
                        ProviderState::Failed(_) | ProviderState::Skipped(_) => style::CAUTION,
                        _ => MUTED,
                    }))
                    .child(line),
            );
        }
        let has_best = automatic(&search.ranked).is_some();
        let focused_page = self.discover.focus.is_focused(window);
        let busy = search.adding.is_some();
        let bannered = view.autoplay || search.adding.as_ref().is_some_and(|(_, play, ..)| *play);
        group = group
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(if busy || !has_best {
                        style::unavailable(
                            "play-best",
                            "▶  Play best match",
                            if busy {
                                "Unavailable while a source is being checked"
                            } else if search.ranked.is_empty() {
                                "Unavailable: no sources yet"
                            } else {
                                "Unavailable: no source is a confident match, so choose one below"
                            },
                        )
                        .aria_keyshortcuts("B")
                    } else {
                        button_style(leads)
                            .id("play-best")
                            .debug_selector(|| "play-best".into())
                            .role(Role::Button)
                            .aria_label(SharedString::from(match &which {
                                Some(which) => format!("Play the best source of {which}"),
                                None => "Play the best source".to_owned(),
                            }))
                            .aria_keyshortcuts("B")
                            .on_click(cx.listener(|this, _, w, cx| this.play_best(w, cx)))
                            .child("▶  Play best match")
                    })
                    // While Play starts, the banner at the top of the page
                    // has Stop: it is offered once.
                    .when(busy && !bannered, |row| {
                        row.child(
                            button_style(false)
                                .id("cancel-adding")
                                .role(Role::Button)
                                .aria_label("Stop adding this source")
                                .aria_keyshortcuts("Escape")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.discover.cancel_adding();
                                    if let Some(s) =
                                        this.discover.title.as_mut().and_then(|t| t.search.as_mut())
                                    {
                                        s.status = "Stopped".into();
                                    }
                                    cx.notify();
                                }))
                                .child("Stop · Esc"),
                        )
                    })
                    .child(find_button),
            )
            .children(saved_note)
            .child(providers)
            // No empty line when there is nothing to say, and no second
            // telling of a start: the banner at the top of the page has it.
            .when(!search.status.is_empty() && !starting, |group| {
                group.child(
                    div()
                        .id("sources-status")
                        .debug_selector(|| "sources-status".into())
                        .role(Role::Status)
                        .aria_label(search.status.clone())
                        .text_sm()
                        .text_color(rgb(0xff956b))
                        .child(search.status.clone()),
                )
            })
            // An empty list says so where the rows would be, with both ways
            // on. A Play that stopped for want of sites has the way to
            // Settings in its banner.
            .when(
                search.done && search.candidates.is_empty() && !starting,
                |group| {
                    let unsourced = search.providers.is_empty();
                    let said = if unsourced {
                        "Torflix has no site to search yet. Add one in Settings, or paste a \
                         link you have."
                    } else if troubled + skipped == search.providers.len() {
                        "None of your sites answered. Refresh in a moment, or paste a link you \
                         have."
                    } else {
                        "None of the sites that answered lists it. New releases can take a day \
                         to show up. A link you have works too."
                    };
                    group.child(
                        div()
                            .id("sources-empty")
                            .debug_selector(|| "sources-empty".into())
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .rounded_lg()
                            .bg(rgb(style::ROW))
                            .child(note("sources-empty-why", said))
                            .child(
                                choices()
                                    .child(
                                        style::button("sources-add-link", "Add a link", false)
                                            .debug_selector(|| "sources-add-link".into())
                                            .text_sm()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.discover.manual.focus.focus(window, cx);
                                                this.discover.title_scroll.scroll_to_bottom();
                                                cx.notify();
                                            })),
                                    )
                                    .when(!unsourced || view.trouble.is_none(), |row| {
                                        row.child(
                                            style::button(
                                                "sources-settings",
                                                "Open Sources settings",
                                                unsourced && view.trouble.is_none(),
                                            )
                                            .text_sm()
                                            .on_click(
                                                cx.listener(|this, _, w, cx| {
                                                    this.show_settings_at(
                                                        crate::ui::settings::Category::Sources,
                                                        w,
                                                        cx,
                                                    )
                                                }),
                                            ),
                                        )
                                    }),
                            ),
                    )
                },
            );
        if let Some((
            _,
            _,
            Adding::ChoosingFile {
                metainfo,
                videos,
                at,
            },
            _,
        )) = &search.adding
        {
            let mut files = choices().flex_col().items_start().child(note(
                "candidate-file-keys",
                "↑ ↓ to move · Enter to choose · Esc to stop",
            ));
            for (place, &index) in videos.iter().enumerate() {
                let file = &metainfo.files[index];
                let keyed = place == *at;
                files = files.child(
                    chip(
                        format!("candidate-file-{index}"),
                        format!("{}   ·   {}", file.path, megabytes(file.size)),
                        Role::Button,
                        false,
                    )
                    .aria_selected(keyed)
                    .when(keyed && focused_page, |c| {
                        c.border_color(rgb(style::FOCUS)).aria_active_descendant()
                    })
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.choose_candidate_file(index, w, cx)),
                    ),
                );
            }
            group = group.child(setting("Which file?", files).items_start());
        }
        // The files asked about have the keys while they are shown.
        let focused = focused_page && !self.asking_file();
        let mut rows = div()
            .on_children_prepainted(self.discover.source_rows.record())
            .id("source-list")
            .role(Role::List)
            .aria_label("Sources, best first. S moves the keys here.")
            .aria_keyshortcuts("S")
            .flex()
            .flex_col()
            .gap_2();
        let folded = folded(&search.ranked);
        let shown = if search.show_all { usize::MAX } else { folded };
        // The best release whose check has not failed: a row is never both
        // the recommendation and marked as not working.
        let best = confident(&search.ranked)
            .find(|r| {
                !search.candidates[r.index]
                    .verified
                    .as_ref()
                    .is_some_and(unusable)
            })
            .map(|r| r.index);
        let chosen = search.cursor_at();
        // Too narrow for the fact columns: they flow as one line instead.
        // A wider window gives its room to the columns, so a row's facts
        // spread over it instead of standing at its left end.
        let room = f32::from(window.viewport_size().width) - 70. * f32::from(window.rem_size());
        // While Play looks for a source that works: the row being started,
        // and the better ones that were asked and have not answered.
        let playing = search.adding.as_ref().filter(|(_, play, ..)| *play);
        let choosing = playing.is_some_and(|(_, _, state, _)| matches!(state, Adding::Choosing));
        let starting = playing
            .filter(|_| !choosing || search.reading)
            .and_then(|(adding, ..)| {
                search
                    .candidates
                    .iter()
                    .position(|c| c.same_release(adding))
            });
        // Only the releases Play has asked: rows move as verdicts come in,
        // so they are found by what they are, not by where they stand.
        let asked = match choosing {
            true => &search.picks[..search.asked.min(search.picks.len())],
            false => &[],
        };
        let headline = |c: &Candidate| (c.quality(), c.size.map(megabytes), c.providers());
        let twins: Vec<_> = search
            .ranked
            .iter()
            .take(shown)
            .map(|r| headline(&search.candidates[r.index]))
            .collect();
        // Several starts can be read at once. The one the banner names,
        // the last to begin, is the one being started; the others are
        // still being checked.
        // A start that was read and passed over is no longer the one being
        // started, though the banner still names it until the next begins.
        let begun = |ranked: &Ranked| {
            let candidate = &search.candidates[ranked.index];
            let told = search
                .starting
                .last()
                .is_some_and(|last| last.same_release(candidate));
            let judged = candidate
                .verified
                .as_ref()
                .is_some_and(|v| !matches!(v, Verified::Readable { .. }));
            (starting == Some(ranked.index) && !(choosing && judged)) || (choosing && told)
        };
        // The row being started leads the list while it starts: it is the
        // one the banner names, and it stays in view above the better-ranked
        // ones that are still waited for.
        let listed: Vec<(usize, &Ranked)> = search.ranked.iter().take(shown).enumerate().collect();
        let lead = listed.iter().position(|(_, ranked)| begun(ranked));
        let order: Vec<usize> = lead
            .into_iter()
            .chain((0..listed.len()).filter(|place| Some(*place) != lead))
            .collect();
        for (at, ranked) in order.into_iter().map(|place| listed[place]) {
            let candidate = &search.candidates[ranked.index];
            // The star stays off while another row is being started.
            let top = best == Some(ranked.index) && starting.is_none_or(|i| i == ranked.index);
            let read = |rows: &[Candidate]| rows.iter().any(|r| r.same_release(candidate));
            let progress = if begun(ranked) {
                Progress::Starting
            } else if choosing && read(&search.starting) {
                Progress::Checking
            } else if candidate.verified.is_none() && read(&search.passed) {
                Progress::Passed
            } else if candidate.verified.is_none()
                && asked.iter().any(|a| a.same_release(candidate))
            {
                // Asked and silent so far, wherever it stands now: a start
                // that was read moves its row up, past ones asked before it.
                match starting.is_some() {
                    false => Progress::Checking,
                    true => Progress::Silent,
                }
            } else {
                Progress::None
            };
            let cursor = match chosen {
                Some(c) if c == at && focused => Cursor::Focused,
                Some(c) if c == at => Cursor::Chosen,
                _ => Cursor::None,
            };
            // Two rows that read alike are told apart by their names.
            // Only by their names: the rest of a row's details wait until
            // they are asked for, so the list keeps one height of row.
            let alike = twins.iter().filter(|t| **t == headline(candidate)).count() > 1;
            let named = search.show_names || cursor != Cursor::None;
            rows = rows.child(source_row(
                ranked,
                candidate,
                top,
                busy,
                progress,
                cursor,
                room,
                named,
                named || alike,
                cx,
            ));
        }
        group = group.child(rows);
        if search.ranked.len() > folded && !search.show_all {
            // Says what is folded away: more of the same, releases that
            // may be something else, or ones that cannot play.
            let hidden = &search.ranked[folded..];
            let all = |tier: fn(&Tier) -> bool| hidden.iter().all(|r| tier(&r.tier));
            let label = if hidden.iter().any(|r| r.tier == Tier::Recommended) {
                format!("Show all {}", search.ranked.len())
            } else if all(|t| *t == Tier::Uncertain) {
                format!(
                    "Show {} more that may not be this {}",
                    hidden.len(),
                    if view.episode.is_some() {
                        "episode"
                    } else {
                        "title"
                    }
                )
            } else if all(|t| matches!(t, Tier::Rejected(_))) {
                format!("Show {} that cannot play now", hidden.len())
            } else {
                format!("Show {} more", hidden.len())
            };
            group = group.child(
                button_style(false)
                    .id("show-all-sources")
                    .debug_selector(|| "show-all-sources".into())
                    .role(Role::Button)
                    .aria_label(SharedString::from(label.clone()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) =
                            this.discover.title.as_mut().and_then(|t| t.search.as_mut())
                        {
                            s.show_all = true;
                        }
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        let manual = self
            .discover
            .manual
            .render(
                "manual-source",
                "Magnet link or .torrent address",
                "magnet:?xt=urn:btih:… or https://…/file.torrent",
                window,
            )
            .on_key_down(cx.listener(Self::manual_key))
            .on_click(cx.listener(|this, _, window, cx| {
                this.discover.manual.focus.focus(window, cx);
                cx.notify();
            }));
        group
            .child(setting(
                "Your own source",
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(manual)
                    .child(
                        button_style(false)
                            .id("add-manual")
                            .role(Role::Button)
                            .aria_label("Add this source to the list")
                            .on_click(cx.listener(|this, _, w, cx| this.add_manual(w, cx)))
                            .child("Add"),
                    ),
            ))
            // What playing from peers means, until it was agreed to:
            // Settings keeps it after that.
            .when(!self.device.torrents_allowed, |group| {
                group.child(self.disclosure_section(cx))
            })
    }

    pub(crate) fn discover_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = self.page == Page::Title && self.discover.title.is_some();
        let (heading, parts): (SharedString, Vec<AnyElement>) = if title {
            let view = self.discover.title.as_ref().expect("a title");
            let t = &view.catalog.title;
            let heading = match t.year {
                Some(y) => format!("{} ({y})", t.name),
                None => t.name.clone(),
            };
            let id = view.catalog.id;
            let hold = self.discover.title_hold.clone();
            let parts = self.title_view(window, cx).into_iter().enumerate();
            let parts = parts.map(|(at, part)| {
                hold.part(format!("section-{id}-{at}"), part)
                    .into_any_element()
            });
            (heading.into(), parts.collect())
        } else {
            ("Discover".into(), self.results_view(window, cx))
        };
        let nav = self.nav_bar(window, cx);
        let header = self.page_header(
            "discover",
            heading.clone(),
            self.discover.status.clone(),
            cx,
        );
        let offer = self.offer_line(cx);
        let short = window.viewport_size().height / window.rem_size() < SHORT_REMS;
        let headed = title || !short || !self.discover.status.is_empty();
        let scroll = if title {
            &self.discover.title_scroll
        } else {
            &self.discover.results_scroll
        };
        let scroller = div()
            .id(if title {
                "title-scroll"
            } else {
                "results-scroll"
            })
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .px_6()
            .pt(px(if headed { 8. } else { 20. }))
            .pb_6()
            .flex()
            .flex_col()
            .gap(px(if !title && short { 12. } else { 20. }))
            .children(parts);
        let scroller = match title {
            true => {
                let page = &self.discover;
                let rows = [&page.episode_rows, &page.source_rows, &page.related_rows];
                let glides = rows.into_iter().map(Rows::glide).collect();
                page.title_hold
                    .over(scroll, glides, scroller)
                    .into_any_element()
            }
            false => scroller.into_any_element(),
        };
        div()
            .id("discover")
            .key_context("Discover")
            .role(Role::Main)
            .aria_label(heading)
            .track_focus(&self.discover.focus)
            // Tab goes through the page's controls in order, as on every
            // page: a title page's lists keep their arrows, and leave the
            // keys to the controls when Tab moves on.
            .on_action(
                cx.listener(|this, _: &crate::ui::home::TabNext, window, cx| {
                    this.leave_lists();
                    window.focus_next(cx);
                    this.reveal_related(window);
                    cx.notify();
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::ui::home::TabPrevious, window, cx| {
                    this.leave_lists();
                    window.focus_prev(cx);
                    this.reveal_related(window);
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(Self::discover_key))
            .size_full()
            .flex()
            .flex_col()
            .child(nav)
            // A short window gives the results the room of the page's
            // heading, which the bar already names; a status still shows.
            .when(headed, |page| page.child(header))
            .children(offer.map(|offer| offer.when(!headed, |offer| offer.pt_5())))
            .child(scroller)
            .into_any_element()
    }
}

/// Searches TMDB. Tests answer without the network.
pub type SearchCatalog = BrowseCatalog;

#[cfg(not(test))]
pub fn search_catalog(
    http: &torflix_providers::Http,
    key: &str,
    query: &str,
    kind: Option<torflix_providers::Kind>,
    page: u32,
) -> torflix_providers::Result<Found> {
    torflix_providers::meta::search(http, key, query, kind, page)
}

#[cfg(test)]
pub fn search_catalog(
    _: &torflix_providers::Http,
    _: &str,
    _: &str,
    _: Option<torflix_providers::Kind>,
    _: u32,
) -> torflix_providers::Result<Found> {
    Ok(Found::default())
}

#[cfg(not(test))]
pub use torflix_providers::meta::lookup as look_up_catalog;

#[cfg(test)]
pub fn look_up_catalog(
    _: &torflix_providers::Http,
    _: &str,
    _: TitleKind,
    _: u64,
) -> torflix_providers::Result<(torflix_core::catalog::CatalogTitle, Vec<CatalogEpisode>)> {
    unreachable!("a test that looks a title up answers it itself")
}

/// Lists a genre's popular titles from TMDB. Tests answer without the
/// network.
pub type BrowseCatalog = fn(
    &torflix_providers::Http,
    &str,
    &str,
    Option<torflix_providers::Kind>,
    u32,
) -> torflix_providers::Result<Found>;

#[cfg(not(test))]
pub fn browse_catalog(
    http: &torflix_providers::Http,
    key: &str,
    genre: &str,
    kind: Option<torflix_providers::Kind>,
    page: u32,
) -> torflix_providers::Result<Found> {
    torflix_providers::meta::browse_genre(http, key, genre, kind, page)
}

#[cfg(test)]
pub fn browse_catalog(
    _: &torflix_providers::Http,
    _: &str,
    _: &str,
    _: Option<torflix_providers::Kind>,
    _: u32,
) -> torflix_providers::Result<Found> {
    Ok(Found::default())
}

/// Reads what a season's episodes are about from TMDB. Tests answer
/// without the network.
pub type SeasonNotes = fn(
    &torflix_providers::Http,
    &str,
    u64,
    u32,
) -> torflix_providers::Result<Vec<torflix_providers::tmdb::EpisodeNote>>;

#[cfg(not(test))]
pub fn season_notes(
    http: &torflix_providers::Http,
    key: &str,
    tmdb_id: u64,
    season: u32,
) -> torflix_providers::Result<Vec<torflix_providers::tmdb::EpisodeNote>> {
    torflix_providers::meta::season_notes(http, key, tmdb_id, season)
}

#[cfg(test)]
pub fn season_notes(
    _: &torflix_providers::Http,
    _: &str,
    _: u64,
    _: u32,
) -> torflix_providers::Result<Vec<torflix_providers::tmdb::EpisodeNote>> {
    Ok(Vec::new())
}

/// How long typing pauses before Discover searches.
const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(350);

/// A search provider as the viewer knows it: "1337x" for "torznab:1337x".
pub(crate) fn provider_name(provider: &str) -> String {
    match provider.split_once(':') {
        Some(("torznab" | "feed" | "peertube", rest)) => rest.to_owned(),
        _ if provider == "archive" => "Internet Archive".into(),
        _ => provider.to_owned(),
    }
}

/// A search result's card ID: apart from library cards and suggestions in
/// the poster cache, and the same for the same title in any search.
fn hit_identity(hit: &Hit) -> u64 {
    let series = matches!(hit.kind, torflix_providers::Kind::Series);
    (1 << 60) | (u64::from(series) << 59) | hit.id
}

fn set_state(providers: &mut Vec<(String, ProviderState)>, provider: &str, state: ProviderState) {
    match providers.iter_mut().find(|(name, _)| name == provider) {
        Some((_, slot)) => *slot = state,
        None => providers.push((provider.to_owned(), state)),
    }
}

/// A check found that the release cannot be played now.
fn unusable(verified: &Verified) -> bool {
    matches!(
        verified,
        Verified::Slow { .. } | Verified::Failed(_) | Verified::Unanswered
    )
}

/// The mark of a release whose check failed, from why it did: nobody
/// answered for its torrent, its start never came, it was given up as it
/// played, its file is another episode, it holds no video file, or it does
/// not work.
/// What became of the sources that were tried and passed over, counted by
/// what happened to each: "2 did not answer", "1 sent nothing".
pub(crate) fn passed_over(candidates: &[Candidate]) -> Vec<String> {
    // In the order a start meets them.
    const CAUSES: [(&str, &str, &str); 7] = [
        ("No answer", "did not answer", "did not answer"),
        ("Sent nothing", "sent nothing", "sent nothing"),
        ("Too slow", "was too slow", "were too slow"),
        ("Did not play", "did not play", "did not play"),
        (
            "Not this episode",
            "was another episode",
            "were another episode",
        ),
        ("No video file", "had no video file", "had no video file"),
        ("Not working", "did not work", "did not work"),
    ];
    let cause = |candidate: &Candidate| match candidate.verified.as_ref()? {
        Verified::Unanswered => Some("No answer"),
        Verified::Slow { .. } => Some("Too slow"),
        Verified::Failed(why) => Some(failed_mark(why)),
        Verified::Readable { .. } => None,
    };
    CAUSES
        .iter()
        .filter_map(|(mark, one, many)| {
            match candidates
                .iter()
                .filter(|c| cause(c) == Some(*mark))
                .count()
            {
                0 => None,
                1 => Some(format!("1 {one}")),
                n => Some(format!("{n} {many}")),
            }
        })
        .collect()
}

pub(crate) fn failed_mark(why: &str) -> &'static str {
    let lower = why.to_lowercase();
    if lower.starts_with("no data") {
        "Sent nothing"
    } else if lower.starts_with("no answer")
        || lower.contains("timed out")
        || lower.contains("deadline has elapsed")
    {
        "No answer"
    } else if lower.starts_with("it did not play") {
        "Did not play"
    } else if lower.contains("is not this episode") {
        "Not this episode"
    } else if lower.contains("has no .mkv or .mp4 file") {
        "No video file"
    } else {
        "Not working"
    }
}

/// The notes a row shows under its headline before details are asked for,
/// without the one its health word already says.
pub(crate) fn brief_notes(ranked: &Ranked) -> Vec<&String> {
    ranked
        .notes
        .iter()
        .filter(|n| *n != "No seeders reported")
        .take(3)
        .collect()
}

/// What keeps a release from being offered, in a word or two. Each reason
/// has a mark of its own: one that fits every reason tells the viewer
/// nothing.
fn rejected_mark(why: &str) -> &'static str {
    if why.starts_with("Too small") {
        "Too small"
    } else if why.starts_with("Shorter than") {
        "Too short"
    } else if why.starts_with("A sample") {
        "Sample or extra"
    } else if why.starts_with("Recorded in a cinema") {
        "Cinema recording"
    } else if why.starts_with("Not this episode") {
        "Not this episode"
    } else if why.contains("Settings insists") {
        "Other resolution"
    } else {
        "Set aside"
    }
}

/// A release's quality in the words a viewer chooses by, "1080p · HDR10",
/// and how it was made, "WEB-DL · H.264", apart.
fn plain_quality(candidate: &Candidate) -> (String, String) {
    plain_traits(&candidate.traits())
}

/// The same of what any release or file name claims.
pub(crate) fn plain_traits(t: &torflix_core::policy::release::Traits) -> (String, String) {
    let mut head: Vec<String> = Vec::new();
    head.extend(t.height.map(|h| match h {
        2000.. => "4K".to_owned(),
        h => format!("{h}p"),
    }));
    head.extend(t.hdr.map(|h| h.label().to_owned()));
    if let Some(edition) = &t.edition {
        let mut letters = edition.chars();
        head.extend(
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect::<String>()),
        );
    }
    let mut made: Vec<String> = Vec::new();
    made.extend(t.origin.map(|o| o.label().to_owned()));
    made.extend(
        t.codec
            .filter(|c| *c != torflix_core::policy::release::Codec::Other)
            .map(|c| c.label().to_owned()),
    );
    let head = match head.is_empty() {
        true => "Quality unknown".to_owned(),
        false => head.join(" · "),
    };
    (head, made.join(" · "))
}

/// One word of how well a release is shared, as the sites claim it from
/// their seeder counts. Once the release was checked, its row's mark says
/// what the check found and this says nothing: a claim never stands beside
/// the check that disproved it, and no row says one thing twice.
fn health_word(candidate: &Candidate) -> &'static str {
    match &candidate.verified {
        Some(_) => "",
        None => match (candidate.web_seeded, candidate.seeders()) {
            // Served by a site, not by a swarm: nothing is claimed of it.
            (true, _) => "Web server",
            (_, Some(30..)) => "Health: strong",
            (_, Some(5..)) => "Health: fair",
            (_, Some(1..)) => "Health: weak",
            (_, Some(0)) => "No seeders",
            (_, None) => "Health unknown",
        },
    }
}

/// Whether a note only says a row's mark again: "No answer from its torrent
/// when it was checked" under "No answer", or "Too slow right now: 10.9 of
/// the 16.7 Mbit/s it needs" under "Too slow · 10.9 of 16.7 Mbit/s".
fn repeats_mark(mark: &str, note: &str) -> bool {
    let says = mark.split(" · ").next().unwrap_or_default().to_lowercase();
    !says.is_empty() && note.to_lowercase().starts_with(&says)
}

/// What a reason says beyond its row's mark. The mark heads the row with
/// the reason's first words, so the line under it goes on from there: "No
/// answer in 20 s: nobody seems to be sharing it now" under "No answer" is
/// "Nobody seems to be sharing it now". The whole reason is in the details.
fn beyond_mark(why: &str) -> String {
    match why.split_once(": ") {
        Some((_, rest)) if !rest.is_empty() => capitalized(rest),
        _ => why.to_owned(),
    }
}

/// A phrase with its first letter in upper case.
fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// What the Play in progress is doing with a source row.
#[derive(Clone, Copy, PartialEq)]
enum Progress {
    None,
    /// Asked for its torrent, with no answer so far.
    Checking,
    /// Asked, and a lower-ranked release is being started instead.
    Silent,
    /// Its start is being read.
    Starting,
    /// Its start was being read when another release played first.
    Passed,
}

/// Whether a source row has the keys.
#[derive(Clone, Copy, PartialEq)]
enum Cursor {
    None,
    /// Chosen, but the page does not have focus.
    Chosen,
    Focused,
}

/// A source offered over the picture or on the opening screen: how good it
/// is, then its size, how well it is shared and where it is from. `keyed`
/// is where the arrows are; `taking` while it is being checked.
fn source_offer(
    candidate: &Candidate,
    id: (&'static str, usize),
    verb: &str,
    keyed: bool,
    taking: bool,
) -> gpui::Stateful<gpui::Div> {
    let (headline, made) = plain_quality(candidate);
    let size = candidate.size.map_or("Size unknown".into(), megabytes);
    let note = match &candidate.verified {
        Some(Verified::Failed(why)) => failed_mark(why).to_owned(),
        Some(Verified::Slow { .. }) => "Too slow".into(),
        Some(Verified::Unanswered) => "No answer".into(),
        _ => health_word(candidate).to_owned(),
    };
    let facts = [size, note, made, candidate.providers()]
        .into_iter()
        .filter(|fact| !fact.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    style::chip_style(false)
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(format!(
            "{verb} {headline}, {facts}. {}",
            candidate.name
        )))
        .aria_selected(keyed)
        .when(keyed, |b| {
            b.border_color(rgb(style::FOCUS)).aria_active_descendant()
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(headline))
                // What a press does, in sight on every row.
                .when(!taking, |line| {
                    line.child(
                        div()
                            .flex_none()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(match verb {
                                "Play" => "▶ Play".to_owned(),
                                verb => verb.split(' ').next().unwrap_or(verb).to_owned(),
                            }),
                    )
                })
                .when(taking, |line| {
                    line.child(style::pill_busy(
                        ("found-ring", id.1),
                        "Checking…",
                        style::Tone::Accent,
                    ))
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .truncate()
                .child(facts),
        )
}

/// One release: what it is (quality, size, seeders, indexer) in aligned
/// columns, its actions, then its release name and why it ranks where it
/// does. Only a row that stands out carries a pill: the best match, the one
/// being started, and what a check found (it plays, at what rate; it is
/// too slow, by how much; it did not answer).
#[allow(clippy::too_many_arguments)]
fn source_row(
    ranked: &Ranked,
    candidate: &Candidate,
    best: bool,
    busy: bool,
    progress: Progress,
    cursor: Cursor,
    room: f32,
    named: bool,
    titled: bool,
    cx: &mut Context<Shell>,
) -> impl IntoElement + use<> {
    use style::Tone;
    let index = ranked.index;
    let narrow = room < 0.;
    let rejected = matches!(ranked.tier, Tier::Rejected(_));
    let mbit = |bps: u64| format!("{:.1}", bps as f64 / 1e6);
    let (badge, tone, shown): (String, Tone, bool) =
        match (&ranked.tier, &candidate.verified, progress) {
            // What a check found comes before the tier it led to.
            (_, Some(Verified::Failed(why)), _) => (failed_mark(why).into(), Tone::Caution, true),
            (Tier::Rejected(why), ..) => (rejected_mark(why).into(), Tone::Caution, true),
            (_, _, Progress::Starting) => ("Starting…".into(), Tone::Accent, true),
            (
                _,
                Some(Verified::Slow {
                    rate_bps,
                    needed_bps,
                }),
                _,
            ) => (
                format!(
                    "Too slow · {} of {} Mbit/s",
                    mbit(*rate_bps),
                    mbit(*needed_bps)
                ),
                Tone::Caution,
                true,
            ),
            (_, Some(Verified::Unanswered), _) => ("No answer".into(), Tone::Caution, true),
            (_, _, Progress::Passed) => ("Another started first".into(), Tone::Quiet, true),
            (_, _, Progress::Silent) => ("No answer yet".into(), Tone::Quiet, true),
            (_, _, Progress::Checking) => ("Checking…".into(), Tone::Quiet, true),
            _ if best => ("★ Best match".into(), Tone::Accent, true),
            (Tier::Recommended, ..) => ("Recommended".into(), Tone::Good, false),
            (Tier::Uncertain, ..) => ("May not match".into(), Tone::Caution, true),
        };
    // A start that was read says how fast it came: on the mark of the row
    // being started, or on one of its own.
    let (badge, plays) = match &candidate.verified {
        Some(Verified::Readable { rate_bps, .. }) if progress == Progress::Starting => {
            (format!("Starting · {} Mbit/s", mbit(*rate_bps)), None)
        }
        Some(Verified::Readable { rate_bps, .. }) => {
            (badge, Some(format!("✓ Plays · {} Mbit/s", mbit(*rate_bps))))
        }
        _ => (badge, None),
    };
    // The heading is what a viewer chooses by: how sharp, HDR, which cut.
    // How it was made (WEB-DL, H.264) is for whoever knows those words.
    let (headline, made) = plain_quality(candidate);
    let size = weight(candidate);
    // The count of who shares it for a screen reader and for details, one
    // word of health in the row.
    let seeders = seeders(candidate);
    let health = health_word(candidate).to_owned();
    let from = candidate.providers();
    // A reason that quotes a file's own name keeps it for the details.
    let short = |why: &String| match why.find(" (“") {
        Some(at) if !named => why[..at].to_owned(),
        _ => why.clone(),
    };
    let reasons: Vec<String> = match &ranked.tier {
        Tier::Rejected(why) => vec![short(why)],
        _ => {
            // The indexer's place in the viewer's trust order always shows.
            let trusted = |r: &String| r.starts_with("From ") && r.contains("trust");
            let mut shown: Vec<String> = ranked
                .reasons
                .iter()
                .filter(|r| !r.ends_with("seeders reported") && !trusted(r))
                .take(4)
                .cloned()
                .collect();
            shown.extend(ranked.reasons.iter().find(|r| trusted(r)).cloned());
            shown
        }
    };
    // Under the row: only what tells it apart from its neighbours or warns
    // about it. Every reason is there once more is asked of the row.
    // A note that only says the row's mark again ("No answer" over "No
    // answer from its torrent when it was checked") is left to the details.
    let repeats = |note: &String| shown && repeats_mark(&badge, note);
    let brief: Vec<String> = match &ranked.tier {
        Tier::Rejected(why) => vec![beyond_mark(&short(why))],
        _ => brief_notes(ranked)
            .into_iter()
            .filter(|note| !repeats(note))
            .map(short)
            .collect(),
    };
    // With details, the count the health word stands for comes first.
    let under = match named {
        true => std::iter::once(capitalized(&seeders))
            .chain(reasons.iter().cloned())
            .collect::<Vec<_>>(),
        false => brief,
    }
    .join(" · ");
    let reasons = reasons.join(" · ");
    let which = source_facts(candidate);
    // The release's own name only where the row shows it.
    let label = format!(
        "{which}. {badge}{}. {reasons}{}",
        plays.as_ref().map(|p| format!(". {p}")).unwrap_or_default(),
        match titled {
            true => format!(". Release {}", candidate.name),
            false => String::new(),
        }
    );
    let column = |width: f32, text: String| div().w(px(width)).flex_none().truncate().child(text);

    let mut actions = div().flex().flex_none().items_center().gap_2();
    if shown {
        let working = matches!(progress, Progress::Starting | Progress::Checking)
            && badge.starts_with(['S', 'C'])
            && !rejected;
        actions = actions.child(if working {
            style::pill_busy(("source-ring", index), badge.clone(), tone)
        } else {
            style::pill(badge.clone(), tone)
        });
    }
    if let Some(plays) = plays {
        actions = actions.child(style::pill(plays, Tone::Good));
    }
    const WHY: &str = "Unavailable while another source is being checked";
    if !rejected && busy {
        actions = actions
            .child(
                style::unavailable(("source-play", index), "▶ Play", WHY)
                    .text_sm()
                    .py_1(),
            )
            .when(named, |actions| {
                actions.child(
                    style::unavailable(("source-add", index), "Add to library", WHY)
                        .text_sm()
                        .py_1(),
                )
            });
    } else if !rejected {
        actions = actions
            .child(
                // The star marks the best match. The list's one leading
                // button is Play best match, above it.
                style::button(("source-play", index), "▶ Play", false)
                    .aria_label(SharedString::from(format!("Play {which}")))
                    .aria_keyshortcuts("Enter")
                    .text_sm()
                    .py_1()
                    .on_click(cx.listener(move |this, _, w, cx| {
                        // The viewer's own choice: no other is tried after it.
                        if let Some(view) = this.discover.title.as_mut() {
                            view.autoplay = false;
                        }
                        this.add_candidate(index, true, w, cx)
                    })),
            )
            // Play is the row's one action. Saving without playing is for
            // the viewer who asked for details (and stays on the A key).
            .when(named, |actions| {
                actions.child(
                    style::quiet(("source-add", index), "Add to library")
                        .aria_label(SharedString::from(format!(
                            "Save to your library without playing: {which}"
                        )))
                        .aria_keyshortcuts("A")
                        .text_sm()
                        .py_1()
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.add_candidate(index, false, w, cx)
                        })),
                )
            });
    }
    // The facts keep their columns while they fit; a narrow window gives
    // quality its own line and the rest one line below.
    let facts = if narrow {
        div()
            .flex_1()
            .min_w(px(200.))
            .flex()
            .flex_col()
            .gap_0p5()
            // Quality, size and health first, as the columns have them;
            // how it was made and where it is from after.
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap_x_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(headline))
                    .child(div().text_sm().child(size))
                    .when(!health.is_empty(), |line| {
                        line.child(div().text_sm().child(health))
                    }),
            )
            .child(
                div()
                    .debug_selector(move || format!("source-from-{index}"))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(
                        [made, from]
                            .into_iter()
                            .filter(|fact| !fact.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · "),
                    ),
            )
    } else {
        // Every row of a list has the same columns, each wider in a wider
        // window: what a row says stands across it, and lines up with the
        // rows above and below.
        let spare = room.min(400.);
        let (what, weighs, sends) = (
            (250. + spare * 0.5).round(),
            (104. + spare * 0.15).round(),
            (118. + spare * 0.22).round(),
        );
        div()
            .flex_1()
            // As wide as its columns, so what stands beside it wraps below
            // instead of over them.
            .min_w(px(what + weighs + sends + 100.))
            .flex()
            .items_center()
            .gap_x_4()
            .child(
                div()
                    .w(px(what))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(headline))
                    .when(!made.is_empty(), |cell| {
                        cell.child(div().text_xs().text_color(rgb(MUTED)).child(made))
                    }),
            )
            .child(column(weighs, size).text_sm().text_color(rgb(MUTED)))
            .child(column(sends, health).text_sm().text_color(rgb(MUTED)))
            .child(
                div()
                    .debug_selector(move || format!("source-from-{index}"))
                    .flex_1()
                    .min_w(px(60.))
                    .truncate()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(from),
            )
    };
    div()
        .id(("source", index))
        .role(Role::ListItem)
        .aria_label(SharedString::from(label))
        .flex()
        .flex_col()
        .gap_1()
        .px_4()
        .py_3()
        .aria_selected(cursor != Cursor::None)
        .when(cursor == Cursor::Focused, |row| {
            row.aria_active_descendant()
        })
        .rounded_lg()
        .bg(rgb(if cursor == Cursor::None {
            style::ROW
        } else {
            style::SELECTED
        }))
        .border_1()
        .border_color(rgb(match cursor {
            Cursor::Focused => style::FOCUS,
            Cursor::Chosen => 0x8a88a6,
            Cursor::None => style::ROW,
        }))
        .when(rejected, |row| row.opacity(0.6))
        .child(
            // In a narrow window the actions wrap below the facts.
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(facts)
                .child(actions.debug_selector(move || format!("source-marks-{index}"))),
        )
        .when(titled, |row| {
            row.child(
                // The release's own name: for telling two alike apart. The
                // chosen row shows the whole name, the others on request.
                div()
                    .debug_selector(move || format!("source-name-{index}"))
                    .text_xs()
                    .text_color(rgb(style::FAINT))
                    .when(cursor == Cursor::None, |name| name.truncate())
                    .child(candidate.name.clone()),
            )
        })
        .when(!under.is_empty(), |row| {
            row.child(
                // A few short reasons, shown whole: nothing is cut off at
                // a large text size.
                div()
                    .debug_selector(move || format!("source-why-{index}"))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(under),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row's second line does not say its mark again, and keeps a note
    /// that says more.
    #[test]
    fn a_note_that_repeats_the_mark_is_left_out() {
        assert!(repeats_mark(
            "No answer",
            "No answer from its torrent when it was checked"
        ));
        assert!(repeats_mark(
            "Too slow · 10.9 of 16.7 Mbit/s",
            "Too slow right now: 10.9 of the 16.7 Mbit/s it needs"
        ));
        assert!(!repeats_mark(
            "Starting · 16.7 Mbit/s",
            "Checked just now: its start arrived at 16.7 Mbit/s, and it needs 1.2"
        ));
        assert!(!repeats_mark(
            "No answer",
            "A season pack: only this episode's file is fetched"
        ));
        assert!(!repeats_mark("", "Anything"));
    }

    /// A row's health word is what the sites claim until the release was
    /// checked. After that the row's mark says what the check found, once:
    /// never a claim beside the check that disproved it.
    #[test]
    fn a_source_leads_with_what_a_viewer_chooses_by() {
        use torflix_core::policy::release::{Locator, Provenance};
        let named = |name: &str| {
            Candidate::new(
                name,
                Locator::Magnet(format!("magnet:?xt=urn:btih:{}", "a".repeat(40))),
                Provenance {
                    provider: "torznab".into(),
                    host: "torznab.example".into(),
                    indexer: None,
                    page: None,
                    seeders: None,
                    peers: None,
                    published: None,
                    license: None,
                },
            )
        };
        let (head, made) = plain_quality(&named("Film.2021.2160p.WEB-DL.HDR10.x265"));
        assert_eq!(head, "4K · HDR10");
        assert!(made.contains("WEB-DL") && made.contains("HEVC"), "{made}");
        let (head, made) = plain_quality(&named("Film.2021"));
        assert_eq!((head.as_str(), made.as_str()), ("Quality unknown", ""));
    }

    #[test]
    fn the_health_word_follows_the_check() {
        use torflix_core::policy::release::{Locator, Provenance};
        let listed = |seeders: Option<u32>| {
            Candidate::new(
                "Film.2021.1080p.WEB",
                Locator::Magnet(format!("magnet:?xt=urn:btih:{}", "a".repeat(40))),
                Provenance {
                    provider: "torznab".into(),
                    host: "torznab.example".into(),
                    indexer: None,
                    page: None,
                    seeders,
                    peers: None,
                    published: None,
                    license: None,
                },
            )
        };
        assert_eq!(health_word(&listed(Some(40))), "Health: strong");
        assert_eq!(health_word(&listed(Some(6))), "Health: fair");
        assert_eq!(health_word(&listed(Some(2))), "Health: weak");
        assert_eq!(health_word(&listed(Some(0))), "No seeders");
        assert_eq!(health_word(&listed(None)), "Health unknown");
        // A site's own server sends it: no swarm is claimed to be strong.
        let mut served = listed(Some(40));
        served.web_seeded = true;
        assert_eq!(health_word(&served), "Web server");
        let checked = |found: Verified| {
            let mut candidate = listed(Some(40));
            candidate.verified = Some(found);
            health_word(&candidate)
        };
        // Checked: the row's mark says what was found, and only the mark.
        let silent = "No answer from its torrent in 20 s";
        assert_eq!(checked(Verified::Failed(silent.into())), "");
        assert_eq!(failed_mark(silent), "No answer");
        let nothing = "No data in 10 s: it answered, and nobody sent any of the file";
        assert_eq!(checked(Verified::Failed(nothing.into())), "");
        assert_eq!(failed_mark(nothing), "Sent nothing");
        assert_eq!(
            beyond_mark(nothing),
            "It answered, and nobody sent any of the file"
        );
        assert_eq!(checked(Verified::Unanswered), "");
        let slow = Verified::Slow {
            rate_bps: 1_000_000,
            needed_bps: 8_000_000,
        };
        assert_eq!(checked(slow), "");
        let sends = Verified::Readable {
            rate_bps: 12_000_000,
            needed_bps: Some(3_000_000),
        };
        assert_eq!(checked(sends), "");
        let other = "The torrent has no .mkv or .mp4 file";
        assert_eq!(checked(Verified::Failed(other.into())), "");
    }

    /// A film's page says one release date: the one that tells the viewer
    /// what to expect of its sources today.
    #[test]
    fn a_film_says_one_release_date() {
        use torflix_core::catalog::{RegionalRelease, ReleaseKind as Kind};
        let release = |kind, date: &str, country: &str| RegionalRelease {
            country: country.into(),
            kind,
            date: date.into(),
            note: String::new(),
        };
        let today: jiff::civil::Date = "2026-12-18".parse().unwrap();
        let said = |all: &[RegionalRelease], region| {
            release_said(&all.iter().collect::<Vec<_>>(), region, today)
        };
        // Long out everywhere: the day it first came out, and nothing else.
        let old = [
            release(Kind::Theatrical, "2010-02-01", "CA"),
            release(Kind::Digital, "2010-06-29", "CH"),
            release(Kind::Physical, "2010-07-01", "SE"),
            release(Kind::Tv, "2012-01-01", "NL"),
        ];
        assert_eq!(
            said(&old, Some("CH")).as_deref(),
            Some("First released 1 Feb 2010")
        );
        // In cinemas, and at home soon: the day it can be watched at home.
        let new = [
            release(Kind::Theatrical, "2026-11-20", "CH"),
            release(Kind::Digital, "2027-01-12", "CH"),
        ];
        assert_eq!(
            said(&new, Some("CH")).as_deref(),
            Some("Digital release in 25 days")
        );
        // Only in cinemas so far, which is why its sources are poor.
        assert_eq!(
            said(&new[..1], Some("CH")).as_deref(),
            Some("In cinemas since 20 Nov 2026")
        );
        let ahead = [release(Kind::Theatrical, "2027-03-05", "CH")];
        assert_eq!(
            said(&ahead, None).as_deref(),
            Some("In cinemas from 5 Mar 2027 (CH)")
        );
        // Soon, it says how many days are left.
        for (kind, date, line) in [
            (Kind::Digital, "2026-12-18", "Digital release today"),
            (Kind::Digital, "2026-12-19", "Digital release tomorrow"),
            (Kind::Theatrical, "2026-12-18", "In cinemas today"),
            (Kind::Theatrical, "2026-12-24", "In cinemas in 6 days"),
            (Kind::Premiere, "2027-01-17", "First release in 30 days"),
            (Kind::Premiere, "2027-01-18", "First released 18 Jan 2027"),
        ] {
            let soon = [release(kind, date, "CH")];
            assert_eq!(said(&soon, Some("CH")).as_deref(), Some(line));
        }
        assert_eq!(said(&[], Some("CH")), None);
    }

    /// Another listing's date for an episode reads as the page's own date
    /// does, not as the stored note.
    #[test]
    fn another_listings_date_is_said_as_a_date() {
        let today = "2026-12-18".parse().unwrap();
        assert_eq!(
            other_dates("tmdb lists 2026-11-01", today),
            "Other listings say 1 Nov 2026"
        );
        assert_eq!(
            other_dates("tmdb lists 2026-11-01; tvmaze lists 2026-11-03", today),
            "Other listings say 1 Nov 2026 and 3 Nov 2026"
        );
        assert_eq!(
            other_dates("tmdb lists 2026-11-01; tvdb lists 2026-11-01", today),
            "Other listings say 1 Nov 2026"
        );
        assert_eq!(other_dates("an older note", today), "an older note");
        assert_eq!(
            other_dates("tmdb lists 2026-12-19; tvmaze lists 2026-12-28", today),
            "Other listings say tomorrow and in 10 days"
        );
        // Two days apart is one broadcast; two weeks apart is worth a line.
        let own = Some("2026-10-30");
        assert!(!dates_far_apart("tmdb lists 2026-11-01", own));
        assert!(dates_far_apart(
            "tmdb lists 2026-11-01; tvmaze lists 2026-11-13",
            own
        ));
        assert!(dates_far_apart("an older note", own));
        assert!(dates_far_apart("tmdb lists 2026-11-01", None));
    }

    fn saved(edition: Option<&str>, duration_ms: Option<u64>) -> torflix_store::SavedSource {
        torflix_store::SavedSource {
            info_hash: "a".repeat(40),
            file: 0,
            path: "Film.mkv".into(),
            size: 1,
            quality: String::new(),
            height: None,
            hdr: None,
            edition: edition.map(Into::into),
            duration_ms,
            provenance: "[]".into(),
            verified_ms: None,
            rate_bps: None,
            current: true,
        }
    }

    #[test]
    fn a_saved_position_only_carries_over_to_the_same_cut() {
        let target = |edition: Option<&str>, seconds: Option<f64>| Cut {
            edition: edition.map(Into::into),
            duration: seconds,
            episode: None,
        };
        let new = "b".repeat(40);
        let theatrical = saved(None, Some(6_000_000));
        // Nothing to resume: any source may play.
        assert_eq!(
            keep_current(
                std::slice::from_ref(&theatrical),
                (&new, 0),
                target(Some("Extended"), None),
                false
            ),
            None
        );
        // A listing's runtime is only a claim: matching it is not enough.
        assert!(
            keep_current(
                std::slice::from_ref(&theatrical),
                (&new, 0),
                target(None, Some(6_000.)),
                true
            )
            .is_some()
        );
        // A runtime the player measured for the target decides.
        let measured = |ms| {
            let mut other = saved(None, Some(ms));
            other.info_hash = new.clone();
            other.current = false;
            [theatrical.clone(), other]
        };
        assert_eq!(
            keep_current(
                &measured(6_001_000),
                (&new, 0),
                target(None, Some(7_200.)),
                true
            ),
            None
        );
        assert!(
            keep_current(
                &measured(7_200_000),
                (&new, 0),
                target(None, Some(6_000.)),
                true
            )
            .is_some(),
            "a 120 min cut listed as 100 min"
        );
        // Another edition, or a runtime not known, does not.
        assert!(
            keep_current(
                std::slice::from_ref(&theatrical),
                (&new, 0),
                target(Some("Extended"), None),
                true
            )
            .is_some()
        );
        assert!(
            keep_current(
                std::slice::from_ref(&theatrical),
                (&new, 0),
                target(None, None),
                true
            )
            .is_some()
        );
        // Playing the source it already plays changes nothing.
        let same = "a".repeat(40);
        assert_eq!(
            keep_current(
                std::slice::from_ref(&theatrical),
                (&same, 0),
                target(None, None),
                true
            ),
            None
        );
        assert_eq!(keep_current(&[], (&new, 0), target(None, None), true), None);
    }
}
