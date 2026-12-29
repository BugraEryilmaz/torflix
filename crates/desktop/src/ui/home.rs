//! The root view. It owns navigation, the active profile, the Home shelves
//! and the playback session. libmpv runs on a worker and presents into a
//! native surface inside this window (see `video`). The database runs on its
//! own worker: this view sends requests and applies replies, so it never
//! waits on disk.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, App, Bounds, Context, FocusHandle, FontWeight, KeyBinding, Orientation,
    PathPromptOptions, Pixels, Role, ScrollHandle, SharedString, Task, Window, actions, canvas,
    div, point, prelude::*, px, rgb,
};
use torflix_core::policy::health::Health;
use torflix_core::{DeviceSettings, Profile, ProfileId, ProfileSettings, WorkId};
use torflix_providers::Http;
use torflix_store::{Reply, Store};

use crate::Config;
use crate::background::{Background, Command as BackgroundCommand, Event as BackgroundEvent, Live};
use crate::platform::credentials::Credentials;
use crate::platform::paths::Paths;
use crate::ui::bench::Bench;
use crate::ui::card::{ACCENT, GAP, MUTED, PosterCard, SURFACE};
use crate::ui::discover::DiscoverPage;
use crate::ui::downloads::DownloadsPage;
use crate::ui::icons::Icon;
use crate::ui::import::ImportPage;
use crate::ui::library::{self, Saved, ShelfData, Work};
use crate::ui::playback::Session;
use crate::ui::poster::Posters;
use crate::ui::profiles::Picker;
use crate::ui::settings::SettingsPage;
use crate::ui::video;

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
        PlayNow,
        FocusNext,
        TabNext,
        TabPrevious,
        FocusPrevious,
        ShowControls,
        OpenFile,
        ShowProfiles,
        ShowSettings,
        ToggleWatched,
        ImportTorrent,
        CorrectTitle,
        ShowDiscover,
        DownloadSelected,
        ShowDownloads,
        ShowActivity,
        ShowDetails,
        ToggleFavorite,
        ToggleWatchlist,
        RateSelected,
        DismissSelected,
        UndoDismiss,
        ShowShortcuts,
        CancelAutoplay,
        OpenMenu,
    ]
);

pub fn bind_keys(cx: &mut App) {
    crate::ui::welcome::bind_keys(cx);
    crate::ui::update_settings::bind_keys(cx);
    let home = Some("Home");
    cx.bind_keys([
        KeyBinding::new("left", SelectLeft, home),
        KeyBinding::new("right", SelectRight, home),
        KeyBinding::new("up", SelectUp, home),
        KeyBinding::new("down", SelectDown, home),
        KeyBinding::new("home", SelectFirst, home),
        KeyBinding::new("end", SelectLast, home),
        KeyBinding::new("enter", PlaySelected, home),
        KeyBinding::new("space", PlayNow, home),
        KeyBinding::new("tab", FocusNext, home),
        KeyBinding::new("shift-tab", FocusPrevious, home),
        // Pages of controls: Tab goes through them in order.
        KeyBinding::new("tab", TabNext, Some("Settings")),
        KeyBinding::new("shift-tab", TabPrevious, Some("Settings")),
        KeyBinding::new("tab", TabNext, Some("Activity")),
        KeyBinding::new("shift-tab", TabPrevious, Some("Activity")),
        KeyBinding::new("tab", TabNext, Some("Downloads")),
        KeyBinding::new("shift-tab", TabPrevious, Some("Downloads")),
        KeyBinding::new("tab", TabNext, Some("Discover")),
        KeyBinding::new("shift-tab", TabPrevious, Some("Discover")),
        KeyBinding::new("tab", TabNext, Some("Profiles")),
        KeyBinding::new("shift-tab", TabPrevious, Some("Profiles")),
        KeyBinding::new("tab", TabNext, Some("Import")),
        KeyBinding::new("shift-tab", TabPrevious, Some("Import")),
        KeyBinding::new("tab", TabNext, Some("Knowing")),
        KeyBinding::new("shift-tab", TabPrevious, Some("Knowing")),
        KeyBinding::new("tab", TabNext, Some("Player")),
        KeyBinding::new("shift-tab", TabPrevious, Some("Player")),
        KeyBinding::new("c", ShowControls, home),
        KeyBinding::new("o", OpenFile, home),
        KeyBinding::new("p", ShowProfiles, home),
        KeyBinding::new("s", ShowSettings, home),
        KeyBinding::new("m", ToggleWatched, home),
        KeyBinding::new("i", ImportTorrent, home),
        KeyBinding::new("e", CorrectTitle, home),
        KeyBinding::new("d", ShowDiscover, home),
        KeyBinding::new("w", DownloadSelected, home),
        KeyBinding::new("g", ShowDownloads, home),
        KeyBinding::new("a", ShowActivity, home),
        KeyBinding::new("t", ShowDetails, home),
        KeyBinding::new("f", ToggleFavorite, home),
        KeyBinding::new("v", ToggleWatchlist, home),
        KeyBinding::new("y", RateSelected, home),
        KeyBinding::new("x", DismissSelected, home),
        KeyBinding::new("u", UndoDismiss, home),
        KeyBinding::new("escape", CancelAutoplay, home),
        KeyBinding::new("shift-f10", OpenMenu, None),
        KeyBinding::new("menu", OpenMenu, None),
        // Help from every page but text fields, which keep "?" as text.
        KeyBinding::new("f1", ShowShortcuts, None),
        KeyBinding::new("?", ShowShortcuts, home),
        KeyBinding::new("shift-/", ShowShortcuts, home),
    ]);
}

/// Continue Watching holds at most this many cards.
pub(crate) const CONTINUING: usize = 40;

pub struct Shelf {
    pub(crate) title: &'static str,
    called: Option<SharedString>,
    pub(crate) works: Vec<Work>,
    /// What the shelf holds without showing: see `ShelfData::folded`.
    pub(crate) folded: Vec<Work>,
    pub(crate) selected: usize,
    scroll: ScrollHandle,
    glide: crate::ui::motion::Glide,
    pub(crate) focus: FocusHandle,
    /// How wide its cards are at the current text size.
    card: std::cell::Cell<f32>,
}

impl Shelf {
    /// What the viewer sees it called.
    pub(crate) fn name(&self) -> SharedString {
        self.called.clone().unwrap_or(self.title.into())
    }
}

impl Shelf {
    /// From the left edge of one card to that of the next.
    pub(crate) fn stride(&self) -> f32 {
        self.card.get() + GAP
    }

    /// How high its cards are, by the highest.
    fn height(&self, rem: Pixels) -> Pixels {
        let left = self.works.iter().any(|w| w.left_of_series.is_some());
        crate::ui::card::card_height(self.card.get(), rem, left)
    }

    /// How long the row is, from the first card to the end of the last.
    fn length(&self) -> f32 {
        (self.works.len() as f32 * self.stride() - GAP).max(0.)
    }

    /// Another text size: the cards are `width` wide. The one at the left
    /// stays there, unless that would push the chosen one out of view.
    fn size_cards(&self, width: f32) {
        let before = self.stride();
        let (left, room) = self.aimed();
        let shown = self.showing(left, room) == left;
        if self.card.replace(width) != width {
            let left = left / before * self.stride();
            self.jump_to(match shown {
                true => self.showing(left, room),
                false => left,
            });
        }
    }

    /// The left edge nearest to `left` with the whole chosen card in a
    /// viewport `room` wide.
    fn showing(&self, left: f32, room: f32) -> f32 {
        let card = self.selected as f32 * self.stride();
        let end = card + self.card.get();
        if card < left {
            card
        } else if end > left + room {
            end - room
        } else {
            left
        }
    }

    /// Left edge of the viewport and its width, in content pixels.
    pub(crate) fn viewport(&self) -> (f32, f32) {
        viewport(&self.scroll)
    }

    /// [`Self::viewport`] once the shelf has come to rest.
    fn aimed(&self) -> (f32, f32) {
        let left = -f32::from(self.glide.target(&self.scroll).x);
        (left, self.viewport().1)
    }

    fn offset_for(&self, left: f32) -> gpui::Point<gpui::Pixels> {
        let max = (self.length() - self.viewport().1).max(0.);
        point(px(-left.clamp(0., max)), px(0.))
    }

    fn scroll_to(&self, left: f32) {
        self.glide.aim(&self.scroll, self.offset_for(left));
    }

    /// The shelf held the cards of `before`: those in view stay where they
    /// are on screen. At its start it stays there, where what is new shows.
    fn hold(&self, before: &[Work]) {
        let (left, room) = self.viewport();
        if left <= 0.5 || room <= 0. {
            return;
        }
        let stride = self.stride();
        let placed = |works: &[Work]| -> Vec<_> {
            let at = |i: usize| i as f32 * stride;
            works
                .iter()
                .enumerate()
                .map(|(i, work)| (work.subject(), at(i), at(i) + self.card.get()))
                .collect()
        };
        let moved = crate::ui::hold::moved(&placed(before), &placed(&self.works), left, room);
        let to = self.offset_for(left + moved.unwrap_or(0.));
        let by = to - self.scroll.offset();
        self.scroll.set_offset(to);
        self.glide.shift(by);
    }

    /// At once, without gliding there.
    pub(crate) fn jump_to(&self, left: f32) {
        self.glide.stop();
        self.scroll.set_offset(self.offset_for(left));
    }

    /// Whether there is more to the left and to the right.
    fn more(&self) -> (bool, bool) {
        let (left, width) = self.aimed();
        let end = self.length();
        (left > 0.5, left + width < end - 0.5)
    }

    /// Scroll the least distance that shows the whole selected card.
    fn reveal(&self) {
        let (left, width) = self.aimed();
        if width <= 0. {
            return;
        }
        let shown = self.showing(left, width);
        if shown != left {
            self.scroll_to(shown);
        }
    }
}

/// What stands in for place `at` of `count`: itself if `find` still knows it,
/// or else the next one it does, or the one before.
fn nearest(count: usize, at: usize, find: impl FnMut(usize) -> Option<usize>) -> Option<usize> {
    let at = at.min(count);
    (at..count).chain((0..at).rev()).find_map(find)
}

/// The cards of `now` in the order the viewer sees them in, `shown`. What is
/// new comes after the card it follows in its own order.
fn in_place(shown: &[Work], now: Vec<Work>) -> Vec<Work> {
    let order: Vec<_> = now.iter().map(Work::subject).collect();
    let mut cards: std::collections::HashMap<_, Work> =
        now.into_iter().map(|w| (w.subject(), w)).collect();
    let mut placed: Vec<Work> = shown
        .iter()
        .filter_map(|w| cards.remove(&w.subject()))
        .collect();
    let mut after = None;
    for subject in order {
        if let Some(card) = cards.remove(&subject) {
            let before = after.and_then(|after| placed.iter().position(|w| w.subject() == after));
            placed.insert(before.map_or(0, |at| at + 1), card);
        }
        after = Some(subject);
    }
    placed
}

/// Left edge of a shelf's viewport and its width, in content pixels.
fn viewport(scroll: &ScrollHandle) -> (f32, f32) {
    (
        -f32::from(scroll.offset().x),
        f32::from(scroll.bounds().size.width),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Profiles,
    Home,
    Player,
    Settings,
    /// Adding a torrent, or correcting a saved title.
    Import,
    /// Catalog search and suggestions.
    Discover,
    /// A movie or series: details, episodes and sources.
    Title,
    /// Offline downloads.
    Downloads,
    /// Followed series, background work and disk space.
    Activity,
    /// Every keyboard shortcut.
    Shortcuts,
    /// What is known of the viewer's taste.
    Knowing,
}

/// Long-lived services the window uses.
pub struct Services {
    pub store: Store,
    pub credentials: Credentials,
    pub paths: Paths,
    pub config: Config,
    /// Catalog and source providers share one client.
    pub http: Arc<Http>,
    /// Generated cards for layout and scroll checks.
    pub samples: usize,
    pub artwork_delay: Duration,
    /// Following, notifications and preparation. None in timed runs and
    /// window tests.
    pub background: Option<Background>,
    /// The providers background work uses, updated when Settings change.
    pub live: Option<Arc<Live>>,
    /// Watch sync. None in timed runs and window tests.
    pub syncer: Option<crate::sync::Syncer>,
    /// New versions of Torflix, or why this copy cannot update itself.
    pub updater: Result<crate::updates::Updater, String>,
    /// Starting with Windows. None where that is not offered.
    pub startup: Option<crate::platform::startup::Startup>,
}

/// The active profile and what Home shows for it.
pub struct Active {
    pub profile: Profile,
    pub settings: ProfileSettings,
    pub saved: Saved,
    /// What `saved` shows, to tell the next reading from it.
    pub digest: u64,
}

/// What the window opens with, read before it appears.
pub struct Start {
    pub profiles: Vec<Profile>,
    pub device: DeviceSettings,
    /// Provider failures and cooldowns from earlier runs.
    pub health: Vec<Health>,
    pub active: Option<Active>,
}

impl Start {
    /// Load the profiles, choosing one if `preferred` names it (creating it
    /// if needed) or if only one exists. Otherwise the picker opens.
    pub fn load(store: &Store, preferred: Option<String>) -> Reply<Self> {
        store.run(move |r| {
            let mut profiles = r.profiles()?;
            let chosen = match preferred {
                Some(name) => {
                    let wanted = torflix_core::model::profile_name(&name)
                        .map_err(|e| anyhow::anyhow!("--profile: {e}"))?;
                    match profiles
                        .iter()
                        .find(|p| p.name.eq_ignore_ascii_case(&wanted))
                    {
                        Some(profile) => Some(profile.clone()),
                        None => {
                            let profile = r.create_profile(&wanted)?;
                            profiles.push(profile.clone());
                            Some(profile)
                        }
                    }
                }
                None if profiles.len() == 1 => Some(profiles[0].clone()),
                None => None,
            };
            let active = match chosen {
                Some(profile) => Some(load_active(r, profile, false)?),
                None => None,
            };
            Ok(Self {
                profiles,
                device: r.device_settings()?,
                health: r.health()?,
                active,
            })
        })
    }
}

/// With whether a `fullscreen` app holds background transfers now.
pub(crate) fn load_active(
    r: &torflix_store::Repo,
    profile: Profile,
    fullscreen: bool,
) -> anyhow::Result<Active> {
    r.use_profile(profile.id)?;
    let saved = load_saved(r, profile.id, fullscreen)?;
    Ok(Active {
        settings: r.profile_settings(profile.id)?,
        digest: saved.digest(),
        saved,
        profile,
    })
}

pub(crate) fn load_saved(
    r: &torflix_store::Repo,
    profile: ProfileId,
    fullscreen: bool,
) -> anyhow::Result<Saved> {
    let mut saved = Saved {
        continuing: r.continue_watching(profile, CONTINUING)?,
        library: r.library(profile)?,
        titles: r.work_titles()?,
        ..Default::default()
    };
    let settings = r.profile_settings(profile)?;
    crate::ui::suggestions::load(
        r,
        profile,
        &settings,
        &mut saved,
        fullscreen,
        crate::ui::status::now_ms(),
    )?;
    Ok(saved)
}

impl Page {
    /// The next episode's offer has a place here, when an episode started
    /// from this page ends.
    pub(crate) fn takes_offer(self) -> bool {
        matches!(
            self,
            Self::Home | Self::Title | Self::Discover | Self::Activity | Self::Downloads
        )
    }
}

/// One reading of Home at a time: whatever is asked during it is answered
/// by one more after it.
#[derive(Default)]
pub(crate) struct Reading {
    pub(crate) on: bool,
    #[cfg(test)]
    times: usize,
    /// How often the shelves were filled from one.
    #[cfg(test)]
    applied: usize,
    again: bool,
    /// How often Home was asked to be read.
    asked: u64,
    /// The card to select after the next one, for the profile that asked.
    select: Option<(ProfileId, u64)>,
    /// What the shelves show, by its digest, and whether its cards were held
    /// in their places. None once something else filled the shelves.
    pub(crate) shown: Option<(u64, bool)>,
}

/// Background work tells of each thing it did, dozens at once after a start.
/// The first is shown at once, and those within [`NEWS`] of it together.
#[derive(Default)]
pub(crate) struct News {
    pub settling: bool,
    pub more: bool,
    /// Some of it is of the library, which other pages play from too: it is
    /// read again whatever page is up when the news is shown.
    pub library: bool,
    /// Some is of downloads, which are started from the list as it is read.
    pub downloads: bool,
}

/// How long news from the background is gathered.
pub(crate) const NEWS: Duration = Duration::from_millis(400);

/// What to do once the running session has saved its last checkpoint.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterStop {
    Return,
    Switch(ProfileId),
    Quit,
    /// Play the episode after the one that stopped.
    Next,
    /// Open the same title again, from the source it was given.
    Again,
    /// Play the title chosen while this one played.
    Other,
}

/// Something that did not work, told in a plain sentence with the one
/// action that mends it beside it, and what the engine said on request.
pub(crate) struct Failure {
    /// The notice it belongs to: another notice replaces it.
    pub notice: SharedString,
    pub retry: Retry,
    /// What the engine said, shown on request.
    pub detail: String,
    pub open: bool,
}

/// The action beside a failure.
#[derive(Clone)]
pub(crate) enum Retry {
    /// Play this card again.
    Play(u64),
    /// Search the catalog again.
    Search,
    /// Browse this genre again.
    Genre(String),
    /// Play the file of this finished download again.
    Download(i64),
    /// Open this magnet link or torrent file again.
    Import(String),
    /// Open this search result again, playing it if Play was pressed.
    OpenHit(Box<torflix_providers::tmdb::Hit>, bool),
    /// Open the title page of this card again, or play it.
    OpenCard(Box<crate::ui::library::Open>, bool),
    /// Save what the Add page has chosen again.
    SaveImport,
    /// Save the corrected title again.
    SaveTitle,
    /// Read the page and the library again.
    Reload,
    /// This address, in the viewer's browser.
    Browser(String),
    /// The TMDB token, in Settings.
    Accounts,
    /// The Downloads page: what holds the download up is told there.
    Downloads,
    /// No failure: play the file just added.
    Added(u64),
    /// No failure: play the first of the files just added, or show them.
    AddedSeveral(u64),
    /// The files just added, on Home, from this card.
    ShowHome(u64),
    /// Nothing to try again: what went wrong, and its details.
    Nothing,
}

pub struct Shell {
    pub(crate) shelves: Vec<Shelf>,
    pub(crate) current: usize,
    pub(crate) page: Page,
    pub(crate) session: Option<Session>,
    pub(crate) posters: Posters,
    pub(crate) notice: SharedString,
    /// A failed play, while its notice is up: what Try again plays and
    /// the engine's own words, behind Details.
    pub(crate) failure: Option<Failure>,
    pub(crate) player_focus: FocusHandle,
    /// The bar's first and last controls, where Tab and Shift+Tab land when
    /// the bar was hidden.
    pub(crate) bar_ends: (FocusHandle, FocusHandle),
    /// The volume slider, which takes the keys from Tab like a button.
    pub(crate) volume_focus: FocusHandle,
    /// The native surface libmpv presents into, or why there is none.
    pub(crate) video: Result<Rc<video::Host>, String>,
    /// The side panel open on the player page.
    pub(crate) panel: Option<crate::ui::controls::Panel>,
    /// After a key press the control bar shows until this moment.
    pub(crate) bar_until: Option<Instant>,
    pub(crate) bar_task: Option<Task<()>>,
    /// The player's pointer, seek bar and cursor state.
    pub(crate) chrome: crate::ui::controls::Chrome,
    /// Pages to return to, most recent last.
    pub(crate) history: Vec<Page>,
    /// The open context menu.
    pub(crate) menu: Option<crate::ui::menu::Menu>,
    /// The menu as it was last drawn, and once closed, while it fades.
    pub(crate) menu_was: Option<crate::ui::menu::MenuFace>,
    pub(crate) menu_gone: Option<(crate::ui::menu::MenuFace, gpui::Task<()>)>,
    /// The line of notice as it was last drawn, on which page, and once
    /// cleared, while it leaves.
    pub(crate) notice_was: Option<(SharedString, Page, bool)>,
    pub(crate) notice_gone: Option<(SharedString, bool, gpui::Task<()>)>,
    /// The finished download whose own file was asked for, where its title
    /// plays from another source by now.
    pub(crate) copy_played: Option<i64>,
    /// The finished download whose own file what plays was asked to be.
    pub(crate) copy_asked: Option<i64>,
    pub(crate) notice_height: std::rc::Rc<std::cell::Cell<gpui::Pixels>>,
    /// Where cards, results and episodes were last laid out, so a menu
    /// opened from the keyboard appears beside the selected one.
    pub(crate) card_bounds: crate::ui::style::Laid,
    pub(crate) window_size: gpui::Size<gpui::Pixels>,
    pub(crate) page_scroll: ScrollHandle,
    pub(crate) page_glide: Rc<crate::ui::motion::Glide>,
    page_hold: crate::ui::hold::Hold,
    /// Home came up with its cards in their own order, and the viewer is
    /// looking at them: what changes since leaves them where they are.
    pub(crate) arranged: bool,
    /// Home was opened from its tab and nothing was chosen on it since: once
    /// its cards are in order, the first of each shelf is the chosen one.
    fresh_visit: bool,
    /// Home being read again, and what was asked meanwhile.
    pub(crate) reading: Reading,
    /// News from background work that is still coming in.
    pub(crate) news: News,
    /// The page shown last, the title it was of, and how many times either
    /// changed: each change eases the new page in.
    page_shown: (Page, Option<torflix_store::CatalogId>, usize),
    /// Where the bar at the top of the page ends.
    pub(crate) header_bottom: Rc<std::cell::Cell<gpui::Pixels>>,
    pub(crate) store: Store,
    pub(crate) credentials: Credentials,
    pub(crate) paths: Paths,
    pub(crate) config: Config,
    pub(crate) samples: usize,
    pub(crate) http: Arc<Http>,
    /// Provider health by provider key.
    pub(crate) health: HashMap<String, Health>,
    pub(crate) discover: DiscoverPage,
    pub(crate) profiles: Vec<Profile>,
    pub(crate) profile: Option<Profile>,
    pub(crate) settings: ProfileSettings,
    pub(crate) device: DeviceSettings,
    pub(crate) picker: Picker,
    pub(crate) settings_page: SettingsPage,
    pub(crate) import: ImportPage,
    pub(crate) knowing: crate::ui::knowing::KnowingPage,
    pub(crate) downloads: DownloadsPage,
    pub(crate) after_stop: AfterStop,
    pub(crate) quitting: bool,
    /// Background work coming to its end, once Torflix quits.
    stopping: Option<Task<()>>,
    /// Quit when this session ends: the probe's timed runs use it.
    pub(crate) quit_after_play: bool,
    /// Fullscreen kept with no player while the next episode's page finds
    /// it a source. Given back when that ends without playing.
    pub(crate) next_fullscreen: bool,
    /// An episode ended into the next one: the player stays on screen,
    /// saying so, while the next is found, rather than the page it was
    /// started from showing for a moment.
    pub(crate) handoff: bool,
    /// When Play was pressed for what opens now, and what counts from it.
    pub(crate) asked: Option<crate::ui::playback::Asked>,
    /// Counts the openings: what was asked for one never starts another.
    pub(crate) openings: u64,
    /// Play was pressed on a title whose source its page must find first:
    /// the player's opening card holds the screen, named so, until it plays
    /// or the page shows why it cannot. None for the next episode's handoff.
    pub(crate) holding: Option<SharedString>,
    /// The next episode's name while its handoff lasts, as the bar's Next
    /// button had it.
    pub(crate) next_up: Option<String>,
    /// An episode ended on the whole screen and the next one waits for a
    /// press there: the profile and what ended.
    pub(crate) next_asks: Option<(torflix_core::ProfileId, torflix_core::WorkId)>,
    /// The hold began on the title page's own Play: stopping it stays on
    /// that page.
    pub(crate) hold_here: bool,
    /// What an input method is composing in the focused field, in UTF-16.
    pub(crate) composing: Option<(FocusHandle, std::ops::Range<usize>)>,
    /// A field left this key to the platform to make text of: the pages
    /// around it do not take it as a shortcut.
    pub(crate) deferred: bool,
    pub(crate) started: Instant,
    /// When the next episode of a series on Home airs.
    airs: Option<i64>,
    /// Series to offer following of, by name, the one played last first.
    pub(crate) follow_offers: Vec<(torflix_store::CatalogId, String)>,
    /// The finished title to ask a rating of.
    pub(crate) unrated: Option<torflix_store::Unrated>,
    /// The last one Home was read with, in front of the viewer.
    unrated_seen: Option<torflix_store::Unrated>,
    /// When a digit last answered that.
    pub(crate) digit_rated: Option<Instant>,
    /// Follow, and the no of either question Home asks.
    pub(crate) question_buttons: [FocusHandle; 2],
    pub(crate) bench: Option<Bench>,
    /// How often the window was drawn.
    pub(crate) drawn: u64,
    /// The card being played starts from its beginning, not where it was
    /// left. Read, and forgotten, as its session starts.
    pub(crate) from_start: bool,
    /// Chosen while another title plays: it opens once that one stopped,
    /// from its beginning if asked.
    pub(crate) play_after: Option<(Work, bool)>,
    /// The title that opens next starts muted, as the one before it was.
    pub(crate) muted: bool,
    /// Motion follows the system's setting: not in timed runs and tests.
    follows_motion: bool,
    pub(crate) background: Option<Background>,
    pub(crate) live: Option<Arc<Live>>,
    pub(crate) syncer: Option<crate::sync::Syncer>,
    pub(crate) updater: Option<crate::updates::Updater>,
    pub(crate) startup: Option<crate::platform::startup::Startup>,
    /// What Settings shows about updates.
    pub(crate) update: crate::updates::Status,
    /// The viewer chose to install the staged update: install it on quit
    /// and start Torflix again.
    pub(crate) restart_after_quit: bool,
    /// A version downloaded before this start, offered on Home until the
    /// viewer installs or skips it.
    pub(crate) update_offer: Option<String>,
    /// The offer's place in Tab order, before the welcome and the shelves.
    pub(crate) update_offer_focus: FocusHandle,
    /// Its Install and Skip.
    pub(crate) update_offer_buttons: [FocusHandle; 2],
    pub(crate) activity: crate::ui::activity::ActivityPage,
    /// The tray icon, whose menu shows whether background work is paused.
    pub tray: Option<Rc<crate::platform::tray::Tray>>,
    /// The system's media session: media keys and the now-playing overlay.
    pub media: Option<crate::platform::media::Media>,
    /// Asks TMDB whether a token works before Settings keeps it.
    pub(crate) check_token: crate::ui::settings::CheckToken,
    /// Searches the catalog for Discover.
    pub(crate) search_catalog: crate::ui::discover::SearchCatalog,
    /// Looks up the title a saved one is matched to.
    pub(crate) look_up_catalog: crate::ui::matching::LookUp,
    pub(crate) check_indexer: crate::ui::source_settings::CheckIndexer,
    pub(crate) read_indexers: crate::ui::source_settings::ReadIndexers,
    /// Lists a genre's popular titles for Discover.
    pub(crate) browse_catalog: crate::ui::discover::BrowseCatalog,
    /// Reads what a season's episodes are about, for a series' page.
    pub(crate) season_notes: crate::ui::discover::SeasonNotes,
    /// Reads the trailers of a title that was saved without them.
    pub(crate) read_videos: crate::ui::trailer::ReadVideos,
    /// Takes a picture for the seek bar.
    pub(crate) take_picture: crate::ui::preview::TakePicture,
    /// Looks for black bars in what plays.
    pub(crate) find_bars: crate::ui::bars::FindBars,
    /// The pictures it has of what plays.
    pub(crate) previews: crate::ui::preview::Previews,
    /// Suggestions are being made.
    pub(crate) suggesting: bool,
    /// The history changed while they were being made.
    pub(crate) suggest_again: bool,
    /// What they were made from, and with what.
    pub(crate) taste: crate::ui::suggestions::Tasting,
    /// The active profile's ratings, and what it saw elsewhere or stopped.
    pub(crate) marks: crate::ui::taste::Marks,
    /// What the open rating menu is about.
    pub(crate) rating: Option<crate::ui::taste::Rated>,
    /// A title just finished, and the words that asked how it was: Y rates
    /// it while they show.
    pub(crate) rating_asked: Option<(crate::ui::taste::Rated, SharedString)>,
    /// The active profile's favorites.
    pub(crate) favorites: std::collections::HashSet<torflix_core::policy::suggest::Key>,
    /// The titles it keeps for later.
    pub(crate) watchlist: std::collections::HashSet<torflix_core::policy::suggest::Key>,
    /// The suggestion the open menu turns down.
    pub(crate) turning_down: Option<torflix_store::TitleRef>,
    /// Suggestions turned down this session and why, last first out, for U.
    pub(crate) turned_down: Vec<(torflix_store::TitleRef, crate::ui::taste::TurnDown)>,
    /// Home's suggestions, which Discover lists before a search.
    /// The suggestions Discover shows: all, or those its filter keeps.
    pub(crate) suggested: Vec<Work>,
    /// Every suggestion.
    pub(crate) all_suggested: Vec<Work>,
    /// A new profile is choosing what it likes.
    pub(crate) welcome: Option<crate::ui::welcome::Welcome>,
    /// The next episode's countdown, or its offer.
    pub(crate) autoplay: Option<crate::ui::autoplay::Countdown>,
    pub(crate) help_focus: FocusHandle,
    /// The shortcuts page's scroll, for the arrow and page keys.
    pub(crate) help_scroll: gpui::ScrollHandle,
    /// Plays sessions with no libmpv behind them, for tests.
    #[cfg(test)]
    pub(crate) fake_player: Option<std::sync::mpsc::Sender<torflix_player::Action>>,
}

impl Shell {
    pub fn new(
        services: Services,
        start: Start,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let video = video::Host::new(window, cx).map(Rc::new);
        if let Err(error) = &video {
            log::warn!("No video surface: {error}");
        }
        let Services {
            store,
            credentials,
            paths,
            config,
            http,
            samples,
            artwork_delay,
            background,
            live,
            syncer,
            updater,
            startup,
        } = services;
        let (updater, update) = match updater {
            Ok(updater) => (
                Some(updater),
                crate::updates::Status::Idle { checked_ms: None },
            ),
            Err(why) => (None, crate::updates::Status::Unavailable(why)),
        };
        let settings_page = SettingsPage::new(&credentials, cx);
        let mut shell = Self {
            shelves: Vec::new(),
            current: 0,
            page: Page::Profiles,
            session: None,
            posters: {
                let mut posters = Posters::new(artwork_delay)
                    .with_artwork(paths.cache.join("artwork"))
                    .painting(samples > 0);
                if credentials.has(crate::ui::settings::TMDB) {
                    posters.set_fetch(Some(http.clone()));
                }
                posters
            },
            notice: SharedString::default(),
            failure: None,
            player_focus: cx.focus_handle(),
            bar_ends: (
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ),
            volume_focus: cx.focus_handle().tab_stop(true),
            video,
            panel: None,
            bar_until: None,
            bar_task: None,
            chrome: Default::default(),
            history: Vec::new(),
            menu: None,
            menu_was: None,
            menu_gone: None,
            notice_was: None,
            notice_gone: None,
            copy_played: None,
            copy_asked: None,
            notice_height: Default::default(),
            card_bounds: Default::default(),
            window_size: Default::default(),
            page_scroll: ScrollHandle::new(),
            page_glide: Default::default(),
            page_hold: Default::default(),
            arranged: false,
            fresh_visit: false,
            reading: Reading::default(),
            news: News::default(),
            page_shown: (Page::Home, None, 0),
            header_bottom: Default::default(),
            store,
            credentials,
            paths,
            config,
            samples,
            http,
            health: start
                .health
                .into_iter()
                .map(|h| (h.provider.clone(), h))
                .collect(),
            discover: DiscoverPage::new(cx),
            profiles: start.profiles,
            profile: None,
            settings: ProfileSettings::default(),
            device: start.device,
            picker: Picker::new(cx),
            settings_page,
            import: ImportPage::new(cx),
            knowing: crate::ui::knowing::KnowingPage::new(cx),
            downloads: DownloadsPage::new(cx),
            after_stop: AfterStop::Return,
            quitting: false,
            stopping: None,
            quit_after_play: false,
            next_fullscreen: false,
            handoff: false,
            asked: None,
            holding: None,
            hold_here: false,
            openings: 0,
            next_up: None,
            next_asks: None,
            composing: None,
            deferred: false,
            started: Instant::now(),
            airs: None,
            follow_offers: Vec::new(),
            unrated: None,
            unrated_seen: None,
            digit_rated: None,
            question_buttons: [(); 2].map(|_| cx.focus_handle().tab_stop(true)),
            bench: None,
            drawn: 0,
            follows_motion: false,
            from_start: false,
            play_after: None,
            muted: false,
            background,
            live,
            syncer,
            updater,
            startup,
            update,
            restart_after_quit: false,
            update_offer: None,
            update_offer_focus: cx.focus_handle().tab_stop(true).tab_index(-2),
            update_offer_buttons: [cx.focus_handle(), cx.focus_handle()],
            activity: crate::ui::activity::ActivityPage::new(cx),
            tray: None,
            media: None,
            check_token: crate::ui::settings::check_token,
            search_catalog: crate::ui::discover::search_catalog,
            look_up_catalog: crate::ui::discover::look_up_catalog,
            check_indexer: crate::ui::source_settings::check_indexer,
            read_indexers: crate::ui::source_settings::read_indexers,
            browse_catalog: crate::ui::discover::browse_catalog,
            season_notes: crate::ui::discover::season_notes,
            read_videos: crate::ui::trailer::read_videos,
            take_picture: crate::ui::preview::take_picture,
            find_bars: crate::ui::bars::find_bars,
            previews: Default::default(),
            suggesting: false,
            suggest_again: false,
            taste: Default::default(),
            marks: Default::default(),
            rating: None,
            rating_asked: None,
            favorites: Default::default(),
            watchlist: Default::default(),
            turning_down: None,
            turned_down: Vec::new(),
            suggested: Vec::new(),
            all_suggested: Vec::new(),
            welcome: None,
            autoplay: None,
            help_focus: cx.focus_handle(),
            help_scroll: gpui::ScrollHandle::new(),
            #[cfg(test)]
            fake_player: None,
        };
        match start.active {
            Some(active) => shell.apply_active(active, None, window, cx),
            None => shell.show_profiles(window, cx),
        }
        // Interrupted downloads continue, and missing drives are noticed.
        shell.check_downloads(true, cx);
        shell.listen_background(window, cx);
        shell.listen_sync(window, cx);
        shell.listen_updates(window, cx);
        shell.follow_the_day(window, cx);
        shell.follow_programs(cx);
        // A control with the keys can go while they are on it (the card
        // over a stalled picture, once it plays): the player keeps them.
        cx.on_focus_lost(window, |this, window, cx| {
            if this.page == Page::Player || this.finding_next() {
                this.player_focus.focus(window, cx);
            } else if matches!(this.page, Page::Activity | Page::Home) {
                // A row that went, or is at another episode, or a button of
                // a lead that changed: the page has the keys, not nothing.
                this.restore_focus(window, cx);
            }
        })
        .detach();
        shell
    }

    /// Keep still when the system asks apps to, also once that setting
    /// changes while the window is in the background.
    ///
    /// Read at every frame too, so a change made while Torflix stays the
    /// active window holds from the next thing that would move.
    pub fn follow_reduced_motion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follows_motion = self.bench.is_none();
        cx.observe_window_activation(window, |this, _, cx| this.read_reduced_motion(cx))
            .detach();
    }

    fn read_reduced_motion(&self, cx: &mut Context<Self>) {
        if !self.follows_motion {
            return;
        }
        let reduced = crate::platform::motion::reduced();
        if reduced != cx.reduce_motion() {
            cx.set_reduce_motion(reduced);
        }
    }

    /// Hand linked profiles' credentials to watch sync, then apply what it
    /// reports: Home reloads when a sync changed the active profile's
    /// progress, and Settings shows the latest status.
    fn listen_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(events) = self.syncer.as_ref().map(crate::sync::Syncer::events) else {
            return;
        };
        // Back at this computer, what was watched on another is wanted now.
        cx.observe_window_activation(window, |this, window, _| {
            if window.is_window_active() {
                this.sync_command(crate::sync::Command::Look);
            }
        })
        .detach();
        let links = self.store.run(|r| r.sync_links());
        cx.spawn_in(window, async move |this, cx| {
            match links.await {
                Ok(links) => {
                    let _ = this.update(cx, |shell, _| {
                        for link in links {
                            let name = crate::sync::credential_name(&link.space, link.device);
                            if let Some(credential) = shell.credentials.get(&name) {
                                shell.sync_command(crate::sync::Command::Credential(
                                    link.profile,
                                    Some(credential),
                                ));
                            }
                        }
                    });
                }
                Err(e) => log::warn!("Cannot read sync links: {e:#}"),
            }
            while let Ok(synced) = events.recv().await {
                let applied =
                    this.update_in(cx, |shell, window, cx| shell.synced(synced, window, cx));
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The pages count the days to what airs and the episodes that aired, and
    /// Torflix stays open for days: once the viewer's day is another one, or
    /// an episode of a series they show airs, they are read again. The time is
    /// looked at every minute, since the computer may sleep past midnight or
    /// its clock be set.
    fn follow_the_day(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::ui::status::{now_ms, to_midnight, today};
        const LOOK: Duration = Duration::from_secs(60);
        let mut shown = today(now_ms());
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let wait = to_midnight(now_ms()).unwrap_or(LOOK).min(LOOK);
                cx.background_executor().timer(wait).await;
                let now = now_ms();
                let moved = std::mem::replace(&mut shown, today(now)) != today(now);
                let applied = this.update_in(cx, |shell, window, cx| {
                    let title = shell.discover.title.as_mut();
                    let open = title.and_then(|view| view.following.airs.take_if(|at| *at <= now));
                    let aired = open.or(shell.airs.take_if(|at| *at <= now)).is_some();
                    if !moved && !aired {
                        return;
                    }
                    if shell.page != Page::Home {
                        shell.refresh(None, window, cx);
                    }
                    shell.background_changed(window, cx);
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Show what the update worker reports.
    fn listen_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(events) = self.updater.as_ref().map(crate::updates::Updater::events) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let mut first = true;
            while let Ok(status) = events.recv().await {
                let applied = this.update(cx, |shell, cx| {
                    shell.update_status(status, std::mem::take(&mut first), cx);
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The worker's first report says whether a package was waiting when
    /// Torflix started: that one is offered on Home. Later downloads wait
    /// for Settings or the next start.
    pub(crate) fn update_status(
        &mut self,
        status: crate::updates::Status,
        first: bool,
        cx: &mut Context<Self>,
    ) {
        match &status {
            crate::updates::Status::Ready(staged) if first => {
                self.update_offer = Some(staged.version.clone());
                cx.notify();
            }
            crate::updates::Status::Ready(_) => {}
            _ => {
                if self.update_offer.take().is_some() {
                    cx.notify();
                }
            }
        }
        self.update = status;
        if self.page == Page::Settings {
            cx.notify();
        }
    }

    /// A sync pass finished.
    pub(crate) fn synced(
        &mut self,
        synced: crate::sync::Synced,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if synced.changed {
            // What another device follows is followed here, or no longer,
            // and what was watched there need not be made ready here.
            self.background(crate::background::Command::Reconcile);
        }
        if self.profile.as_ref().map(|p| p.id) != Some(synced.profile) {
            return;
        }
        if synced.changed {
            self.reload_settings(cx);
            self.refresh(None, window, cx);
            self.load_marks(cx);
            self.refresh_suggestions(window, cx);
            self.load_following(cx);
            if self.page == Page::Activity {
                self.reload_activity(false, cx);
            }
        }
        self.sync_over();
        if self.page == Page::Settings {
            self.reload_sync(window, cx);
        }
    }

    /// Apply what background work reports.
    fn listen_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(events) = self.background.as_ref().map(Background::events) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let applied = this.update_in(cx, |shell, window, cx| match event {
                    BackgroundEvent::Changed => shell.background_changed(window, cx),
                    BackgroundEvent::Library(_) => {
                        shell.news.library = true;
                        shell.background_changed(window, cx);
                    }
                    BackgroundEvent::Downloads => {
                        shell.news.downloads = true;
                        shell.background_changed(window, cx);
                    }
                    BackgroundEvent::Progress {
                        info_hash,
                        file,
                        done,
                        total,
                        rate_bps,
                    } => {
                        shell
                            .activity
                            .progress(info_hash, file, done, total, rate_bps);
                        if shell.page == Page::Activity {
                            cx.notify();
                        }
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Tell background work something changed.
    pub(crate) fn background(&self, command: BackgroundCommand) {
        if let Some(background) = &self.background {
            background.send(command);
        }
    }

    /// A fullscreen app holds background transfers.
    pub(crate) fn held_by_fullscreen(&self) -> bool {
        (self.background.as_ref()).is_some_and(Background::held_by_fullscreen)
    }

    /// Play the card for `work` and quit when it ends, as the earlier
    /// probes did. Exits with status 1 if there is no such card.
    pub fn play_work(&mut self, work: WorkId, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_after_play = true;
        match self.card(work.0 as u64) {
            Some(card) => self.play_card(&card, window, cx),
            None => {
                log::error!("--play: no card plays work {}", work.0);
                std::process::exit(1);
            }
        }
    }

    /// Replace the shelves. News leaves the viewer where they are: the
    /// selection stays on its card, or on the one that takes its place when
    /// it leaves the shelf, and nothing scrolls. Only `select` goes to a card.
    pub(crate) fn set_shelves(
        &mut self,
        data: Vec<ShelfData>,
        select: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // News from the background, with the keys on a tab or a button: they
        // stay there, and the shelves only take their new places.
        let elsewhere = select.is_none() && self.off_shelves(window, cx);
        let keep = select.is_none() && self.holds_places(window);
        self.arranged = self.page == Page::Home;
        self.reading.shown = None;
        let fresh = std::mem::take(&mut self.fresh_visit);
        let titles: Vec<&'static str> = self.shelves.iter().map(|s| s.title).collect();
        // A refresh while the viewer chooses genres leaves the keys there, and
        // the page where it is.
        let welcoming = self
            .welcome
            .as_ref()
            .is_some_and(|w| w.focus.is_focused(window));
        // A shelf that was there keeps its place: news from the background
        // does not send one the viewer has paged along back to its start.
        let mut before = std::mem::take(&mut self.shelves);
        self.shelves = data
            .into_iter()
            .enumerate()
            .map(|(i, data)| {
                let old = before
                    .iter()
                    .position(|s| s.title == data.title)
                    .map(|at| before.swap_remove(at));
                let was = old.as_ref().map_or(&[][..], |s| &s.works);
                let works = match keep {
                    true => in_place(was, data.works),
                    false => data.works,
                };
                let selected = old
                    .as_ref()
                    .filter(|_| !fresh)
                    .and_then(|s| {
                        nearest(was.len(), s.selected, |at| {
                            works.iter().position(|w| w.subject() == was[at].subject())
                        })
                    })
                    .unwrap_or(0);
                let card = match &old {
                    Some(shelf) => shelf.card.get(),
                    None => crate::ui::card::card_width(window.rem_size()),
                };
                let (scroll, glide, was) = old
                    .map(|s| (s.scroll, s.glide, s.works))
                    .unwrap_or_default();
                let shelf = Shelf {
                    title: data.title,
                    called: data.called,
                    works,
                    folded: data.folded,
                    selected,
                    scroll,
                    glide,
                    focus: cx.focus_handle().tab_stop(true).tab_index(i as isize),
                    card: std::cell::Cell::new(card),
                };
                shelf.hold(&was);
                shelf
            })
            .collect();
        let current = nearest(titles.len(), self.current, |at| {
            self.shelves.iter().position(|s| s.title == titles[at])
        });
        self.current = current.filter(|_| !fresh).unwrap_or(0);
        let found = select.and_then(|id| self.find(id));
        if self.page == Page::Home && !elsewhere && !welcoming {
            match found {
                Some((shelf, item)) => self.select(shelf, item, window, cx),
                None => self.focus_shelf(window, cx),
            }
        } else if let Some((shelf, item)) = found {
            // Keep the selection without taking focus from another page.
            self.current = shelf;
            self.shelves[shelf].selected = item;
        }
        cx.notify();
    }

    /// The shelf and position of a card.
    pub(crate) fn find(&self, card: u64) -> Option<(usize, usize)> {
        self.shelves.iter().enumerate().find_map(|(s, shelf)| {
            let item = shelf.works.iter().position(|w| w.id == card)?;
            Some((s, item))
        })
    }

    /// A card to change where it is, such as by live progress. Home no
    /// longer shows what was read, so the next reading fills it, also one
    /// that finds nothing new.
    pub(crate) fn card_mut(&mut self, card: u64) -> Option<&mut Work> {
        let (shelf, item) = self.find(card)?;
        self.reading.shown = None;
        Some(&mut self.shelves[shelf].works[item])
    }

    /// Something on Home other than a shelf has the keys: a tab or button
    /// in the bar, or one of the page's own controls.
    fn off_shelves(&self, window: &Window, cx: &App) -> bool {
        let Some(focused) = window.focused(cx) else {
            return false;
        };
        let welcome = self.welcome.as_ref().map(|w| &w.focus);
        !self.shelves.iter().any(|s| s.focus == focused)
            && focused != self.update_offer_focus
            && welcome != Some(&focused)
    }

    /// Tab can land on a shelf without choosing it: the arrows then move
    /// in the shelf that shows the ring.
    fn follow_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let focused = window.focused(cx);
        if let Some(i) = self
            .shelves
            .iter()
            .position(|s| Some(&s.focus) == focused.as_ref())
        {
            self.current = i;
        } else if self.question_buttons.iter().any(|b| b.is_focused(window)) {
            // Enter must not answer a question that is scrolled away.
            self.show_question();
        }
        cx.notify();
    }

    /// Left and Right among the tabs and buttons above the shelves; they
    /// stop at either end rather than drop into a shelf.
    fn along_bar(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = window.focused(cx) else {
            return;
        };
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        if !self.off_shelves(window, cx) {
            from.focus(window, cx);
        }
        self.follow_focus(window, cx);
    }

    pub(crate) fn focus_shelf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(shelf) = self.shelves.get(self.current) {
            shelf.focus.focus(window, cx);
        }
    }

    pub(crate) fn apply_active(
        &mut self,
        active: Active,
        select: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.profiles.iter().any(|p| p.id == active.profile.id) {
            self.profiles.push(active.profile.clone());
        }
        self.settings = active.settings;
        if let Some(background) = &self.background {
            background.set_profile(Some(active.profile.id));
        }
        let switched = self.profile.as_ref().map(|p| p.id) != Some(active.profile.id);
        self.profile = Some(active.profile);
        self.history.clear();
        self.page = Page::Home;
        self.arranged = false;
        if switched {
            // Another profile's Home is a new visit.
            self.shelves.clear();
            self.current = 0;
            self.page_glide.stop();
            self.page_scroll.set_offset(gpui::Point::default());
            self.turned_down.clear();
            // Its suggestions are found as they were left, as at a start.
            self.taste.stamp = None;
            self.knowing.reset();
            self.autoplay = None;
            // Another profile's genre choice and title page are not this one's.
            self.welcome = None;
            self.discover.title = None;
            // Lookups and searches started for the other profile are dropped.
            self.discover.generation += 1;
            self.discover.search_generation += 1;
            self.discover.searching = false;
            self.discover.status = SharedString::default();
            self.settings_page.sync.reset();
            self.settings_page.taste.reset();
        }
        self.apply_saved(&active.saved, select, window, cx);
        self.shows(active.digest, false);
        self.focus_shelf(window, cx);
        if self.welcome.is_some() {
            self.focus_welcome(window, cx);
        }
        self.load_marks(cx);
        self.activity.unread = 0;
        self.count_unread(cx);
        self.refresh_suggestions(window, cx);
    }

    /// Show what was loaded for the active profile.
    fn apply_saved(
        &mut self,
        saved: &Saved,
        select: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        {
            self.reading.applied += 1;
        }
        // A title leaves the watchlist by itself once it is watched.
        self.watchlist = saved
            .watchlist
            .iter()
            .filter_map(|card| Some(card.open.as_ref()?.title.key()))
            .collect();
        self.marks.stopped = saved.stopped.clone();
        self.airs = saved.airs;
        self.follow_offers = saved.follow_offers.clone();
        self.unrated = saved.unrated.clone();
        self.all_suggested = saved.recommended.clone();
        self.filter_results();
        // Generated sample shelves are for layout checks, not a profile.
        match (saved.fresh && self.samples == 0, &self.welcome) {
            (true, None) => self.welcome = Some(crate::ui::welcome::Welcome::new(cx)),
            (false, Some(_)) => self.welcome = None,
            _ => {}
        }
        let data = library::shelves(saved, self.samples);
        self.set_shelves(data, select, window, cx);
        // Back from playing, with a title to ask about that was not asked
        // about yet: Home is at its top, where the question is, with a card
        // chosen that is in sight too.
        if self.page == Page::Home && self.unrated != self.unrated_seen {
            self.unrated_seen = self.unrated.clone();
            if select.is_some() && self.unrated.is_some() {
                let first = self.shelves.first().map_or(0, |shelf| shelf.selected);
                self.select(0, first, window, cx);
                self.show_question();
            }
        }
        // The playing title's card shows live progress, not its last
        // checkpoint.
        if let Some(session) = &self.session {
            let (card, time, duration) = (session.card, session.state.time, session.state.duration);
            for work in self
                .shelves
                .iter_mut()
                .flat_map(|s| s.works.iter_mut())
                .filter(|w| w.id == card)
            {
                if let Some(time) = time {
                    work.played = time;
                }
                if duration.is_some() {
                    work.duration = duration;
                }
            }
        }
    }

    /// Reload Home from the database, then select `card` if given.
    pub(crate) fn refresh(
        &mut self,
        card: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        self.reading.asked += 1;
        if self.reading.on {
            self.reading.again = true;
            if let Some(card) = card {
                self.reading.select = Some((profile, card));
            }
            return;
        }
        self.reading.on = true;
        #[cfg(test)]
        {
            self.reading.times += 1;
        }
        let fullscreen = self.held_by_fullscreen();
        let reply = self.store.run(move |r| {
            let saved = load_saved(r, profile, fullscreen)?;
            Ok((saved.digest(), saved))
        });
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.reading.on = false;
                let current = shell.profile.as_ref().map(|p| p.id);
                match saved {
                    // The profile may have changed while this was loading.
                    Ok((digest, saved)) if current == Some(profile) => {
                        // Also where nothing shown changed: the minute's look
                        // takes the time once it passed.
                        shell.airs = saved.airs;
                        if card.is_some() || !shell.shows_already(digest, window) {
                            let held = card.is_none() && shell.holds_places(window);
                            shell.apply_saved(&saved, card, window, cx);
                            shell.shows(digest, held);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => shell.unread("The library could not be read.", &e, cx),
                }
                if std::mem::take(&mut shell.reading.again) {
                    let select = shell.reading.select.take();
                    let select = select.filter(|(p, _)| current == Some(*p));
                    shell.refresh(select.map(|(_, card)| card), window, cx);
                }
            });
        })
        .detach();
    }

    /// Cards do not change places under the viewer. They take their own
    /// order when Home comes up, or while another window is in front.
    fn holds_places(&self, window: &Window) -> bool {
        self.page == Page::Home && self.arranged && window.is_window_active()
    }

    /// Home was filled from the reading of this digest. While a film plays
    /// its card shows live progress instead, which the next one puts right.
    fn shows(&mut self, digest: u64, held: bool) {
        self.reading.shown = self.session.is_none().then_some((digest, held));
    }

    /// Home shows what was read already, each card where it would go now.
    fn shows_already(&self, digest: u64, window: &Window) -> bool {
        let Some((_, held)) = self.reading.shown.filter(|(shown, _)| *shown == digest) else {
            return false;
        };
        // Behind another page the order does not matter: the cards take
        // their own as Home comes up, which reads it again.
        self.page != Page::Home
            || self.arranged && !self.fresh_visit && (!held || self.holds_places(window))
    }

    /// Something saved on this computer could not be read: said plainly,
    /// with another try beside it.
    pub(crate) fn unread(&mut self, said: &'static str, e: &anyhow::Error, cx: &mut Context<Self>) {
        self.fail(
            format!("{said} Try again; if it stays, restart Torflix."),
            Retry::Reload,
            format!("{e:#}"),
            cx,
        );
    }

    pub(crate) fn report(&mut self, message: String, cx: &mut Context<Self>) {
        log::warn!("{message}");
        // What went wrong in a plain sentence; what the engine said behind
        // Details.
        match message.split_once(": ") {
            Some((said, detail)) => self.fail(
                format!("{}.", said.trim_end_matches('.')),
                Retry::Nothing,
                detail.to_owned(),
                cx,
            ),
            None => {
                self.failure = None;
                self.notice = message.into();
                cx.notify();
            }
        }
    }

    /// Switch to another profile. A running session stops and saves first.
    pub(crate) fn switch_profile(
        &mut self,
        id: ProfileId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.profile.as_ref().map(|p| p.id) == Some(id) {
            // Choosing this profile again cancels a switch still waiting
            // for playback to stop.
            if matches!(self.after_stop, AfterStop::Switch(_)) {
                self.after_stop = AfterStop::Return;
                self.notice = SharedString::default();
            }
            self.show_home(window, cx);
            return;
        }
        if self.session.is_some() {
            self.after_stop = AfterStop::Switch(id);
            self.notice = "Stopping playback to switch profile".into();
            self.send(torflix_player::Action::Quit);
            cx.notify();
            return;
        }
        let Some(profile) = self.profiles.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let fullscreen = self.held_by_fullscreen();
        let reply = (self.store).run(move |r| load_active(r, profile, fullscreen));
        let asked = self.reading.asked;
        cx.spawn_in(window, async move |this, cx| {
            let active = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match active {
                Ok(active) => {
                    shell.notice = SharedString::default();
                    let changed = shell.reading.asked != asked;
                    shell.apply_active(active, None, window, cx);
                    // Something changed since this was read, and was read
                    // for the profile before it.
                    if changed {
                        shell.refresh(None, window, cx);
                    }
                }
                Err(e) => shell.report(format!("Cannot open that profile: {e:#}"), cx),
            });
        })
        .detach();
    }

    pub(crate) fn select(
        &mut self,
        shelf: usize,
        item: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.shelves.get_mut(shelf) else {
            return;
        };
        if target.works.is_empty() {
            target.focus.focus(window, cx);
            self.current = shelf;
            cx.notify();
            return;
        }
        let item = item.min(target.works.len() - 1);
        let moved = self.current != shelf || target.selected != item;
        self.fresh_visit = false;
        target.selected = item;
        target.reveal();
        target.focus.focus(window, cx);
        self.current = shelf;
        // A card still opening belongs to the selection it was asked from.
        if moved {
            self.drop_opening();
        }
        let place = self.shelf_place(shelf);
        if self.shelf_place(self.shelves.len()) == self.page_scroll.children_count() {
            self.page_glide.reveal_item(&self.page_scroll, place);
        } else {
            // A row came or went since Home was drawn, such as a question:
            // the places are the next drawing's.
            self.page_glide.stop();
            self.page_scroll.scroll_to_item(place);
        }
        cx.notify();
    }

    /// Where a shelf is among the children of Home's scroller: after the
    /// welcome, a question and the lead. A shelf the lead stands in for is
    /// at the lead's place.
    fn shelf_place(&self, shelf: usize) -> usize {
        let before = usize::from(self.welcome.is_some()) + usize::from(self.asks());
        match self.lead() {
            Some((solo, true)) if solo == shelf => before,
            Some((solo, true)) if solo < shelf => before + shelf,
            Some(_) => before + 1 + shelf,
            None => before + shelf,
        }
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shelf) = self.shelves.get(self.current) else {
            return;
        };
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
        let column = from.selected as f32 * from.stride() - from.aimed().0;
        let (left, _) = self.shelves[next].aimed();
        let item = ((column + left + from.card.get() / 2.) / from.stride()).max(0.) as usize;
        self.select(next, item, window, cx);
    }

    pub(crate) fn activate(
        &mut self,
        shelf: usize,
        item: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(shelf, item, window, cx);
        if self.plays_at_once(shelf, item) {
            self.play(shelf, item, window, cx);
        } else {
            self.details_selected(window, cx);
        }
    }

    /// The lead's Play, and Space on a card: play it, whichever shelf.
    pub(crate) fn play_at(
        &mut self,
        shelf: usize,
        item: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(shelf, item, window, cx);
        self.play(shelf, item, window, cx);
    }

    /// What a click or Enter on a Home card does. A card about what to
    /// watch next plays, as Netflix's Continue Watching does; a card about
    /// a title opens its page, as a poster does everywhere else. A card
    /// with no page plays.
    pub(crate) fn plays_at_once(&self, shelf: usize, item: usize) -> bool {
        let Some(shelf) = self.shelves.get(shelf) else {
            return false;
        };
        let watching = matches!(
            shelf.title,
            "Continue Watching" | "Up Next" | "Newly Available"
        );
        watching || shelf.works.get(item).is_none_or(|w| w.open.is_none())
    }

    /// Enter on Home: play the card, or open its title page.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.autoplay.is_some() {
            self.autoplay_now(window, cx);
            return;
        }
        if let Some(shelf) = self.shelves.get(self.current) {
            let item = shelf.selected;
            self.activate(self.current, item, window, cx)
        }
    }

    pub(crate) fn selected_work(&self) -> Option<&Work> {
        let shelf = self.shelves.get(self.current)?;
        shelf.works.get(shelf.selected)
    }

    /// Mark the selected card watched, or unwatched if it already is.
    pub(crate) fn toggle_watched(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(work) = self.selected_work() else {
            return;
        };
        let (card, watched) = (work.id, !work.watched);
        self.set_watched(card, watched, window, cx);
    }

    /// Mark a card watched or unwatched.
    pub(crate) fn set_watched(
        &mut self,
        card: u64,
        watched: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(work), Some(profile)) = (self.card(card), self.profile.as_ref()) else {
            return;
        };
        let Some(id) = work.work else {
            self.notice = "Only saved titles keep a watched state".into();
            cx.notify();
            return;
        };
        if self.session.as_ref().is_some_and(|s| s.card == work.id) {
            self.notice = "Stop playback before changing its watched state".into();
            cx.notify();
            return;
        }
        let profile = profile.id;
        self.notice = if watched {
            format!("Marked “{}” watched", work.title)
        } else {
            format!("Marked “{}” unwatched", work.title)
        }
        .into();
        let reply = self.store.run(move |r| r.mark(profile, id, watched));
        cx.spawn_in(window, async move |this, cx| {
            let marked = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match marked {
                Ok(_) => {
                    shell.background(BackgroundCommand::Reconcile);
                    shell.sync_command(crate::sync::Command::Nudge);
                    shell.refresh(None, window, cx);
                    // A finished title seeds suggestions.
                    shell.refresh_suggestions(window, cx);
                }
                Err(e) => shell.report(format!("Cannot save the watched state: {e:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// Take a card off Continue Watching: forget where it was stopped and
    /// keep whether it was watched.
    pub(crate) fn clear_position(
        &mut self,
        card: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(work), Some(profile)) = (self.card(card), self.profile.as_ref()) else {
            return;
        };
        let Some(id) = work.work else {
            return;
        };
        if self.session.as_ref().is_some_and(|s| s.card == card) {
            self.notice = "Stop playback before removing it from Continue Watching".into();
            cx.notify();
            return;
        }
        let profile = profile.id;
        self.notice = format!("Removed “{}” from Continue Watching", work.title).into();
        let reply = self.store.run(move |r| r.clear_position(profile, id));
        cx.spawn_in(window, async move |this, cx| {
            let cleared = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match cleared {
                Ok(_) => {
                    shell.sync_command(crate::sync::Command::Nudge);
                    shell.refresh(None, window, cx);
                }
                Err(e) => shell.report(format!("Cannot change Continue Watching: {e:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// Add local files to the library with the system file picker.
    pub(crate) fn open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add to library".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = match chosen.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |shell, cx| {
                        shell.report(format!("Cannot open the file picker: {e:#}"), cx)
                    });
                    return;
                }
            };
            let _ = this.update_in(cx, |shell, window, cx| shell.add_files(paths, window, cx));
        })
        .detach();
    }

    pub(crate) fn add_files(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A drive that sleeps, or one on the network, may take its time:
        // neither the window nor the database waits for it.
        let looked = cx.background_spawn(async move {
            let mut found = Vec::new();
            let mut skipped = Vec::new();
            for path in paths {
                match crate::local_media(&path) {
                    Ok(media) => found.push(media),
                    Err(why) => skipped.push((
                        path.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string()),
                        why,
                    )),
                }
            }
            (found, skipped)
        });
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (found, skipped) = looked.await;
            let added = store.run(move |r| {
                let mut added = Vec::new();
                for (path, size) in found {
                    added.push(r.add_local_file(&path, size)?.id);
                }
                let show = crate::matching::unmatched_show(r, &added)?;
                Ok((added, show))
            });
            let added = added.await;
            let _ = this.update_in(cx, |shell, window, cx| match added {
                Ok((added, show)) => {
                    let mut said = skipped_notice(added.len(), &skipped);
                    if let Some(show) = show {
                        said.push_str(&format!(
                            " They are episodes of “{show}”: match one from its ⋯ menu, and \
                             all of them share one card."
                        ));
                    }
                    // Every name and why it was left out is a click away.
                    let all = skipped
                        .iter()
                        .map(|(name, why)| format!("{name}: {}", why.said(false)))
                        .collect::<Vec<_>>();
                    let detail = match all.len() {
                        n if n <= SKIPPED_NAMED => String::new(),
                        _ => all.join("\n"),
                    };
                    // What was added is a press away, whatever page is open.
                    match added.as_slice() {
                        [] if detail.is_empty() => shell.notice = said.into(),
                        [] => shell.fail(said, Retry::Nothing, detail, cx),
                        [one] => shell.fail(said, Retry::Added(one.0 as u64), detail, cx),
                        [first, ..] => {
                            shell.fail(said, Retry::AddedSeveral(first.0 as u64), detail, cx)
                        }
                    }
                    let card = added.first().map(|w| w.0 as u64);
                    shell.refresh(card, window, cx);
                }
                Err(e) => shell.report(format!("Cannot add the files: {e:#}"), cx),
            });
        })
        .detach();
    }

    pub fn show_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            self.navigate(Page::Player);
            self.player_focus.focus(window, cx);
            // The bar shows for a moment so the controls can be found.
            self.activity(window, cx);
        }
        cx.notify();
    }

    /// Home as a new visit, from its tab or H: the first card of the first
    /// shelf, the page at the top. Back keeps the place instead.
    pub fn show_home_fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Home {
            self.current = 0;
            for shelf in &mut self.shelves {
                shelf.selected = 0;
                shelf.jump_to(0.);
            }
            self.page_glide.stop();
            self.page_scroll.set_offset(gpui::Point::default());
            self.show_home(window, cx);
            self.fresh_visit = self.page == Page::Home;
            return;
        }
        self.show_home(window, cx);
    }

    pub fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_none() {
            self.show_profiles(window, cx);
            return;
        }
        let back = self.page != Page::Home;
        self.navigate(Page::Home);
        self.refresh_suggestions(window, cx);
        let selected = self.shelves.get(self.current).map(|s| s.selected);
        match selected {
            // Scrolled as it was left, also away from the chosen card.
            Some(_) if back => self.focus_shelf(window, cx),
            Some(item) => self.select(self.current, item, window, cx),
            None => {}
        }
        cx.notify();
        // Episodes may have aired or been found while Home was hidden. While
        // a title plays, its card shows live progress instead.
        if self.session.is_none() {
            self.refresh(None, window, cx);
        }
    }

    /// Restore keyboard focus after the window returns from the tray.
    pub fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            Page::Player => self.player_focus.focus(window, cx),
            Page::Home => self.focus_shelf(window, cx),
            Page::Profiles => self.picker.focus(window, cx),
            Page::Settings => self.settings_page.focus.focus(window, cx),
            Page::Import => self.import.focus.focus(window, cx),
            Page::Discover | Page::Title => self.discover.focus.focus(window, cx),
            Page::Downloads => self.downloads.focus.focus(window, cx),
            Page::Activity => self.activity.focus.focus(window, cx),
            Page::Shortcuts => self.help_focus.focus(window, cx),
            Page::Knowing => self.knowing.focus.focus(window, cx),
        }
        cx.notify();
    }

    /// Quit once playback has stopped and its progress is saved.
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        // Asked again, as the tray can while a transfer stops: once is all.
        if std::mem::replace(&mut self.quitting, true) {
            return;
        }
        // Torflix started from here on waits until this one is gone. Not
        // while an update is put in its place, which starts it again itself.
        if !self.restart_after_quit {
            crate::platform::instance::quitting(&self.paths.data);
        }
        if !cfg!(test) {
            use crate::platform::instance;
            instance::end_within(instance::LONGEST_QUIT);
        }
        Self::put_away(cx);
        self.stop_background(cx);
        if self.page == Page::Home {
            self.note_shown();
        }
        // A resolution in progress stops with its engine.
        if let Some(cancel) = self.import.cancel.take() {
            cancel.cancel();
        }
        self.discover.cancel_adding();
        // An engine left running for a player that never came.
        crate::sources::stop_handover();
        self.downloads.stop_for_quit();
        if self.session.is_some() {
            self.after_stop = AfterStop::Quit;
            self.send(torflix_player::Action::Quit);
            // libmpv may wait for a drive or a graphics driver that does not
            // answer. Nobody sees the window any more to do something about it.
            cx.spawn(async move |this, cx| {
                let wait = crate::background::quit_wait();
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |shell, cx| shell.leave_player(cx));
            })
            .detach();
        } else {
            self.shutdown(cx);
        }
    }

    fn stop_background(&mut self, cx: &mut Context<Self>) {
        if self.stopping.is_none() {
            let stopped = self.background.as_ref().map(Background::stop);
            self.stopping = stopped.map(|stopped| cx.background_spawn(stopped));
        }
    }

    /// The viewer is done with the window. What follows may take a moment:
    /// libmpv lets go of a large film, and a transfer stops. Windows of tests
    /// are not there to hide.
    fn put_away(cx: &mut Context<Self>) {
        #[cfg(not(test))]
        cx.defer(|cx| {
            for window in cx.windows() {
                let _ = window.update(cx, |_, window, cx| {
                    crate::platform::tray::hide(window, cx);
                });
            }
        });
        let _ = cx;
    }

    /// Stop background work, close the database after its queued writes,
    /// then end the app.
    pub(crate) fn shutdown(&mut self, cx: &mut Context<Self>) {
        Self::put_away(cx);
        self.stop_background(cx);
        let stopped = self.stopping.take();
        // Unsent changes stay queued for the next launch; a request in
        // flight is not waited for.
        if let Some(syncer) = &self.syncer {
            drop(syncer.stop());
        }
        let store = self.store.clone();
        let updater = self.updater.take();
        if let Some(updater) = &updater {
            updater.stop();
        }
        // Only Restart to update installs. A plain quit leaves the package
        // to be offered at the next start.
        let staged = match &self.update {
            crate::updates::Status::Ready(staged) if self.restart_after_quit => {
                Some(staged.clone())
            }
            _ => None,
        };
        let relaunch = self.restart_after_quit;
        cx.spawn(async move |_, cx| {
            if let Some(stopped) = stopped {
                stopped.await;
            }
            store.close().await;
            log::info!("Closed cleanly");
            if let (Some(updater), Some(staged)) = (updater, staged) {
                match updater.install_on_exit(&staged, relaunch) {
                    Ok(()) => log::info!("Installing Torflix {} after exit", staged.version),
                    Err(e) => log::error!("Cannot start installing the update: {e}"),
                }
            }
            log::logger().flush();
            cx.update(|cx| cx.quit());
        })
        .detach();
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
        shelf.size_cards(crate::ui::card::card_width(window.rem_size()));
        shelf.glide.advance(&shelf.scroll, window, cx);
        let (card, stride, length) = (shelf.card.get(), shelf.stride(), shelf.length());
        let count = shelf.works.len();
        let focused = shelf.focus.is_focused(window);
        let used = shelf.viewport();
        let (left, width) = used;
        let width = if width > 0. { width } else { viewport_fallback };
        // Render only the cards in view, plus two on each side, and none of a
        // shelf far above or below: its row keeps its place without them.
        let near = self.near(index, window);
        let first = ((left / stride).floor() as usize).saturating_sub(2);
        let last = match near {
            true => (((left + width) / stride).ceil() as usize + 2).min(count),
            false => first,
        };
        let (poster_w, poster_h) = crate::ui::card::poster_size(card, scale);
        let mut cards = Vec::with_capacity(last.saturating_sub(first));
        for item in first..last {
            let mut work = self.shelves[index].works[item].clone();
            self.mark_failed(&mut work);
            let poster = self
                .posters
                .get(work.id, work.artwork.as_deref(), poster_w, poster_h, cx);
            let selected = self.shelves[index].selected == item;
            let plays = self.plays_at_once(index, item);
            cards.push(
                div()
                    .absolute()
                    .top_0()
                    .left(px(item as f32 * stride))
                    .child(
                        PosterCard::new(("card", work.id as usize), work.clone(), poster)
                            .width(card)
                            .plays(plays)
                            .selected(selected, focused)
                            .position(item, count)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate(index, item, window, cx)
                            }))
                            .on_menu(cx.listener(
                                move |this, event: &gpui::MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.card_menu(work.id, event.position, window, cx)
                                },
                            ))
                            .extra(crate::ui::style::record(&self.card_bounds, work.id)),
                    ),
            );
        }
        let shelf = &self.shelves[index];
        let page = |delta: f32| {
            cx.listener(move |this: &mut Self, _, _, cx| {
                let shelf = &this.shelves[index];
                let (left, width) = shelf.aimed();
                shelf.scroll_to(left + delta * (width - stride).max(stride));
                cx.notify();
            })
        };
        let (more_left, more_right) = shelf.more();
        // One that has nowhere to go stays in its place, dimmed.
        let arrow = |id: &'static str, label: &'static str, glyph: Icon, live: bool| {
            div()
                .id((id, index))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{label} {}", shelf.name())))
                .when(!live, |b| b.aria_description("Nothing more this way"))
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(rgb(crate::ui::style::RAISED))
                .when(live, |b| {
                    b.cursor_pointer()
                        .hover(|s| s.bg(rgb(crate::ui::style::HOVER)))
                        .active(|s| s.bg(rgb(crate::ui::style::PRESSED)))
                })
                .when(!live, |b| b.opacity(0.35))
                .child(crate::ui::icons::icon(glyph, 16., 0xf4f3ff))
        };
        let empty = (count == 0).then(|| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(rgb(SURFACE))
                .text_color(rgb(MUTED))
                .child(
                    "No titles yet. Add files (O) adds video files (.mkv, .mp4, .mov, .avi, .webm and more). Add torrent (I) takes a magnet link or .torrent file.",
                )
        });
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
                            .aria_label(shelf.name())
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(shelf.name()),
                    )
                    .child(div().flex_1())
                    // Only a shelf with more cards than fit scrolls.
                    .when(length > width + 0.5, |row| {
                        row.child(
                            arrow("back", "Scroll back", Icon::Left, more_left).on_click(page(-1.)),
                        )
                        .child(
                            arrow("forward", "Scroll forward", Icon::Right, more_right)
                                .on_click(page(1.)),
                        )
                    }),
            )
            .child(
                div()
                    .id(("shelf", index))
                    .track_focus(&shelf.focus)
                    .role(Role::ListBox)
                    .aria_label(shelf.name())
                    .aria_orientation(Orientation::Horizontal)
                    .relative()
                    .w_full()
                    .h(shelf.height(window.rem_size()))
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&shelf.scroll)
                    .children(empty)
                    .child(
                        div()
                            .relative()
                            .h_full()
                            .w(px(length))
                            .children(cards)
                            // Layout can resize the viewport or clamp its
                            // offset after the cards were chosen, for example
                            // when the window widens at the end of a shelf.
                            .child({
                                let scroll = shelf.scroll.clone();
                                let page = self.page_scroll.clone();
                                canvas(
                                    move |bounds, window, _| {
                                        let (left, width) = viewport(&scroll);
                                        // A shelf may have come near as others
                                        // above it went.
                                        let view = page.bounds();
                                        let (top, bottom) = (bounds.top(), bounds.bottom());
                                        let came = !near && close(top, bottom, view);
                                        if came
                                            || (left - used.0).abs() > 0.5
                                            || (width - used.1).abs() > 0.5
                                        {
                                            window.request_animation_frame();
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .top_0()
                                .left_0()
                                .w_0()
                                .h_full()
                            }),
                    ),
            )
    }

    /// Whether a shelf is in view or so close that its cards are made ready.
    fn near(&self, index: usize, window: &Window) -> bool {
        // The keys are on it, and move the page to it. A screen reader goes
        // through all of them.
        if index == self.current || window.is_a11y_active() {
            return true;
        }
        let view = self.page_scroll.bounds();
        let place = self.page_scroll.bounds_for_item(self.shelf_place(index));
        match place.filter(|_| view.size.height > px(0.)) {
            Some(place) => {
                let offset = self.page_scroll.offset().y;
                close(place.top() + offset, place.bottom() + offset, view)
            }
            // Not laid out yet: every row is about as high as its cards.
            None => {
                let row = self.shelves[index].height(window.rem_size());
                row * index as f32 <= window.viewport_size().height
            }
        }
    }

    fn home(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        self.page_glide.advance(&self.page_scroll, window, cx);
        let header = self.nav_bar(window, cx);
        let welcome = self.welcome_view(window, cx);
        let next = self.offer_line(cx);
        let offer = self.update_offer_view(window, cx);
        let question = self.question_view(cx);
        let lead = self.lead_view(window, cx);
        // A shelf the lead stands in for has no row of its own.
        let stood_in = self.lead().filter(|(_, solo)| *solo).map(|(i, _)| i);
        let hold = self.page_hold.clone();
        let shelves: Vec<_> = (0..self.shelves.len())
            .filter(|i| Some(*i) != stood_in)
            .map(|i| hold.part(self.shelves[i].title, self.shelf(i, window, cx)))
            .collect();
        div()
            .id("home")
            .key_context("Home")
            .role(Role::Main)
            .aria_label("Home")
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &SelectLeft, w, cx| {
                if this.off_shelves(w, cx) {
                    this.along_bar(false, w, cx);
                    return;
                }
                this.step(-1, w, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectRight, w, cx| {
                if this.off_shelves(w, cx) {
                    this.along_bar(true, w, cx);
                    return;
                }
                this.step(1, w, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectUp, w, cx| {
                if this.off_shelves(w, cx) {
                    return;
                }
                this.change_shelf(-1, w, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectDown, w, cx| {
                // Down from the bar comes back to the shelves.
                if this.off_shelves(w, cx) {
                    this.focus_shelf(w, cx);
                    cx.notify();
                    return;
                }
                this.change_shelf(1, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SelectFirst, w, cx| this.select(this.current, 0, w, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectLast, w, cx| {
                this.select(this.current, usize::MAX, w, cx)
            }))
            .on_action(cx.listener(|this, _: &PlayNow, w, cx| {
                if this.off_shelves(w, cx) {
                    cx.propagate();
                    return;
                }
                if this.autoplay.is_some() {
                    this.autoplay_now(w, cx);
                    return;
                }
                if let Some(shelf) = this.shelves.get(this.current) {
                    let item = shelf.selected;
                    this.play_at(this.current, item, w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PlaySelected, w, cx| {
                // A focused tab or button in the bar takes Enter and Space
                // itself.
                if this.off_shelves(w, cx) {
                    cx.propagate();
                    return;
                }
                this.enter(w, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusNext, w, cx| {
                // Through the welcome's genres and buttons, then to the
                // shelves under it.
                if let Some(panel) = this.welcome.as_ref().map(|p| p.panel.clone())
                    && panel.contains_focused(w, cx)
                {
                    w.focus_next(cx);
                    if !panel.contains_focused(w, cx) && !this.shelves.is_empty() {
                        this.select(0, this.shelves[0].selected, w, cx);
                    }
                    cx.notify();
                    return;
                }
                // From the bar, or past the last shelf, Tab goes on through
                // the page's controls and round to the bar again.
                if this.shelves.is_empty()
                    || this.off_shelves(w, cx)
                    || this.current + 1 == this.shelves.len()
                {
                    w.focus_next(cx);
                    this.follow_focus(w, cx);
                    return;
                }
                let next = this.current + 1;
                this.select(next, this.shelves[next].selected, w, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusPrevious, w, cx| {
                if this.off_shelves(w, cx) {
                    w.focus_prev(cx);
                    this.follow_focus(w, cx);
                    return;
                }
                // Back from the welcome reaches the update offer above it.
                let welcoming = this.welcome.as_ref().is_some_and(|p| p.focus.is_focused(w));
                if welcoming && this.update_offer.is_some() {
                    this.update_offer_focus.focus(w, cx);
                    return;
                }
                if this.shelves.is_empty() {
                    return;
                }
                // Back from the first shelf reaches the welcome or the
                // update offer above it.
                if this.current == 0
                    && let Some(welcome) = &this.welcome
                {
                    let last = welcome.last.clone();
                    this.page_scroll.set_offset(gpui::Point::default());
                    last.focus(w, cx);
                    cx.notify();
                    return;
                }
                if this.current == 0 && this.update_offer.is_some() {
                    this.update_offer_focus.focus(w, cx);
                    return;
                }
                // Back from the first shelf reaches the bar above it.
                if this.current == 0 {
                    w.focus_prev(cx);
                    this.follow_focus(w, cx);
                    return;
                }
                let next = this.current - 1;
                this.select(next, this.shelves[next].selected, w, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowControls, w, cx| this.show_controls(w, cx)))
            .on_action(cx.listener(|this, _: &OpenFile, w, cx| this.open_file(w, cx)))
            .on_action(cx.listener(|this, _: &ShowProfiles, w, cx| this.show_profiles(w, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, w, cx| this.show_settings(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleWatched, w, cx| this.toggle_watched(w, cx)))
            .on_action(cx.listener(|this, _: &ImportTorrent, w, cx| this.show_import(w, cx)))
            .on_action(cx.listener(|this, _: &CorrectTitle, w, cx| this.correct_selected(w, cx)))
            .on_action(cx.listener(|this, _: &ShowDiscover, w, cx| this.show_discover(w, cx)))
            .on_action(cx.listener(|this, _: &DownloadSelected, _, cx| this.download_selected(cx)))
            .on_action(cx.listener(|this, _: &ShowDownloads, w, cx| this.show_downloads(w, cx)))
            .on_action(cx.listener(|this, _: &ShowActivity, w, cx| this.show_activity(w, cx)))
            .on_action(cx.listener(|this, _: &ShowDetails, w, cx| this.details_selected(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleFavorite, w, cx| this.favorite_selected(w, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleWatchlist, w, cx| this.watchlist_selected(w, cx)),
            )
            .on_action(cx.listener(|this, _: &RateSelected, w, cx| this.rate_selected(w, cx)))
            .on_key_down(cx.listener(Self::question_key))
            .on_action(cx.listener(|this, _: &DismissSelected, w, cx| this.dismiss_selected(w, cx)))
            .on_action(cx.listener(|this, _: &UndoDismiss, w, cx| this.undo_dismiss(w, cx)))
            .on_action(cx.listener(|this, _: &CancelAutoplay, w, cx| {
                if this.result_opening() {
                    // Stop a title on its way to its page.
                    this.drop_opening();
                    cx.notify();
                } else if this.autoplay.is_some() {
                    this.cancel_autoplay(cx);
                    // Its buttons may have had the keys.
                    if this.off_shelves(w, cx) {
                        this.restore_focus(w, cx);
                    }
                }
            }))
            .child(header)
            // Outside the scroller, whose children line up with the shelves.
            .children(offer.map(|offer| div().px_6().pb_6().child(offer)))
            .children(next.map(|next| next.pt_5()))
            .child(
                hold.over(
                    &self.page_scroll,
                    vec![self.page_glide.clone()],
                    div()
                        .id("shelves")
                        .flex_1()
                        .overflow_y_scroll()
                        .track_scroll(&self.page_scroll)
                        .px_6()
                        .pt_5()
                        .pb_6()
                        .flex()
                        .flex_col()
                        .gap_6()
                        .children(welcome.map(|welcome| hold.part("welcome", welcome)))
                        .children(question.map(|question| hold.part("question", question)))
                        .children(lead.map(|lead| hold.part("lead", lead)))
                        .children(shelves),
                ),
            )
    }
}

/// Whether part of what lies from `top` to `bottom` is in view, or at most
/// half a view away.
fn close(top: Pixels, bottom: Pixels, view: Bounds<Pixels>) -> bool {
    let beyond = view.size.height / 2.;
    bottom >= view.top() - beyond && top <= view.bottom() + beyond
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rendered = Instant::now();
        self.drawn += 1;
        self.read_reduced_motion(cx);
        // Tab moves focus between shelves. Follow it.
        if let Some(i) = self.shelves.iter().position(|s| s.focus.is_focused(window)) {
            self.current = i;
        }
        // The next episode's offer lapses once the viewer leaves Home, or
        // the page of the series it belongs to.
        if !self.countdown_belongs_here() && self.autoplay.take().is_some() {
            self.notice = SharedString::default();
        }
        self.release_fullscreen(window);
        // One title's page after another's is another page too.
        let title = match self.page {
            Page::Title => self.discover.title.as_ref().map(|t| t.catalog.id),
            _ => None,
        };
        let (page, before, shown) = &self.page_shown;
        if *page != self.page || (*before != title && before.is_some() && title.is_some()) {
            self.page_shown = (self.page, title, shown + 1);
        } else if *before != title {
            self.page_shown.1 = title;
        }
        // The next episode started, or its page stopped finding a source
        // (none found): the handoff is over, and that page shows why.
        if self.handoff
            && self.play_after.is_none()
            && (self.session.is_some() || (self.page == Page::Title && !self.finding_next()))
        {
            self.handoff = false;
            self.holding = None;
            self.hold_here = false;
            self.discover.picking = None;
            // Not played: the page that says why has the keys.
            if self.session.is_none() && self.player_focus.is_focused(window) {
                self.restore_focus(window, cx);
            }
        }
        // Quiet goes on from one title to the next, not to one started afresh.
        if !self.handoff {
            self.muted = false;
        }
        // Between titles nothing else tells the system's overlay.
        if self.session.is_none() {
            self.sync_media();
        }
        let finding_next = self.finding_next();
        if finding_next && !self.player_focus.contains_focused(window, cx) {
            self.player_focus.focus(window, cx);
        }
        self.window_size = window.viewport_size();
        // Before the page is built, which measures by it.
        let rem = rem_size(self.settings.text_size, window.viewport_size());
        if window.rem_size() != rem {
            window.set_rem_size(rem);
        }
        if self.page != Page::Knowing && self.knowing.left_changed() {
            cx.defer_in(window, |this, window, cx| this.leave_knowing(window, cx));
        }
        let page = match self.page {
            Page::Title if finding_next => self.handoff_view(window, cx),
            Page::Home => self.home(window, cx).into_any_element(),
            Page::Player => self.player(window, cx),
            Page::Profiles => self.profiles_page(window, cx),
            Page::Settings => self.settings_view(window, cx),
            Page::Import => self.import_view(window, cx),
            Page::Discover | Page::Title => self.discover_view(window, cx),
            Page::Downloads => self.downloads_view(window, cx),
            Page::Activity => self.activity_view(window, cx),
            Page::Shortcuts => self.shortcuts_view(window, cx),
            Page::Knowing => self.knowing_view(window, cx),
        };
        if (self.page != Page::Player || self.session.is_none())
            && let Ok(host) = &self.video
        {
            host.hide();
        }
        self.posters.finish_frame(window);
        self.finish_previews(window, cx);
        self.bench_frame(rendered, window, cx);
        // The player leaves the window transparent so the video shows.
        let backdrop = self.page != Page::Player || self.session.is_none();
        let menu = self.menu_view(cx);
        // The field with the keys takes text from input methods, dead keys
        // and AltGr through the window.
        let input = self.input_target(window).map(|(focus, at)| {
            let shell = cx.entity();
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    let area = at.get().unwrap_or(bounds);
                    window.handle_input(&focus, gpui::ElementInputHandler::new(area, shell), cx);
                },
            )
            .absolute()
            .size_0()
        });
        // A page just come to eases in under the bar: a veil of the page's
        // own colour lifts off it. The page itself is there, and takes keys
        // and clicks, from its first frame. The player draws its own.
        let veil =
            (self.page != Page::Player && !finding_next && self.page_shown.2 > 0).then(|| {
                let top = match self.page {
                    Page::Profiles => px(0.),
                    _ => self.header_bottom.get(),
                };
                div()
                    .absolute()
                    .top(top)
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .bg(rgb(crate::ui::style::BG))
                    .with_animation(
                        ("page-veil", self.page_shown.2),
                        gpui::Animation::new(crate::ui::motion::EASE)
                            .with_easing(gpui::ease_out_quint()),
                        |veil, seen| veil.opacity(0.7 * (1. - seen).clamp(0., 1.)),
                    )
            });
        div()
            .size_full()
            .capture_key_down(cx.listener(|this, _: &gpui::KeyDownEvent, _, _| {
                this.deferred = false;
            }))
            .when(backdrop, |root| root.bg(rgb(crate::ui::style::BG)))
            .text_color(rgb(0xf6f5ff))
            .on_action(cx.listener(|this, _: &ShowShortcuts, w, cx| this.show_shortcuts(w, cx)))
            .on_action(cx.listener(|this, _: &OpenMenu, w, cx| this.menu_for_selection(w, cx)))
            .child(page)
            .children(veil)
            .children(menu)
            .children(input)
    }
}

/// Interface text and spacing follow the profile's text size as far as the
/// window has room: the smallest window holds everything at 100%, and a
/// window twice its size holds 200%.
fn rem_size(text_size: u8, viewport: gpui::Size<gpui::Pixels>) -> gpui::Pixels {
    let wanted = 16. * f32::from(text_size) / 100.;
    let room = 16. * (viewport.width / MIN_WINDOW.width).min(viewport.height / MIN_WINDOW.height);
    px(wanted.min(room).max(16.))
}

/// The smallest window the interface is laid out for.
pub const MIN_WINDOW: gpui::Size<gpui::Pixels> = gpui::Size {
    width: px(420.),
    height: px(480.),
};

pub fn button_style(active: bool) -> gpui::Div {
    use crate::ui::style::{ACCENT_HOVER, HOVER, RAISED};
    div()
        .rounded_md()
        .px_3()
        .py_2()
        .cursor_pointer()
        .bg(rgb(if active { ACCENT } else { RAISED }))
        .text_color(rgb(if active { 0x100e17 } else { 0xf4f3ff }))
        .border_1()
        .border_color(rgb(SURFACE))
        .hover(move |s| s.bg(rgb(if active { ACCENT_HOVER } else { HOVER })))
        // Once it has an id, Tab reaches it and Enter or Space presses it,
        // ringed while it has the keys.
        .map(crate::ui::style::tabbable)
}

#[cfg(test)]
mod tests;

/// How many skipped files are named before the rest are only counted.
const SKIPPED_NAMED: usize = 3;

/// What Add files says of what it took and, by name, of what it left out and
/// why.
pub(crate) fn skipped_notice(added: usize, skipped: &[(String, crate::Unusable)]) -> String {
    let Some(&(_, why)) = skipped.first() else {
        return match added {
            0 => String::new(),
            1 => "Added 1 video to your library.".to_owned(),
            n => format!("Added {n} videos to your library."),
        };
    };
    let alike = skipped.iter().all(|(_, w)| *w == why);
    let mut names = skipped
        .iter()
        .take(SKIPPED_NAMED)
        .map(|(name, why)| match alike {
            true => format!("“{name}”"),
            false => format!("“{name}” ({})", why.said(false)),
        })
        .collect::<Vec<_>>()
        .join(", ");
    if skipped.len() > SKIPPED_NAMED {
        names.push_str(&format!(" and {} more", skipped.len() - SKIPPED_NAMED));
    }
    let added = match added {
        0 => String::new(),
        1 => "Added 1 video. ".to_owned(),
        n => format!("Added {n} videos. "),
    };
    if !alike {
        return format!("{added}Skipped {names}.");
    }
    let said = why.said(skipped.len() > 1);
    let kinds = match why {
        crate::Unusable::NotVideo => format!(" {}.", torflix_player::NOT_VIDEO),
        _ => String::new(),
    };
    format!("{added}Skipped {names}: {said}.{kinds}")
}
