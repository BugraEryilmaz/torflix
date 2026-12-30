//! Settings: the active profile's playback defaults, this device's limits,
//! provider keys and where data lives. Every change is validated and saved
//! at once. A refused save restores the previous value.

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, Role, ScrollHandle,
    SharedString, Toggled, Window, div, prelude::*, px, rgb,
};
use torflix_core::settings::{
    GENRES, LANGUAGES, ORIGINAL, SUBTITLE_LIFT_STEP, SUBTITLE_SIZES, TEXT_SIZES, language_name,
};
use torflix_core::{DeviceSettings, Framing, ProfileSettings, SubtitleMode};
use torflix_player::Action;

use crate::background::Command as BackgroundCommand;
use crate::platform::credentials::{Credentials, Storage};
use crate::subtitles::{OPENSUBTITLES_LOGIN, SUBDL, opensubtitles_app_key};
use crate::ui::card::MUTED;
use crate::ui::field::{Field, Outcome};
use crate::ui::home::{Page, Shell};
use crate::ui::source_settings::SourceFields;
use crate::ui::style::tab_button_style as button_style;

pub use torflix_app::TMDB;

/// Whether TMDB accepts a token. Tests answer without the network.
pub type CheckToken = fn(&torflix_providers::Http, &str) -> torflix_providers::Result<()>;

#[cfg(not(test))]
pub fn check_token(http: &torflix_providers::Http, key: &str) -> torflix_providers::Result<()> {
    torflix_providers::meta::popular(http, key).map(|_| ())
}

#[cfg(test)]
pub fn check_token(_: &torflix_providers::Http, _: &str) -> torflix_providers::Result<()> {
    Ok(())
}

/// TMDB said no to the token itself, rather than not answering.
fn refused(error: &torflix_providers::Error) -> bool {
    matches!(error.failure, torflix_providers::Failure::Unauthorized)
}

/// Where TMDB hands out tokens.
pub const TMDB_TOKENS: &str = "https://www.themoviedb.org/settings/api";

/// MiB, as the setting is kept: 500 MB, then 1, 2, 4, 8 and 16 GB.
const CACHE_SIZES: &[u64] = &[477, 954, 1907, 3815, 7629, 15259];
/// Mbit/s. Zero is unlimited.
const RATES: &[u32] = &[0, 5, 10, 25, 50, 100];
/// Minutes of each next episode to prepare.
const PREPARE_MINUTES: &[u8] = &[1, 3, 5, 10, 20];
/// Background transfer limits in Mbit/s, 0 for none beyond the download
/// limit.
const BACKGROUND_RATES: &[u32] = &[0, 5, 10, 20, 50];
/// MiB of free space kept on the cache's volume: 1, 2, 5, 10 and 20 GB.
const FLOORS: &[u64] = &[954, 1907, 4768, 9537, 19073];

/// Settings come in a few named parts, one shown at a time and each
/// reached in one click from the list beside it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Category {
    #[default]
    Playback,
    Home,
    Recommendations,
    Sources,
    Accounts,
    Following,
    Sync,
    Phones,
    Device,
}

impl Category {
    pub const ALL: [Category; 9] = [
        Category::Playback,
        Category::Home,
        Category::Recommendations,
        Category::Sources,
        Category::Accounts,
        Category::Following,
        Category::Sync,
        Category::Phones,
        Category::Device,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Category::Playback => "Playback",
            Category::Home => "Home and display",
            Category::Recommendations => "Recommendations",
            Category::Sources => "Sources",
            Category::Accounts => "Accounts and keys",
            Category::Following => "Following",
            Category::Sync => "Sync",
            Category::Phones => "Phones",
            Category::Device => "This device",
        }
    }

    /// What the part holds, under its name in the list.
    pub fn hint(self) -> &'static str {
        match self {
            Category::Playback => "Languages, subtitles, volume",
            Category::Home => "Genres, next episode, text size",
            Category::Recommendations => "Movies or series, catalog, history",
            Category::Sources => "Providers, quality, torrents",
            Category::Accounts => "TMDB, subtitle sites",
            Category::Following => "New episodes, saving ahead",
            Category::Sync => "Watch progress across devices",
            Category::Phones => "Watch on an iPhone through this",
            Category::Device => "Cache, downloads, updates",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Category::Playback => "settings-tab-playback",
            Category::Home => "settings-tab-home",
            Category::Recommendations => "settings-tab-recommendations",
            Category::Sources => "settings-tab-sources",
            Category::Accounts => "settings-tab-accounts",
            Category::Following => "settings-tab-following",
            Category::Sync => "settings-tab-sync",
            Category::Phones => "settings-tab-phones",
            Category::Device => "settings-tab-device",
        }
    }
}

pub struct SettingsPage {
    /// The part shown.
    pub category: Category,
    /// The list of parts, for the keyboard.
    pub tabs: FocusHandle,
    /// It scrolls to the chosen part where they do not all fit.
    pub(crate) tabs_scroll: ScrollHandle,
    tab_rows: crate::ui::discover::Rows,
    /// The steps to an indexer: they are shown from the first.
    pub(crate) steps: crate::ui::discover::Rows,
    pub focus: FocusHandle,
    pub(crate) scroll: ScrollHandle,
    /// The Torznab rows, to keep the focused one in view.
    pub(crate) order_rows: crate::ui::discover::Rows,
    /// The parts of the page, to bring one into view.
    parts: crate::ui::discover::Rows,
    pub tmdb: Field,
    pub tmdb_saved: bool,
    pub key_status: SharedString,
    /// The saved token was not checked: TMDB did not answer.
    pub key_unchecked: bool,
    /// The token is being checked now.
    pub key_checking: bool,
    /// Which check that is: an answer to an earlier one says nothing any
    /// more.
    key_check: u64,
    /// The page that sent the viewer here to connect TMDB, to go back to
    /// once it is connected.
    pub connect_from: Option<crate::ui::home::Page>,
    /// TMDB was connected on this visit: the way back leads the section.
    pub connected: bool,
    pub subdl: Field,
    pub subdl_saved: bool,
    pub os_user: Field,
    pub os_password: Field,
    pub os_saved: bool,
    pub subtitle_status: SharedString,
    pub sources: SourceFields,
    pub sync: crate::ui::sync_settings::SyncPanel,
    pub phones: crate::ui::phone_settings::PhonePanel,
    pub(crate) taste: crate::ui::taste::TastePanel,
    /// The limit being typed in, beside its presets.
    pub(crate) custom: Option<Custom>,
    pub(crate) custom_field: Field,
    pub(crate) custom_status: SharedString,
    /// What a failed update said is unfolded.
    pub(crate) update_detail: bool,
    /// How each source provider has answered is unfolded.
    pub(crate) health_open: bool,
    /// Long lists of choices and forms that are unfolded, by name.
    pub(crate) unfolded: std::collections::BTreeSet<&'static str>,
}

/// A limit that takes a typed value as well as its presets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Custom {
    Cache,
    Download,
    Upload,
}

impl Custom {
    fn id(self) -> &'static str {
        match self {
            Custom::Cache => "cache",
            Custom::Download => "download",
            Custom::Upload => "upload",
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Custom::Cache => "GB",
            Custom::Download | Custom::Upload => "Mbit/s",
        }
    }

    /// The value now, in the unit it is typed in.
    fn shown(self, d: &DeviceSettings) -> String {
        match self {
            Custom::Cache => {
                let gb = format!("{:.1}", d.cache_limit_mib as f64 * 1_048_576. / 1e9);
                gb.trim_end_matches(".0").to_owned()
            }
            Custom::Download => d.download_limit_mbps.to_string(),
            Custom::Upload => d.upload_limit_mbps.to_string(),
        }
    }

    /// Read `text` into the settings, or say what it takes.
    pub(crate) fn read(self, text: &str, d: &mut DeviceSettings) -> Result<(), &'static str> {
        let text = text.trim().replace(',', ".");
        match self {
            Custom::Cache => {
                let gb = text
                    .parse::<f64>()
                    .ok()
                    .filter(|gb| (0.5..=4000.).contains(gb))
                    .ok_or("Type a size in GB, from 0.5 to 4000.")?;
                d.cache_limit_mib = (gb * 1e9 / 1_048_576.).round() as u64;
            }
            Custom::Download | Custom::Upload => {
                let mbps = text
                    .parse::<u32>()
                    .ok()
                    .filter(|mbps| *mbps <= 10_000)
                    .ok_or("Type a whole number of Mbit/s up to 10000, or 0 for no limit.")?;
                match self {
                    Custom::Download => d.download_limit_mbps = mbps,
                    _ => d.upload_limit_mbps = mbps,
                }
            }
        }
        Ok(())
    }
}

impl SettingsPage {
    /// Show Sources, where the providers are.
    pub fn reveal_providers(&mut self) {
        if self.category != Category::Sources {
            self.category = Category::Sources;
            self.scroll_to_top();
        }
    }

    /// Keep Torznab row `index` in view; `noted` when the order's note
    /// comes before the rows.
    pub(crate) fn reveal_order(&self, index: usize, noted: bool) {
        self.order_rows
            .show(&self.scroll, index + usize::from(noted));
    }

    /// Start at the top of the page.
    pub fn scroll_to_top(&self) {
        self.scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
    }

    pub fn new(credentials: &Credentials, cx: &mut App) -> Self {
        Self {
            category: Category::default(),
            tabs: cx.focus_handle().tab_stop(true).tab_index(0),
            tabs_scroll: ScrollHandle::new(),
            tab_rows: Default::default(),
            steps: Default::default(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            order_rows: Default::default(),
            parts: Default::default(),
            tmdb: Field::new(cx.focus_handle(), 1024, true),
            tmdb_saved: credentials.has(TMDB),
            key_status: SharedString::default(),
            key_unchecked: false,
            key_checking: false,
            key_check: 0,
            connect_from: None,
            connected: false,
            subdl: Field::new(cx.focus_handle(), 256, true),
            subdl_saved: credentials.has(SUBDL),
            os_user: Field::new(cx.focus_handle(), 128, false),
            os_password: Field::new(cx.focus_handle(), 256, true),
            os_saved: credentials.has(OPENSUBTITLES_LOGIN),
            subtitle_status: SharedString::default(),
            sources: SourceFields::new(cx),
            sync: crate::ui::sync_settings::SyncPanel::new(cx),
            phones: crate::ui::phone_settings::PhonePanel::new(cx),
            taste: Default::default(),
            custom: None,
            custom_field: Field::new(cx.focus_handle(), 8, false),
            custom_status: SharedString::default(),
            update_detail: false,
            health_open: false,
            unfolded: Default::default(),
        }
    }

    pub(crate) fn field(&mut self, which: KeyField) -> &mut Field {
        match which {
            KeyField::Tmdb => &mut self.tmdb,
            KeyField::Subdl => &mut self.subdl,
            KeyField::OsUser => &mut self.os_user,
            KeyField::OsPassword => &mut self.os_password,
        }
    }
}

/// The text fields on the keys section.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyField {
    Tmdb,
    Subdl,
    OsUser,
    OsPassword,
}

/// An ordered language list on the playback section.
#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    Audio,
    Subtitles,
}

impl List {
    fn get(self, s: &mut ProfileSettings) -> &mut Vec<String> {
        match self {
            List::Audio => &mut s.audio_languages,
            List::Subtitles => &mut s.subtitle_languages,
        }
    }

    fn id(self) -> &'static str {
        match self {
            List::Audio => "audio",
            List::Subtitles => "subtitle",
        }
    }
}

pub(crate) fn label(text: impl Into<SharedString>) -> gpui::Div {
    div().text_color(rgb(MUTED)).child(text.into())
}

/// An explanatory sentence that screen readers also read.
pub(crate) fn note(id: &'static str, text: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    let text = text.into();
    div()
        .id(id)
        .role(Role::Paragraph)
        .aria_label(text.clone())
        .text_sm()
        .text_color(rgb(MUTED))
        .child(text)
}

pub(crate) fn section(title: &'static str) -> gpui::Stateful<gpui::Div> {
    section_beside(title, None)
}

/// A [`section`] with a few words beside its heading.
pub(crate) fn section_beside(
    title: &'static str,
    beside: Option<gpui::AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(title)
        .role(Role::Group)
        .aria_label(title)
        .flex()
        .flex_col()
        .gap_4()
        .p_5()
        .rounded_lg()
        .bg(rgb(0x16152a))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .child(
                    div()
                        .id("heading")
                        .role(Role::Heading)
                        .aria_level(2)
                        .aria_label(title)
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .children(beside),
        )
}

/// A named row. Screen readers announce the name with its choices.
pub(crate) fn setting(name: &'static str, control: impl IntoElement) -> gpui::Stateful<gpui::Div> {
    setting_from(name, control, BESIDE)
}

/// A [`setting`] whose controls are few, and stay beside its name in a
/// narrow window too.
pub(crate) fn short_setting(
    name: &'static str,
    control: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    setting_from(name, control, 21.25)
}

/// A setting that unfolds to a form, which has the whole line once `open`.
pub(crate) fn folding_setting(
    open: bool,
    name: &'static str,
    control: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    match open {
        true => setting(name, control),
        false => short_setting(name, control),
    }
}

fn setting_from(
    name: &'static str,
    control: impl IntoElement,
    least_rems: f32,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(name)
        .role(Role::Group)
        .aria_label(name)
        .flex()
        .flex_wrap()
        .items_start()
        .gap_3()
        // In rems, so a larger text size keeps each label on one line. Its
        // text is level with that of the first row of controls, however
        // many rows there are.
        .child(
            div()
                .w(gpui::rems(11.875))
                .flex_none()
                .pt(px(9.))
                .child(name),
        )
        // In a narrow window the control goes under its name, with the whole
        // line to itself.
        .child(
            div()
                .flex_grow(1.)
                .flex_basis(gpui::rems(least_rems))
                // A line narrower than that is still wide enough.
                .max_w_full()
                .min_w_0()
                .debug_selector(move || format!("setting-{name}"))
                .child(control),
        )
}

/// The window's least height that holds the list of parts with what each has.
const ROOMY_REMS: f32 = 38.;

/// The least a setting's controls need to stand beside its name, in rems.
const BESIDE: f32 = 30.;

/// A named line of text, in the same two columns as [`setting`].
pub(crate) fn fact(name: &'static str, text: impl IntoElement) -> gpui::Stateful<gpui::Div> {
    div()
        .id(name)
        .role(Role::Group)
        .aria_label(name)
        .flex()
        .flex_wrap()
        .items_start()
        .gap_3()
        .child(div().w(gpui::rems(11.875)).flex_none().child(name))
        .child(div().flex_1().min_w(px(280.)).pt(px(2.)).child(text))
}

pub(crate) fn choices() -> gpui::Div {
    div().flex().flex_wrap().gap_2()
}

/// A radio or check button that Tab reaches. `id` must be unique on the page.
pub(crate) fn chip(id: String, text: String, role: Role, on: bool) -> gpui::Stateful<gpui::Div> {
    crate::ui::style::tabbable(plain_chip(id, text, role, on))
}

/// A radio or check button, for pages that move between them with their
/// own keys. `id` must be unique on the page.
pub(crate) fn plain_chip(
    id: String,
    text: String,
    role: Role,
    on: bool,
) -> gpui::Stateful<gpui::Div> {
    let selector = id.clone();
    crate::ui::style::chip_style(on)
        .debug_selector(move || selector)
        .id(SharedString::from(id))
        .role(role)
        .aria_label(SharedString::from(text.clone()))
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .text_sm()
        .child(if role == Role::CheckBox {
            format!("{} {text}", if on { "✓" } else { "○" })
        } else {
            text
        })
}

/// A size setting, kept in MiB, as the rest of the app writes sizes: a
/// round amount without its ".0".
pub(crate) fn size(mib: u64) -> String {
    let text = crate::ui::style::size(mib << 20);
    text.replace(".0 GB", " GB")
}

impl Shell {
    pub fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_none() {
            return;
        }
        if self.page != Page::Settings {
            self.settings_page.scroll_to_top();
        }
        self.navigate(Page::Settings);
        self.reload_sources();
        self.read_programs(None, cx);
        self.reload_sync(window, cx);
        self.load_taste(cx);
        self.settings_page.focus.focus(window, cx);
        cx.notify();
    }

    /// Open Settings at `category`.
    pub(crate) fn show_settings_at(
        &mut self,
        category: Category,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_settings(window, cx);
        self.choose_category(category, cx);
    }

    /// Settings at the viewer's own sources, with the keys on what there is
    /// to choose from: most of it needs no source at all.
    pub(crate) fn set_up_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings_at(Category::Sources, window, cx);
        let page = &self.settings_page;
        page.parts.show(&page.scroll, 1);
        page.sources.choice.focus(window, cx);
        cx.notify();
    }

    /// The steps to the viewer's indexers and the form for them, ready to be
    /// typed in.
    pub(crate) fn add_an_indexer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_page.unfolded.insert("add-program");
        self.settings_page.steps.show(&self.settings_page.scroll, 0);
        self.settings_page
            .sources
            .program_url
            .focus
            .focus(window, cx);
        cx.notify();
    }

    /// Show `category`, from its top.
    pub(crate) fn choose_category(&mut self, category: Category, cx: &mut Context<Self>) {
        if self.settings_page.category != category {
            self.settings_page.category = category;
            self.settings_page.scroll_to_top();
        }
        let page = &self.settings_page;
        if let Some(place) = Category::ALL.iter().position(|c| *c == category) {
            page.tab_rows.show(&page.tabs_scroll, place);
        }
        cx.notify();
    }

    /// Up and Down move through the list of parts, and show each.
    fn tabs_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = Category::ALL
            .iter()
            .position(|c| *c == self.settings_page.category)
            .unwrap_or(0);
        let to = match event.keystroke.key.as_str() {
            "up" | "left" => at.checked_sub(1),
            "down" | "right" => Some(at + 1).filter(|i| *i < Category::ALL.len()),
            "home" => Some(0),
            "end" => Some(Category::ALL.len() - 1),
            "enter" | "space" => {
                // Into the part shown.
                self.settings_page.focus.focus(window, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        if let Some(to) = to {
            self.choose_category(Category::ALL[to], cx);
        }
    }

    fn category_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use crate::ui::style::{FOCUS, HOVER, SELECTED};
        let shown = self.settings_page.category;
        let focused = self.settings_page.tabs.is_focused(window);
        // What each part holds is said while there is room for all of them.
        let roomy = window.viewport_size().height / window.rem_size() >= ROOMY_REMS;
        let mut list = div()
            .on_children_prepainted(self.settings_page.tab_rows.record())
            .flex()
            .flex_col()
            .gap_1();
        let frame = div()
            .id("settings-tabs")
            .debug_selector(|| "settings-tabs".into())
            .role(Role::TabList)
            .aria_label("Settings")
            .track_focus(&self.settings_page.tabs)
            .on_key_down(cx.listener(Self::tabs_key))
            .flex_none()
            .w(gpui::rems(15.))
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.settings_page.tabs_scroll)
            .pl_6()
            .pr_2()
            .py_2();
        for category in Category::ALL {
            let on = category == shown;
            list = list.child(
                div()
                    .id(category.id())
                    .debug_selector(move || category.id().into())
                    .role(Role::Tab)
                    .aria_label(category.name())
                    .aria_selected(on)
                    // Assistive technology follows the arrows.
                    .when(on && focused, |tab| tab.aria_active_descendant())
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(if on && focused { FOCUS } else { 0x100f1c }))
                    .when(on, |tab| tab.bg(rgb(SELECTED)))
                    .hover(|tab| tab.bg(rgb(HOVER)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_category(category, cx);
                        this.settings_page.tabs.focus(window, cx);
                    }))
                    .child(
                        div()
                            .when(on, |name| name.font_weight(FontWeight::SEMIBOLD))
                            .child(category.name()),
                    )
                    .when(roomy, |tab| {
                        tab.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(category.hint()),
                        )
                    }),
            );
        }
        frame.child(list)
    }

    /// Change the active profile's settings and save them.
    pub(crate) fn change_profile(
        &mut self,
        change: impl FnOnce(&mut ProfileSettings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let mut next = self.settings.clone();
        change(&mut next);
        if next == self.settings {
            return;
        }
        if let Err(invalid) = next.validate() {
            self.notice = format!("Not saved: {}", invalid[0]).into();
            cx.notify();
            return;
        }
        let previous = std::mem::replace(&mut self.settings, next.clone());
        let before = previous.clone();
        let reply = self
            .store
            .run(move |r| r.change_profile_settings(profile, &before, &next));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update(cx, |shell, cx| match saved {
                // Preparation and quality choices change background work.
                Ok(()) => {
                    shell.background(BackgroundCommand::Reconcile);
                    shell.sync_command(crate::sync::Command::Nudge);
                }
                Err(e) => {
                    if shell.profile.as_ref().map(|p| p.id) == Some(profile) {
                        shell.settings = previous;
                    }
                    shell.report(format!("Cannot save settings: {e:#}"), cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Take the active profile's settings as they are saved: another device
    /// changed them.
    pub(crate) fn reload_settings(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref().map(|p| p.id) else {
            return;
        };
        let before = self.settings.clone();
        let reply = self.store.run(move |r| r.profile_settings(profile));
        cx.spawn(async move |this, cx| {
            let saved = reply.await;
            let _ = this.update(cx, |shell, cx| {
                if shell.profile.as_ref().map(|p| p.id) != Some(profile) {
                    return;
                }
                match saved {
                    Ok(saved) if saved == shell.settings => {}
                    // The viewer changed one meanwhile: read them again,
                    // with that one saved.
                    Ok(_) if shell.settings != before => shell.reload_settings(cx),
                    Ok(saved) => {
                        shell.settings = saved;
                        cx.notify();
                    }
                    Err(e) => log::warn!("Cannot read settings: {e:#}"),
                }
            });
        })
        .detach();
    }

    /// Give background work the current keys, sources and device settings.
    pub(crate) fn providers_changed(&self) {
        if let Some(live) = &self.live {
            live.update(&self.credentials, &self.device);
        }
        self.background(BackgroundCommand::Device(self.device.clone()));
    }

    pub(crate) fn change_device(
        &mut self,
        change: impl FnOnce(&mut DeviceSettings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.device.clone();
        change(&mut next);
        if next == self.device {
            return;
        }
        if let Err(invalid) = next.validate() {
            self.notice = format!("Not saved: {}", invalid[0]).into();
            cx.notify();
            return;
        }
        let previous = std::mem::replace(&mut self.device, next.clone());
        if let Some(tray) = &self.tray {
            tray.set_paused(next.background_paused);
        }
        // Withdrawing the allowance ends public transfers now, not at the
        // next title. Named peers never needed it.
        let torrent_playing = self
            .session
            .as_ref()
            .is_some_and(|s| s.space.is_some() || s.switcher.pending.is_some());
        if previous.torrents_allowed
            && !next.torrents_allowed
            && self.config.peers.is_empty()
            && torrent_playing
        {
            self.send(Action::Quit);
            self.notice = "Stopped playback: torrent transfers are no longer allowed".into();
        }
        if previous.torrents_allowed && !next.torrents_allowed && self.config.peers.is_empty() {
            self.stop_resolving("Stopped: torrent transfers are no longer allowed");
            self.discover.cancel_adding();
            // Queued again, to continue once transfers are allowed.
            self.downloads.stop_for_quit();
            // What phones have open ends with their server, which starts anew
            // for the films that are here.
            self.serve_phones(window, cx);
            std::thread::spawn(crate::sources::stop_handover);
        }
        if !previous.torrents_allowed && next.torrents_allowed {
            self.reload_downloads(cx);
            // The torrent the viewer chose before they allowed them.
            if self.page == Page::Import
                && let Some(chosen) = self.import.waiting.take()
            {
                self.resolve_input(chosen, window, cx);
            }
        }
        self.providers_changed();
        let reply = self.store.run(move |r| r.save_device_settings(&next));
        cx.spawn_in(window, async move |this, cx| {
            if let Err(e) = reply.await {
                let _ = this.update(cx, |shell, cx| {
                    shell.device = previous;
                    shell.providers_changed();
                    shell.report(format!("Cannot save settings: {e:#}"), cx);
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Check the pasted token with TMDB, then keep it. A token TMDB
    /// refuses stays in the field to be corrected; one that cannot be
    /// checked now is kept, and said so.
    fn save_key(&mut self, cx: &mut Context<Self>) {
        let key = self.settings_page.tmdb.text.trim().to_owned();
        if key.is_empty() {
            self.settings_page.key_status = "Paste a token first".into();
            cx.notify();
            return;
        }
        // The same TMDB page shows a short API Key above the token: the
        // one pasted most by mistake.
        if key.len() == 32 && key.chars().all(|c| c.is_ascii_hexdigit()) {
            self.settings_page.key_status = "That is the short API Key. Copy the API Read Access \
                 Token from the same page instead: the long one, starting with eyJ."
                .into();
            cx.notify();
            return;
        }
        self.settings_page.key_status = "Checking the token with TMDB…".into();
        self.settings_page.key_unchecked = false;
        self.settings_page.key_checking = true;
        self.settings_page.key_check += 1;
        let asked_last = self.settings_page.key_check;
        let http = self.http.clone();
        let check = self.check_token;
        let asked = key.clone();
        let checking = cx.background_spawn(async move { check(&http, &asked) });
        cx.spawn(async move |this, cx| {
            let checked = checking.await;
            let _ = this.update(cx, |shell, cx| {
                if shell.settings_page.key_check != asked_last {
                    return;
                }
                shell.settings_page.key_checking = false;
                shell.key_checked(key, checked, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn key_checked(
        &mut self,
        key: String,
        checked: torflix_providers::Result<()>,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.tmdb.text.trim() != key {
            // Changed while it was checked: the new text is saved afresh.
            self.settings_page.key_status = "The token was changed. Press Save to check it.".into();
            cx.notify();
            return;
        }
        if let Err(e) = &checked
            && refused(e)
        {
            self.settings_page.key_status = "TMDB refused this token. Copy the API Read Access \
                 Token (the long one) from your TMDB account's API page."
                .into();
            cx.notify();
            return;
        }
        let kept = match self.credentials.set(TMDB, &key) {
            Storage::Os => String::new(),
            Storage::Session { reason } => {
                log::warn!("The credential store refused the TMDB token: {reason}");
                " This computer would not keep it, so it lasts until Torflix quits.".to_owned()
            }
        };
        self.settings_page.key_unchecked = checked.is_err();
        self.settings_page.key_status = match checked {
            Ok(()) => format!("Connected. Discover and Home's suggestions use TMDB now.{kept}"),
            Err(e) => {
                log::warn!("Cannot check the TMDB token: {e}");
                format!("Saved, but TMDB did not answer to check it.{kept}")
            }
        }
        .into();
        self.settings_page.tmdb.text.clear();
        self.settings_page.tmdb_saved = true;
        self.settings_page.connected = true;
        self.posters.set_fetch(Some(self.http.clone()));
        self.providers_changed();
        cx.notify();
    }

    /// Ask TMDB again about the saved token, after it did not answer.
    fn recheck_key(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.credentials.get(TMDB) else {
            return;
        };
        self.settings_page.tmdb.text = key;
        self.save_key(cx);
    }

    /// Settings where the TMDB token goes, with the field ready for it.
    pub(crate) fn connect_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Settings {
            self.settings_page.connect_from = Some(self.page);
        }
        self.show_settings_at(Category::Accounts, window, cx);
        self.settings_page.tmdb.focus.focus(window, cx);
        cx.notify();
    }

    fn remove_key(&mut self, cx: &mut Context<Self>) {
        self.settings_page.key_status = match self.credentials.delete(TMDB) {
            Ok(()) => "Removed".into(),
            Err(e) => {
                log::warn!("Cannot remove the TMDB token: {e}");
                "It could not be removed. Unlock this computer's credential store, then try again."
                    .into()
            }
        };
        self.settings_page.tmdb_saved = self.credentials.has(TMDB);
        self.settings_page.connected = false;
        if !self.settings_page.tmdb_saved {
            self.posters.set_fetch(None);
        }
        self.providers_changed();
        cx.notify();
    }

    fn settings_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A key a field left to the platform to make text of.
        if self.deferred {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" | "backspace" => self.go_back(window, cx),
            "h" => self.show_home_fresh(window, cx),
            "i" => self.focus_indexer_order(window, cx),
            _ => {}
        }
    }

    /// Type `which` in: its field opens with the value now, selected.
    fn open_custom(&mut self, which: Custom, window: &mut Window, cx: &mut Context<Self>) {
        let shown = which.shown(&self.device);
        let page = &mut self.settings_page;
        page.custom = Some(which);
        page.custom_status = SharedString::default();
        page.custom_field.text = shown;
        page.custom_field.select_all();
        page.custom_field.focus.focus(window, cx);
        cx.notify();
    }

    fn close_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_page.custom = None;
        self.settings_page.custom_status = SharedString::default();
        self.settings_page.focus.focus(window, cx);
        cx.notify();
    }

    fn save_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(which) = self.settings_page.custom else {
            return;
        };
        let mut device = self.device.clone();
        match which.read(&self.settings_page.custom_field.text, &mut device) {
            Ok(()) => {
                self.change_device(|d| *d = device, window, cx);
                self.close_custom(window, cx);
            }
            Err(why) => {
                self.settings_page.custom_status = why.into();
                cx.notify();
            }
        }
    }

    pub(crate) fn custom_typed(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.custom_field.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.settings_page.custom_field.key(event, cx) {
            Outcome::Submit => self.save_custom(window, cx),
            Outcome::Cancel => self.close_custom(window, cx),
            Outcome::Changed => self.settings_page.custom_status = SharedString::default(),
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    /// The Custom choice beside `which`'s presets, and its field while it
    /// is open. `preset` is whether the value now is one of them.
    fn custom_choice(
        &mut self,
        which: Custom,
        preset: bool,
        now: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let text = if preset {
            "Custom…".to_owned()
        } else {
            format!("Custom: {now}")
        };
        let mut parts = vec![
            chip(
                format!("{}-custom", which.id()),
                text,
                Role::RadioButton,
                !preset,
            )
            .on_click(cx.listener(move |this, _, w, cx| this.open_custom(which, w, cx)))
            .into_any_element(),
        ];
        if self.settings_page.custom != Some(which) {
            return parts;
        }
        let page = &self.settings_page;
        let field = page
            .custom_field
            .render(
                SharedString::from(format!("{}-custom-field", which.id())),
                &format!("Custom value in {}", which.unit()),
                "",
                window,
            )
            // A number's width, not a sentence's.
            .min_w(px(0.))
            .w_full()
            .on_key_down(cx.listener(Self::custom_typed))
            .on_click(cx.listener(|this, _, window, cx| {
                this.settings_page.custom_field.focus.focus(window, cx);
                cx.notify();
            }));
        let status = page.custom_status.clone();
        parts.push(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(div().w(gpui::rems(7.)).child(field))
                .child(label(which.unit()))
                .child(
                    crate::ui::style::button("custom-save", "Save", true)
                        .on_click(cx.listener(|this, _, w, cx| this.save_custom(w, cx))),
                )
                .child(
                    crate::ui::style::button("custom-cancel", "Cancel", false)
                        .on_click(cx.listener(|this, _, w, cx| this.close_custom(w, cx))),
                )
                .when(!status.is_empty(), |row| {
                    row.child(
                        div()
                            .id("custom-status")
                            .debug_selector(|| "custom-status".into())
                            .role(Role::Alert)
                            .aria_label(status.clone())
                            .text_sm()
                            .text_color(rgb(crate::ui::style::WARNING))
                            .child(status),
                    )
                })
                .into_any_element(),
        );
        parts
    }

    fn key_field(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.typed(KeyField::Tmdb, event, window, cx);
    }

    pub(crate) fn typed(
        &mut self,
        which: KeyField,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.field(which).defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.settings_page.field(which).key(event, cx) {
            Outcome::Submit => match which {
                KeyField::Tmdb => self.save_key(cx),
                KeyField::Subdl => self.save_subdl(cx),
                KeyField::OsUser => self.settings_page.os_password.focus.focus(window, cx),
                KeyField::OsPassword => self.save_login(cx),
            },
            Outcome::Cancel => {
                self.settings_page.field(which).text.clear();
                self.settings_page.focus.focus(window, cx);
            }
            Outcome::Changed if which == KeyField::Tmdb => {
                self.settings_page.key_status = SharedString::default()
            }
            Outcome::Changed => self.settings_page.subtitle_status = SharedString::default(),
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    fn stored(&self, what: &str, storage: Storage) -> SharedString {
        match storage {
            Storage::Os => format!("{what} saved in the system credential store").into(),
            Storage::Session { reason } => {
                log::warn!("The credential store refused {what}: {reason}");
                format!("{what} kept until Torflix quits: this computer would not store it.").into()
            }
        }
    }

    fn save_subdl(&mut self, cx: &mut Context<Self>) {
        let key = self.settings_page.subdl.text.trim().to_owned();
        if key.is_empty() {
            self.settings_page.subtitle_status = "Paste a SubDL key first".into();
        } else {
            let storage = self.credentials.set(SUBDL, &key);
            self.settings_page.subtitle_status = self.stored("SubDL key", storage);
            self.settings_page.subdl.text.clear();
            self.settings_page.subdl_saved = true;
            self.providers_changed();
        }
        cx.notify();
    }

    fn save_login(&mut self, cx: &mut Context<Self>) {
        let user = self.settings_page.os_user.text.trim().to_owned();
        let password = self.settings_page.os_password.text.clone();
        if user.is_empty() || password.is_empty() || user.contains('\n') {
            self.settings_page.subtitle_status =
                "Enter your OpenSubtitles user name and password".into();
        } else {
            let storage = self
                .credentials
                .set(OPENSUBTITLES_LOGIN, &format!("{user}\n{password}"));
            self.settings_page.subtitle_status = self.stored("OpenSubtitles login", storage);
            self.settings_page.os_user.text.clear();
            self.settings_page.os_password.text.clear();
            self.settings_page.os_saved = true;
            self.providers_changed();
        }
        cx.notify();
    }

    fn forget_credential(&mut self, name: &'static str, cx: &mut Context<Self>) {
        self.settings_page.subtitle_status = match self.credentials.delete(name) {
            Ok(()) => "Removed".into(),
            Err(e) => {
                log::warn!("Cannot remove {name}: {e}");
                "It could not be removed. Unlock this computer's credential store, then try again."
                    .into()
            }
        };
        self.settings_page.subdl_saved = self.credentials.has(SUBDL);
        self.settings_page.os_saved = self.credentials.has(OPENSUBTITLES_LOGIN);
        self.providers_changed();
        cx.notify();
    }

    /// An ordered list of languages: each with a button to move it up and
    /// one to remove it, then the languages that can be added.
    /// The chip that shows the rest of a long list of choices, or folds it
    /// away again: what is chosen stays in sight either way.
    pub(crate) fn fold(
        &self,
        id: &'static str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let open = self.settings_page.unfolded.contains(id);
        plain_chip(
            format!("fold-{id}"),
            match open {
                true => "Show less ▴".to_owned(),
                false => format!("{text} ▾"),
            },
            Role::Button,
            false,
        )
        .aria_label(SharedString::from(text.to_owned()))
        .aria_expanded(open)
        .on_click(cx.listener(move |this, _, _, cx| {
            let unfolded = &mut this.settings_page.unfolded;
            if !unfolded.remove(id) {
                unfolded.insert(id);
                if matches!(id, "add-program" | "add-indexer") {
                    let page = &this.settings_page;
                    page.steps.show(&page.scroll, 0);
                }
            }
            cx.notify();
        }))
    }

    fn language_list(&mut self, list: List, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut settings = self.settings.clone();
        let current = list.get(&mut settings).clone();
        let prefix = list.id();
        let mut chosen = choices().items_center();
        for (i, code) in current.iter().enumerate() {
            let name = language_name(code).to_owned();
            let code_up = code.clone();
            let code_remove = code.clone();
            let mut item = div()
                .id(SharedString::from(format!("{prefix}-chosen-{code}")))
                .role(Role::ListItem)
                .aria_label(SharedString::from(format!("{}. {name}", i + 1)))
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(0x24233a))
                .child(format!("{}. {name}", i + 1));
            if i > 0 {
                item = item.child(
                    button_style(false)
                        .debug_selector({
                            let selector = format!("{prefix}-up-{code}");
                            move || selector
                        })
                        .id(SharedString::from(format!("{prefix}-up-{code}")))
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!("Prefer {name} earlier")))
                        .text_sm()
                        .child("↑")
                        .on_click(cx.listener(move |this, _, w, cx| {
                            let code = code_up.clone();
                            this.change_profile(
                                move |s| {
                                    let l = list.get(s);
                                    if let Some(i) = l.iter().position(|c| *c == code)
                                        && i > 0
                                    {
                                        l.swap(i, i - 1);
                                    }
                                },
                                w,
                                cx,
                            )
                        })),
                );
            }
            item = item.child(
                button_style(false)
                    .debug_selector({
                        let selector = format!("{prefix}-remove-{code}");
                        move || selector
                    })
                    .id(SharedString::from(format!("{prefix}-remove-{code}")))
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("Remove {name}")))
                    .text_sm()
                    .child("✕")
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let code = code_remove.clone();
                        this.change_profile(move |s| list.get(s).retain(|c| *c != code), w, cx)
                    })),
            );
            chosen = chosen.child(item);
        }
        if current.is_empty() {
            chosen = chosen.child(label("None: the file's default"));
        }
        let fold = match list {
            List::Audio => "audio-languages",
            List::Subtitles => "subtitle-languages",
        };
        let open = self.settings_page.unfolded.contains(fold);
        chosen = chosen.child(self.fold(fold, "Add a language", cx));
        let mut add = choices().items_center();
        let mut addable: Vec<&str> = Vec::new();
        if list == List::Audio {
            addable.push(ORIGINAL);
        }
        addable.extend(LANGUAGES.iter().map(|(code, _, _)| *code));
        for code in addable
            .into_iter()
            .filter(|c| !current.iter().any(|l| l == c))
        {
            let name = language_name(code).to_owned();
            add = add.child(
                chip(
                    format!("{prefix}-add-{code}"),
                    format!("+ {name}"),
                    Role::Button,
                    false,
                )
                .aria_label(SharedString::from(format!("Add {name}")))
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(move |s| list.get(s).push(code.to_owned()), w, cx)
                })),
            );
        }
        div()
            .id(SharedString::from(format!("{prefix}-languages")))
            .role(Role::List)
            .aria_label(match list {
                List::Audio => "Spoken languages, best first",
                List::Subtitles => "Subtitle languages, best first",
            })
            .flex()
            .flex_col()
            .gap_2()
            .child(chosen)
            .when(open, |list| list.child(add))
    }

    fn playback_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = self.settings.clone();
        let radio = |id: String, text: String, on: bool| chip(id, text, Role::RadioButton, on);
        let spoken = self.language_list(List::Audio, cx);
        let subtitle_language = self.language_list(List::Subtitles, cx);
        let mut understood = choices();
        let all = self.settings_page.unfolded.contains("understood");
        for (code, _, name) in LANGUAGES
            .iter()
            .filter(|(code, _, _)| all || s.understood.iter().any(|l| l == code))
        {
            understood = understood.child(
                chip(
                    format!("understood-{code}"),
                    (*name).into(),
                    Role::CheckBox,
                    s.understood.iter().any(|l| l == code),
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(
                        |s| {
                            if let Some(i) = s.understood.iter().position(|l| l == code) {
                                s.understood.remove(i);
                            } else {
                                s.understood.push((*code).into());
                            }
                        },
                        w,
                        cx,
                    )
                })),
            );
        }
        understood = understood.child(self.fold("understood", "Other languages", cx));
        let toggle = |id: &'static str, text: &'static str, on: bool| {
            chip(id.into(), text.into(), Role::CheckBox, on)
        };
        let description = toggle(
            "audio-description",
            "Prefer audio description",
            s.audio_description,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_profile(|s| s.audio_description = !s.audio_description, w, cx)
        }));
        let accessibility = toggle(
            "accessibility",
            "Prefer subtitles for the deaf and hard of hearing (SDH)",
            s.accessibility,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_profile(|s| s.accessibility = !s.accessibility, w, cx)
        }));
        let online = toggle(
            "online-subtitles",
            "Look online when a title has none",
            s.online_subtitles,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_profile(|s| s.online_subtitles = !s.online_subtitles, w, cx)
        }));
        let mut mode = choices();
        for m in SubtitleMode::ALL {
            mode = mode.child(
                radio(
                    format!("subtitles-{m:?}"),
                    m.label().into(),
                    s.subtitles == m,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(|s| s.subtitles = m, w, cx)
                })),
            );
        }
        let mut framing = choices();
        for (f, name) in [(Framing::Fit, "Fit"), (Framing::Fill, "Fill")] {
            framing = framing.child(
                radio(format!("framing-{name}"), name.into(), s.framing == f).on_click(
                    cx.listener(move |this, _, w, cx| {
                        this.change_profile(|s| s.framing = f, w, cx)
                    }),
                ),
            );
        }
        let step = |id: &'static str, text: &'static str, description: &'static str| {
            button_style(false)
                .id(id)
                .role(Role::Button)
                .aria_label(description)
                .child(text)
        };
        // These two reach what plays now as well.
        let lift = i32::from(SUBTITLE_LIFT_STEP);
        let lift = choices()
            .items_center()
            .child(step("lift-down", "−", "Lower subtitles").on_click(
                cx.listener(move |this, _, w, cx| this.perform(Action::Subtitle(-lift), w, cx)),
            ))
            .child(
                div()
                    .id("lift-value")
                    .role(Role::Status)
                    .aria_label(SharedString::from(format!(
                        "Subtitles raised {}%",
                        s.subtitle_lift
                    )))
                    .w(px(90.))
                    .text_center()
                    .child(format!("Raised {}%", s.subtitle_lift)),
            )
            .child(step("lift-up", "+", "Raise subtitles").on_click(
                cx.listener(move |this, _, w, cx| this.perform(Action::Subtitle(lift), w, cx)),
            ));
        let volume = choices()
            .items_center()
            .child(
                step("volume-down", "−", "Lower volume").on_click(cx.listener(|this, _, w, cx| {
                    this.change_profile(|s| s.volume = s.volume.saturating_sub(5), w, cx)
                })),
            )
            .child(
                div()
                    .id("volume-value")
                    .role(Role::Status)
                    .aria_label(SharedString::from(format!("Volume {}%", s.volume)))
                    .w(px(90.))
                    .text_center()
                    .child(format!("{}%", s.volume)),
            )
            .child(step("volume-up", "+", "Raise volume").on_click(cx.listener(
                |this, _, w, cx| this.change_profile(|s| s.volume = (s.volume + 5).min(100), w, cx),
            )));
        let mut subtitle_size = choices();
        for size in SUBTITLE_SIZES {
            subtitle_size = subtitle_size.child(
                radio(
                    format!("subtitle-size-{size}"),
                    format!("{size}%"),
                    s.subtitle_size == *size,
                )
                .on_click(cx.listener(move |this, _, w, cx| this.size_subtitles(*size, w, cx))),
            );
        }
        let name = self
            .profile
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_default();
        section("Playback")
            .child(note(
                "playback-note",
                format!(
                    "For {name}. Other profiles keep their own. Changes apply from the next title you play; the player's own panels change what plays now."
                ),
            ))
            .child(setting("Spoken languages", spoken))
            .child(setting("Accessible audio", choices().child(description)))
            .child(setting("Languages I understand", understood))
            .child(setting("Subtitles", mode))
            .child(setting("Subtitle languages", subtitle_language))
            .child(setting("Accessible subtitles", choices().child(accessibility)))
            .child(setting("Online subtitles", choices().child(online)))
            .child(note(
                "languages-note",
                "Torflix plays the first spoken language a file has, and Original is the language \
                 the title was made in. Auto shows subtitles when the audio is in a language you \
                 do not understand. A series can keep its own choice: use the Audio or Subtitles \
                 panel while an episode plays.",
            ))
            .child(setting("Subtitle position", lift))
            .child(setting("Subtitle size", subtitle_size))
            .child(setting("Framing", framing))
            .child(setting("Volume", volume))
    }

    /// Home, the next episode and how large the interface reads.
    fn home_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = self.settings.clone();
        let mut genres = choices();
        for genre in GENRES {
            genres = genres.child(
                chip(
                    format!("liked-{genre}"),
                    (*genre).into(),
                    Role::CheckBox,
                    s.genres.iter().any(|g| g == genre),
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(
                        |s| match s.genres.iter().position(|g| g == genre) {
                            Some(i) => {
                                s.genres.remove(i);
                            }
                            None => s.genres.push((*genre).into()),
                        },
                        w,
                        cx,
                    );
                    this.refresh(None, w, cx);
                    this.refresh_suggestions(w, cx);
                })),
            );
        }
        let autoplay = choices().child(
            chip(
                "autoplay".into(),
                "Play the next episode on its own".into(),
                Role::CheckBox,
                s.autoplay,
            )
            .on_click(cx.listener(|this, _, w, cx| {
                this.change_profile(|s| s.autoplay = !s.autoplay, w, cx)
            })),
        );
        let marks = choices().child(
            chip(
                "online-marks".into(),
                "Look online for where they are".into(),
                Role::CheckBox,
                s.online_marks,
            )
            .on_click(cx.listener(|this, _, w, cx| {
                this.change_profile(|s| s.online_marks = !s.online_marks, w, cx)
            })),
        );
        let mut text = choices();
        for size in TEXT_SIZES {
            text = text.child(
                chip(
                    format!("text-size-{size}"),
                    format!("{size}%"),
                    Role::RadioButton,
                    s.text_size == *size,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(|s| s.text_size = *size, w, cx)
                })),
            );
        }
        section("Home and reading")
            .child(setting("Genres I like", genres))
            .child(note(
                "genres-note",
                "Recommended starts from these, until there is a history to go by. See \
                 Recommendations for what else counts.",
            ))
            .child(setting("Next episode", autoplay))
            .child(note(
                "autoplay-note",
                "Over an episode's end credits, or its last 40 seconds when nothing says where \
                 they start (a short one's last quarter), the player offers the next one. With \
                 this on, it plays as soon as this one ends; Play now skips the rest, and Watch credits \
                 plays them to the end and stops there. With it off, the next one waits for you.",
            ))
            .child(setting("Intros and credits", marks))
            .child(note(
                "marks-note",
                "An episode's intro can be skipped with Enter while it plays. The file's own \
                 chapters say where the intro and the credits are; most files have none, and \
                 with this on the player asks IntroDB (introdb.app), which viewers fill in. It \
                 is sent the series' IMDb ID and the episode's number, and nothing about you. \
                 Nothing is asked when an episode plays from a download.",
            ))
            .child(setting(
                "Trailers",
                note(
                    "trailers-note",
                    "Trailer, on the page of a film or series that has one, plays it from \
                     YouTube. YouTube then sees this computer's address and which trailer it \
                     is, as it would from a browser. Torflix asks it for nothing until Trailer \
                     is pressed, and a trailer leaves nothing in the history.",
                ),
            ))
            .child(setting("Text size", text))
            .child(note(
                "text-size-note",
                "Scales text and spacing on top of the system's own display scaling, as far as \
                 the window has room: a small window shows less. F1 lists every keyboard \
                 shortcut.",
            ))
    }

    fn device_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let d = self.device.clone();
        let mut cache = choices();
        for mib in CACHE_SIZES {
            cache = cache.child(
                chip(
                    format!("cache-{mib}"),
                    size(*mib),
                    Role::RadioButton,
                    d.cache_limit_mib == *mib,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_device(|d| d.cache_limit_mib = *mib, w, cx)
                })),
            );
        }
        cache = cache.children(self.custom_choice(
            Custom::Cache,
            CACHE_SIZES.contains(&d.cache_limit_mib),
            size(d.cache_limit_mib),
            window,
            cx,
        ));
        let tray = chip(
            "close-to-tray".into(),
            "Hide to the tray".into(),
            Role::CheckBox,
            d.close_to_tray,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_device(|d| d.close_to_tray = !d.close_to_tray, w, cx)
        }));
        // Read each time: Windows' own settings can switch it off.
        let startup = self.startup.as_ref().map(|startup| {
            let on = startup.is_on();
            choices().child(
                chip(
                    "start-with-windows".into(),
                    "Start with Windows, in the tray".into(),
                    Role::CheckBox,
                    on,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Err(e)) = this.startup.as_ref().map(|s| s.set(!on)) {
                        this.report(format!("Cannot change what Windows starts: {e}"), cx);
                    }
                    cx.notify();
                })),
            )
        });
        let hwdec = chip(
            "hardware-decoding".into(),
            "Use the GPU when supported".into(),
            Role::CheckBox,
            d.hardware_decoding,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_device(|d| d.hardware_decoding = !d.hardware_decoding, w, cx)
        }));
        let folder = d
            .download_folder
            .clone()
            .unwrap_or_else(crate::downloads::default_root);
        let downloads = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(div().text_sm().child(folder.display().to_string()))
            .child(
                button_style(false)
                    .id("choose-download-folder")
                    .role(Role::Button)
                    .aria_label("Choose the download folder")
                    .on_click(cx.listener(|this, _, w, cx| this.choose_download_folder(w, cx)))
                    .child("Choose…"),
            )
            .when(d.download_folder.is_some(), |row| {
                row.child(
                    button_style(false)
                        .id("default-download-folder")
                        .role(Role::Button)
                        .aria_label("Use the default download folder")
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.change_device(|d| d.download_folder = None, w, cx)
                        }))
                        .child("Use default"),
                )
            });
        section("This device")
            .child(note(
                "device-note",
                "Shared by every profile on this computer.",
            ))
            .child(setting("Media cache", cache))
            .child(setting("Downloads", downloads))
            .child(note(
                "downloads-note",
                "Downloads are kept until you remove them and never count toward the media cache. \
                 New downloads go here; earlier ones stay where they are.",
            ))
            .child(setting(
                "Closing the window",
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(tray)
                    .child(label("Otherwise closing quits")),
            ))
            .when_some(startup, |section, startup| {
                section.child(setting("Starting", startup)).child(note(
                    "startup-note",
                    "When you sign in to Windows, Torflix starts with no window and keeps looking \
                     for new episodes. Click its tray icon to open it.",
                ))
            })
            .child(setting("Hardware decoding", choices().child(hwdec)))
    }

    fn following_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = self.settings.clone();
        let d = self.device.clone();
        let check =
            |id: &str, text: &str, on: bool| chip(id.into(), text.into(), Role::CheckBox, on);
        let prepare = check(
            "prepare",
            "Prepare the next episode of followed series",
            s.prepare,
        )
        .on_click(
            cx.listener(|this, _, w, cx| this.change_profile(|s| s.prepare = !s.prepare, w, cx)),
        );
        let mut amount = choices();
        for m in std::iter::once(None).chain(PREPARE_MINUTES.iter().copied().map(Some)) {
            let (id, text) = match m {
                None => ("prepare-automatic".to_owned(), "Automatic".to_owned()),
                Some(m) => (format!("prepare-minutes-{m}"), format!("{m} min")),
            };
            amount = amount.child(
                chip(id, text, Role::RadioButton, s.prepare_minutes == m).on_click(cx.listener(
                    move |this, _, w, cx| this.change_profile(|s| s.prepare_minutes = m, w, cx),
                )),
            );
        }
        let notify = choices()
            .child(
                check("notify-releases", "New episodes", s.notify_releases).on_click(cx.listener(
                    |this, _, w, cx| {
                        this.change_profile(|s| s.notify_releases = !s.notify_releases, w, cx)
                    },
                )),
            )
            .child(
                check("notify-ready", "Prepared starts", s.notify_ready).on_click(cx.listener(
                    |this, _, w, cx| {
                        this.change_profile(|s| s.notify_ready = !s.notify_ready, w, cx)
                    },
                )),
            )
            .child(
                check("notify-downloads", "Finished downloads", s.notify_downloads).on_click(
                    cx.listener(|this, _, w, cx| {
                        this.change_profile(|s| s.notify_downloads = !s.notify_downloads, w, cx)
                    }),
                ),
            );
        let rate = |mbps: u32| {
            if mbps == 0 {
                "Download limit only".to_owned()
            } else {
                format!("{mbps} Mbit/s")
            }
        };
        let mut limit = choices();
        for mbps in BACKGROUND_RATES {
            limit = limit.child(
                chip(
                    format!("background-{mbps}"),
                    rate(*mbps),
                    Role::RadioButton,
                    d.background_limit_mbps == *mbps,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_device(|d| d.background_limit_mbps = *mbps, w, cx)
                })),
            );
        }
        let background = choices()
            .child(
                check(
                    "background-paused",
                    "Pause background work",
                    d.background_paused,
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    this.change_device(|d| d.background_paused = !d.background_paused, w, cx)
                })),
            )
            .child(
                check("pause-on-battery", "Not on battery", d.pause_on_battery).on_click(
                    cx.listener(|this, _, w, cx| {
                        this.change_device(|d| d.pause_on_battery = !d.pause_on_battery, w, cx)
                    }),
                ),
            )
            // Only Windows is asked: see `platform::fullscreen`.
            .when(cfg!(windows), |background| {
                background.child(
                    check(
                        "pause-on-fullscreen",
                        "Not while a game or other app is fullscreen",
                        d.pause_on_fullscreen,
                    )
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.change_device(
                            |d| d.pause_on_fullscreen = !d.pause_on_fullscreen,
                            w,
                            cx,
                        )
                    })),
                )
            });
        section("Following")
            .child(note(
                "following-note",
                "Follow a series from its page in Discover. While Torflix runs, even hidden in \
                 the tray, it checks schedules and feeds, looks for aired episodes and can save \
                 the next one ahead in the media cache. Nothing runs while it is closed.",
            ))
            .child(setting("Preparation", choices().child(prepare)))
            .child(setting("How much of it", amount))
            .child(note(
                "prepare-note",
                "Automatic saves whole episodes: a new one of a series you are up to date with, \
                 and the next three of one you watch several of in a row. Of other series it \
                 saves the first 10 minutes, or 5 when you have left one alone for two months.",
            ))
            .child(setting("Notify me of", notify))
            .child(setting("Background work", background))
            .when(cfg!(windows), |section| {
                section.child(note(
                    "fullscreen-note",
                    "While a game, or anything else but Torflix, fills a screen, a video in a \
                     browser too, episodes can wait to be saved ahead. They go on by themselves \
                     afterwards. Downloads you ask for do not wait.",
                ))
            })
            .child(setting("Background transfers", limit))
            .child(note(
                "background-note",
                "Episodes saved ahead use at most three quarters of the media cache, and when room \
                 is short, those of series you have left alone go first. They are saved one at a \
                 time, after playback and downloads. Shared by every profile on this computer.",
            ))
    }

    /// How much torrents may take of the connection and the drive: one line
    /// until the viewer wants to change it.
    fn limits_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let d = self.device.clone();
        let rate = |mbps: u32| {
            if mbps == 0 {
                "Unlimited".to_owned()
            } else {
                format!("{mbps} Mbit/s")
            }
        };
        let mut download = choices();
        let mut upload = choices();
        for mbps in RATES {
            download = download.child(
                chip(
                    format!("download-{mbps}"),
                    rate(*mbps),
                    Role::RadioButton,
                    d.download_limit_mbps == *mbps,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_device(|d| d.download_limit_mbps = *mbps, w, cx)
                })),
            );
            upload = upload.child(
                chip(
                    format!("upload-{mbps}"),
                    rate(*mbps),
                    Role::RadioButton,
                    d.upload_limit_mbps == *mbps,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_device(|d| d.upload_limit_mbps = *mbps, w, cx)
                })),
            );
        }
        download = download.children(self.custom_choice(
            Custom::Download,
            RATES.contains(&d.download_limit_mbps),
            rate(d.download_limit_mbps),
            window,
            cx,
        ));
        upload = upload.children(self.custom_choice(
            Custom::Upload,
            RATES.contains(&d.upload_limit_mbps),
            rate(d.upload_limit_mbps),
            window,
            cx,
        ));
        let mut floor = choices();
        for mib in FLOORS {
            floor = floor.child(
                chip(
                    format!("floor-{mib}"),
                    size(*mib),
                    Role::RadioButton,
                    d.free_space_floor_mib == *mib,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_device(|d| d.free_space_floor_mib = *mib, w, cx)
                })),
            );
        }
        if !FLOORS.contains(&d.free_space_floor_mib) {
            floor = floor.child(label(size(d.free_space_floor_mib)));
        }
        let open = self.settings_page.unfolded.contains("limits");
        let now = format!(
            "Download {} · Upload {} · Keep {} free",
            rate(d.download_limit_mbps)
                .to_lowercase()
                .replace("mbit", "Mbit"),
            rate(d.upload_limit_mbps)
                .to_lowercase()
                .replace("mbit", "Mbit"),
            size(d.free_space_floor_mib)
        );
        section("Transfer limits")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id("limits-now")
                            .role(Role::Status)
                            .aria_label(SharedString::from(now.clone()))
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(now),
                    )
                    .child(self.fold("limits", "Change", cx)),
            )
            .when(open, |section| {
                section
                    .child(setting("Download limit", download))
                    .child(setting("Upload limit", upload))
                    .child(setting("Keep free on the cache drive", floor))
                    .child(note(
                        "floor-note",
                        "Torrent playback will not start, and stops, saving its position, when \
                         the cache drive has less free space than this.",
                    ))
            })
    }

    fn keys_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let page = &self.settings_page;
        let storage = match self.credentials.storage() {
            Storage::Os => "Keys are kept in the system credential store.".to_owned(),
            Storage::Session { .. } => "This computer's credential store does not answer, so keys \
                                        are kept until Torflix quits."
                .to_owned(),
        };
        let field = page
            .tmdb
            .render(
                "tmdb-key",
                "TMDB API read access token",
                "Paste a token",
                window,
            )
            .on_key_down(cx.listener(Self::key_field))
            .on_click(cx.listener(|this, _, window, cx| {
                this.settings_page.tmdb.focus.focus(window, cx);
                cx.notify();
            }));
        let subtitles = self.subtitle_keys(window, cx);
        let page = &self.settings_page;
        // Connected on this visit: back to what needed it, leading.
        let back = page.connected.then(|| {
            let (label, to) = match page.connect_from {
                Some(Page::Home) if self.welcome.is_some() => ("Back to setup", Page::Home),
                Some(Page::Home) => ("Back to Home", Page::Home),
                Some(Page::Discover) => ("Back to Discover", Page::Discover),
                _ => ("Open Discover", Page::Discover),
            };
            button_style(true)
                .id("tmdb-done")
                .debug_selector(|| "tmdb-done".into())
                .role(Role::Button)
                .aria_label(label)
                .tab_index(0)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings_page.connected = false;
                    this.settings_page.connect_from = None;
                    match to {
                        Page::Home => this.show_home(window, cx),
                        _ => this.show_discover(window, cx),
                    }
                }))
                .child(label)
        });
        let missing = !page.tmdb_saved;
        // Not connected yet: the steps in the order they are done, each
        // with what it needs, the field last.
        let step = |number: usize, said: &'static str| {
            div()
                .flex()
                .gap_2()
                .text_sm()
                .text_color(rgb(MUTED))
                .child(
                    div()
                        .flex_none()
                        .w(gpui::rems(1.))
                        .child(format!("{number}.")),
                )
                .child(
                    div()
                        .id(("tmdb-step", number))
                        .role(Role::Paragraph)
                        .aria_label(SharedString::from(format!("Step {number}. {said}")))
                        .flex_1()
                        .min_w_0()
                        .child(said),
                )
        };
        let steps = missing.then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(step(
                    1,
                    "Sign in to TMDB, or make a free account and confirm its email. Then open its \
                     API page.",
                ))
                .child(
                    div().pl(gpui::rems(1.5)).flex().child(
                        button_style(false)
                            .id("get-key")
                            .debug_selector(|| "get-key".into())
                            .role(Role::Link)
                            .aria_label("Get a free TMDB token (opens the browser)")
                            .on_click(cx.listener(|_, _, _, cx| cx.open_url(TMDB_TOKENS)))
                            .child("Open TMDB's API page ↗"),
                    ),
                )
                .child(step(
                    2,
                    "The first time, that page asks you to request a key. Choose Developer, \
                     accept the terms and fill in the short form; personal use is fine.",
                ))
                .child(step(
                    3,
                    "Copy the API Read Access Token there: the long one, starting with eyJ.",
                ))
                .child(step(
                    4,
                    "Paste it here. Torflix checks it with TMDB and saves it.",
                ))
        });
        // One button leads: the key being typed in is the one to save.
        let saving_leads = !page.connected && page.subdl.text.is_empty();
        section("Provider keys")
            .when(missing, |section| {
                section.child(note(
                    "tmdb-why",
                    "Discover's search and Home's suggestions come from TMDB, with a free token.",
                ))
            })
            .child(setting(
                "TMDB token",
                div().flex().flex_col().gap_2().children(steps).child(
                    div()
                        .when(missing, |row| row.pl(gpui::rems(1.5)))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(field)
                        .child(
                            button_style(saving_leads)
                                .id("save-key")
                                .role(Role::Button)
                                .aria_label("Save TMDB token")
                                .on_click(cx.listener(|this, _, _, cx| this.save_key(cx)))
                                .child("Save"),
                        )
                        .when(page.tmdb_saved, |row| {
                            row.child(
                                button_style(false)
                                    .id("remove-key")
                                    .role(Role::Button)
                                    .aria_label("Remove TMDB token")
                                    .on_click(cx.listener(|this, _, _, cx| this.remove_key(cx)))
                                    .child("Remove"),
                            )
                        }),
                ),
            ))
            .child(
                div()
                    // No room kept while there is nothing to say.
                    .when(missing && page.key_status.is_empty(), |line| {
                        line.absolute()
                    })
                    .id("key-status")
                    .role(Role::Status)
                    .aria_label(page.key_status.clone())
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if page.key_checking {
                        crate::ui::motion::waiting("key-ring", page.key_status.clone(), 0xffffff)
                    } else {
                        div().child(if !page.key_status.is_empty() {
                            page.key_status.clone()
                        } else if page.tmdb_saved {
                            "A token is saved. Discover (D on Home) searches the catalog.".into()
                        } else {
                            SharedString::default()
                        })
                    }),
            )
            .when(page.key_unchecked, |section| {
                section.child(
                    div().flex().child(
                        button_style(false)
                            .id("recheck-key")
                            .role(Role::Button)
                            .aria_label("Check the TMDB token again")
                            .on_click(cx.listener(|this, _, _, cx| this.recheck_key(cx)))
                            .child("Check again"),
                    ),
                )
            })
            .children(back.map(|b| div().flex().child(b)))
            .child(subtitles)
            .child(note("storage-note", storage))
    }

    /// SubDL's key and the viewer's OpenSubtitles login.
    fn subtitle_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let page = &self.settings_page;
        let field =
            |which: KeyField, id: &'static str, name: &'static str, hint: &'static str| {
                let field = match which {
                    KeyField::Tmdb => &page.tmdb,
                    KeyField::Subdl => &page.subdl,
                    KeyField::OsUser => &page.os_user,
                    KeyField::OsPassword => &page.os_password,
                };
                field
                    .render(id, name, hint, window)
                    .on_key_down(cx.listener(move |this, event, window, cx| {
                        this.typed(which, event, window, cx)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings_page.field(which).focus.focus(window, cx);
                        cx.notify();
                    }))
            };
        let button = |id: &'static str, text: &'static str, description: &'static str, main| {
            button_style(main)
                .id(id)
                .role(Role::Button)
                .aria_label(description)
                .child(text)
        };
        let subdl = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(field(
                KeyField::Subdl,
                "subdl-key",
                "SubDL API key",
                "Paste a key",
            ))
            .child(
                button(
                    "save-subdl",
                    "Save",
                    "Save SubDL key",
                    !page.subdl.text.is_empty(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.save_subdl(cx))),
            )
            .when(page.subdl_saved, |row| {
                row.child(
                    button("remove-subdl", "Remove", "Remove SubDL key", false)
                        .on_click(cx.listener(|this, _, _, cx| this.forget_credential(SUBDL, cx))),
                )
            });
        let login =
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(field(
                    KeyField::OsUser,
                    "opensubtitles-user",
                    "OpenSubtitles user name",
                    "User name",
                ))
                .child(field(
                    KeyField::OsPassword,
                    "opensubtitles-password",
                    "OpenSubtitles password",
                    "Password",
                ))
                .child(
                    button("save-login", "Save", "Save OpenSubtitles login", false)
                        .on_click(cx.listener(|this, _, _, cx| this.save_login(cx))),
                )
                .when(page.os_saved, |row| {
                    row.child(
                        button(
                            "remove-login",
                            "Remove",
                            "Remove OpenSubtitles login",
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.forget_credential(OPENSUBTITLES_LOGIN, cx)
                        })),
                    )
                });
        let status = if !page.subtitle_status.is_empty() {
            page.subtitle_status.clone()
        } else {
            let mut parts = Vec::new();
            if page.subdl_saved {
                parts.push("A SubDL key is saved.");
            }
            if page.os_saved {
                parts.push("An OpenSubtitles login is saved.");
            }
            if opensubtitles_app_key().is_none() && page.os_saved {
                parts.push(
                    "This build has no OpenSubtitles application key, so only SubDL is searched.",
                );
            }
            if parts.is_empty() {
                "Subtitles are searched online once you add an account.".into()
            } else {
                parts.join(" ").into()
            }
        };
        // A build without Torflix's OpenSubtitles key cannot use a login:
        // none is asked for, though a saved one can still be removed.
        let opensubtitles = opensubtitles_app_key().is_some();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(note(
                "subtitle-keys-note",
                if opensubtitles {
                    "Online subtitles: a free SubDL account gives an API key, and a free \
                     OpenSubtitles account allows 20 downloads a day. Torflix sends providers the \
                     title's IMDb ID, the episode, the wanted languages and the file name."
                } else {
                    "Online subtitles: a free SubDL account gives an API key. Torflix sends SubDL \
                     the title's IMDb ID, the episode, the wanted languages and the file name."
                },
            ))
            .child(setting("SubDL key", subdl))
            .when(opensubtitles || page.os_saved, |section| {
                section.child(setting("OpenSubtitles login", login))
            })
            .child(
                div()
                    .id("subtitle-key-status")
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(status),
            )
    }

    fn choose_download_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download here".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.change_device(|d| d.download_folder = Some(path), window, cx)
            });
        })
        .detach();
    }

    fn storage_section(&self) -> impl IntoElement + use<> {
        let row = |name: &'static str, path: &std::path::Path| {
            fact(name, div().text_sm().child(path.display().to_string()))
        };
        section("Storage")
            .child(row("History and settings", &self.paths.data))
            .child(row("Disposable cache", &self.paths.cache))
            .child(row("Logs", &self.paths.logs))
            .child(note(
                "logs-note",
                "Logs leave out titles, file paths, links, keys and peer addresses.",
            ))
    }

    pub(crate) fn settings_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sections: Vec<AnyElement> = match self.settings_page.category {
            Category::Playback => vec![self.playback_section(cx).into_any_element()],
            Category::Home => vec![self.home_section(cx).into_any_element()],
            Category::Recommendations => self.taste_section(cx),
            // Where titles come from first, and adding to it: what Set up
            // sources opens to. Then what few change.
            Category::Sources => vec![
                self.providers_section(window, cx).into_any_element(),
                self.own_sources_section(window, cx).into_any_element(),
                self.quality_section(cx).into_any_element(),
                self.limits_section(window, cx).into_any_element(),
            ],
            Category::Accounts => vec![self.keys_section(window, cx).into_any_element()],
            Category::Following => vec![self.following_section(cx).into_any_element()],
            Category::Sync => vec![self.sync_section(window, cx).into_any_element()],
            Category::Phones => vec![self.phones_section(window, cx).into_any_element()],
            Category::Device => vec![
                self.device_section(window, cx).into_any_element(),
                self.updates_section(cx).into_any_element(),
                self.storage_section().into_any_element(),
            ],
        };
        let tabs = self.category_list(window, cx);
        div()
            .id("settings")
            .key_context("Settings")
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
            .aria_label("Settings")
            .on_key_down(cx.listener(Self::settings_key))
            .size_full()
            .flex()
            .flex_col()
            .child(self.nav_bar(window, cx))
            .child(self.page_header("settings", "Settings".into(), SharedString::default(), cx))
            .child(
                div().flex_1().min_h_0().flex().child(tabs).child(
                    div()
                        .id("settings-scroll")
                        .role(Role::TabPanel)
                        .aria_label(self.settings_page.category.name())
                        .track_focus(&self.settings_page.focus)
                        .flex_1()
                        .min_w_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.settings_page.scroll)
                        .pl_2()
                        .pr_6()
                        .pt_2()
                        .pb_6()
                        .child(
                            // A readable measure: short forms do not stretch
                            // across a wide window.
                            div()
                                .on_children_prepainted(self.settings_page.parts.record())
                                .w_full()
                                .max_w(gpui::rems(56.))
                                .flex()
                                .flex_col()
                                .gap_6()
                                .children(sections),
                        ),
                ),
            )
            .into_any_element()
    }
}
