//! Settings for finding sources: the profile's quality, HDR and region
//! preferences, and this device's providers. Torznab endpoints and feeds
//! can carry keys in their addresses, so they live in the credential store
//! and the page shows only their labels and hosts.

use gpui::{
    App, Context, FocusHandle, KeyDownEvent, Role, SharedString, Window, div, prelude::*, px, rgb,
};
use torflix_core::settings::{PEERTUBE_HOSTS_MAX, valid_host};
use torflix_core::{HdrChoice, Quality};

use crate::platform::credentials::Storage;
use crate::sources::{self, Saved, SavedEndpoint, SavedFeed};
use crate::ui::card::MUTED;
use crate::ui::field::{Field, Outcome};
use crate::ui::home::Shell;
use crate::ui::settings::{chip, choices, folding_setting, note, section, short_setting};
use crate::ui::style;
use crate::ui::style::tab_button_style as button_style;

/// Regions offered for release dates. Others can be added later.
const REGIONS: &[(&str, &str)] = &[
    ("US", "United States"),
    ("GB", "United Kingdom"),
    ("CA", "Canada"),
    ("AU", "Australia"),
    ("DE", "Germany"),
    ("FR", "France"),
    ("CH", "Switzerland"),
    ("NL", "Netherlands"),
    ("ES", "Spain"),
    ("IT", "Italy"),
    ("TR", "Türkiye"),
    ("JP", "Japan"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    PeerTube,
    TorznabLabel,
    TorznabUrl,
    TorznabKey,
    FeedLabel,
    FeedUrl,
}

pub struct SourceFields {
    pub peertube: Field,
    /// The first of the ways to something to play, where setup leads.
    pub choice: FocusHandle,
    pub torznab_label: Field,
    pub torznab_url: Field,
    pub torznab_key: Field,
    pub feed_label: Field,
    pub feed_url: Field,
    pub status: SharedString,
    /// The indexer being asked whether it answers, before it is added.
    pub checking: Option<SavedEndpoint>,
    /// The one that did not: it can be added all the same.
    pub silent: Option<SavedEndpoint>,
    /// The form the status is about: it is said under that one.
    said_at: &'static str,
    /// Brings what is said into sight.
    said_rows: crate::ui::discover::Rows,
    /// What the credential store holds, read when Settings opens.
    pub saved: Saved,
    /// Why the store could not be read. Saving then would replace sources
    /// that are only out of reach.
    pub unreadable: Option<String>,
    /// One per Torznab row, so the trust order can be changed from the
    /// keyboard.
    pub order: Vec<FocusHandle>,
}

/// Asks an indexer whether it answers. Tests answer without the network.
pub type CheckIndexer =
    fn(&torflix_providers::Http, &str, Option<String>) -> torflix_providers::Result<()>;

#[cfg(not(test))]
pub fn check_indexer(
    http: &torflix_providers::Http,
    url: &str,
    key: Option<String>,
) -> torflix_providers::Result<()> {
    torflix_providers::torznab::Torznab::new(http, url, key).check()
}

#[cfg(test)]
pub fn check_indexer(
    _: &torflix_providers::Http,
    _: &str,
    _: Option<String>,
) -> torflix_providers::Result<()> {
    Ok(())
}

/// Why an indexer did not answer, and what to look at.
fn indexer_said(failure: &torflix_providers::Failure) -> &'static str {
    use torflix_providers::Failure;
    match failure {
        Failure::Unauthorized => "it refused the API key.",
        Failure::RateLimited(_) => "it has had too many requests for now.",
        Failure::NotFound => "there is no indexer at that address.",
        Failure::Network(_) => "nothing answers at that address. Is Prowlarr or Jackett running?",
        Failure::Timeout(_) => "it took too long to answer.",
        Failure::Status(_) => "it answered with an error.",
        Failure::Parse(_) => "what answers at that address is not an indexer.",
    }
}

impl SourceFields {
    /// The indexer that did not answer, while the form still holds it.
    fn silent_here(&self) -> Option<SavedEndpoint> {
        self.silent.clone().filter(|one| self.holds(one))
    }

    /// Whether the indexer form reads as it did when `one` was asked for.
    fn holds(&self, one: &SavedEndpoint) -> bool {
        self.torznab_label.text.trim() == one.label
            && self.torznab_url.text.trim() == one.url
            && self.torznab_key.text.trim() == one.key.as_deref().unwrap_or_default()
    }

    pub fn new(cx: &mut App) -> Self {
        Self {
            peertube: Field::new(cx.focus_handle(), 253, false),
            choice: cx.focus_handle(),
            torznab_label: Field::new(cx.focus_handle(), 40, false),
            torznab_url: Field::new(cx.focus_handle(), 2048, true),
            torznab_key: Field::new(cx.focus_handle(), 256, true),
            feed_label: Field::new(cx.focus_handle(), 40, false),
            feed_url: Field::new(cx.focus_handle(), 2048, true),
            status: SharedString::default(),
            checking: None,
            silent: None,
            said_at: "",
            said_rows: Default::default(),
            saved: Saved::default(),
            unreadable: None,
            order: Vec::new(),
        }
    }

    pub(crate) fn field(&mut self, input: Input) -> &mut Field {
        match input {
            Input::PeerTube => &mut self.peertube,
            Input::TorznabLabel => &mut self.torznab_label,
            Input::TorznabUrl => &mut self.torznab_url,
            Input::TorznabKey => &mut self.torznab_key,
            Input::FeedLabel => &mut self.feed_label,
            Input::FeedUrl => &mut self.feed_url,
        }
    }
}

/// A label for a provider that is unique and safe to show.
fn valid_label(label: &str, taken: &[&str]) -> Result<String, &'static str> {
    let label = label.trim();
    if label.is_empty() {
        return Err("Give it a short name");
    }
    if taken.iter().any(|t| t.eq_ignore_ascii_case(label)) {
        return Err("That name is already used");
    }
    Ok(label.to_owned())
}

impl Shell {
    /// Save the sources. False if the store cannot be read, so the viewer's
    /// typing stays.
    fn save_sources(&mut self, saved: Saved) -> bool {
        if self.settings_page.sources.unreadable.is_some() {
            self.settings_page.sources.status =
                "Nothing was changed: your saved sources cannot be \
                 read now. Unlock this computer's credential store, then open Settings again."
                    .into();
            return false;
        }
        self.settings_page.sources.status = match saved.save(&mut self.credentials) {
            Storage::Os => "Saved in the system credential store".into(),
            Storage::Session { reason } => {
                log::warn!("The credential store refused the sources: {reason}");
                "Kept until Torflix quits: this computer would not store it.".into()
            }
        };
        self.settings_page.sources.saved = saved;
        self.providers_changed();
        true
    }

    /// Keys on Torznab row `index`: Up and Down move between rows,
    /// Alt+Up and Alt+Down move the row itself, Escape leaves the list.
    fn torznab_key(
        &mut self,
        index: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.settings_page.sources.saved.torznab.len();
        let alt = event.keystroke.modifiers.alt;
        let to = match event.keystroke.key.as_str() {
            "up" if alt => {
                self.move_torznab(index, -1, cx);
                None
            }
            "down" if alt => {
                self.move_torznab(index, 1, cx);
                None
            }
            "up" => index.checked_sub(1),
            "down" => Some(index + 1).filter(|t| *t < count),
            "home" => Some(0),
            "end" => count.checked_sub(1),
            "escape" => {
                self.settings_page.focus.focus(window, cx);
                None
            }
            _ => return,
        };
        cx.stop_propagation();
        if let Some(t) = to
            && let Some(handle) = self.settings_page.sources.order.get(t)
        {
            handle.clone().focus(window, cx);
            self.settings_page.reveal_order(t, count > 1);
        }
        cx.notify();
    }

    /// Give the keys to the most trusted Torznab row.
    pub(crate) fn focus_indexer_order(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_page.reveal_providers();
        // Sources makes the rows' handles as it shows them: one may not
        // have been shown yet.
        let count = self.settings_page.sources.saved.torznab.len();
        while self.settings_page.sources.order.len() < count {
            self.settings_page.sources.order.push(cx.focus_handle());
        }
        if let Some(handle) = self.settings_page.sources.order.first() {
            handle.clone().focus(window, cx);
            self.settings_page.reveal_order(0, count > 1);
        }
        cx.notify();
    }

    /// Move Torznab endpoint `index` up (`-1`) or down (`1`) the trust
    /// order.
    pub(crate) fn move_torznab(&mut self, index: usize, by: isize, cx: &mut Context<Self>) {
        let mut saved = self.settings_page.sources.saved.clone();
        let Some(to) = index
            .checked_add_signed(by)
            .filter(|t| *t < saved.torznab.len())
        else {
            return;
        };
        if index >= saved.torznab.len() {
            return;
        }
        self.settings_page.sources.said_at = "";
        saved.torznab.swap(index, to);
        // The moved row keeps the keys, in view.
        self.settings_page.sources.order.swap(index, to);
        self.settings_page.reveal_order(to, saved.torznab.len() > 1);
        let label = saved.torznab[to].label.clone();
        if self.save_sources(saved) {
            let saved = self.settings_page.sources.saved.clone();
            self.trust_changed(&saved);
            self.settings_page.sources.status = format!(
                "{label} is now number {} of {}",
                to + 1,
                self.settings_page.sources.saved.torznab.len()
            )
            .into();
        }
        cx.notify();
    }

    pub(crate) fn reload_sources(&mut self) {
        let fields = &mut self.settings_page.sources;
        match Saved::read(&self.credentials) {
            Ok(saved) => {
                fields.saved = saved;
                if fields.unreadable.take().is_some() {
                    fields.status = SharedString::default();
                }
            }
            Err(reason) => {
                log::warn!("Cannot read the saved sources: {reason}");
                fields.saved = Saved::default();
                fields.status = "Your saved sources cannot be read now. Unlock this computer's \
                                 credential store, then open Settings again."
                    .into();
                fields.unreadable = Some(reason);
            }
        }
    }

    fn add_peertube(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.said_under("add-site");
        let host = self
            .settings_page
            .sources
            .peertube
            .text
            .trim()
            .trim_start_matches("https://")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if !valid_host(&host) {
            self.settings_page.sources.status =
                "Type an instance host such as video.example.org".into();
        } else if self.device.peertube_hosts.len() >= PEERTUBE_HOSTS_MAX {
            self.settings_page.sources.status =
                format!("At most {PEERTUBE_HOSTS_MAX} PeerTube instances").into();
        } else if self.device.peertube_hosts.contains(&host) {
            self.settings_page.sources.status = "That instance is already listed".into();
        } else {
            self.settings_page.sources.peertube.text.clear();
            self.settings_page.sources.status = SharedString::default();
            self.change_device(|d| d.peertube_hosts.push(host), window, cx);
        }
        cx.notify();
    }

    /// What is said next is about the form folded under `form`, and is
    /// brought into sight there.
    fn said_under(&mut self, form: &'static str) {
        let page = &mut self.settings_page;
        page.sources.said_at = form;
        page.sources.said_rows.show(&page.scroll, 0);
    }

    /// What came of the last change to the sources, under the form `form`,
    /// or at the end of them for "".
    fn sources_said(
        &self,
        form: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let page = &self.settings_page;
        let fields = &page.sources;
        let at = match page.unfolded.contains(fields.said_at) {
            true => fields.said_at,
            false => "",
        };
        if fields.status.is_empty() || at != form {
            return None;
        }
        let anyway = fields.silent_here().filter(|_| form == "add-indexer");
        let anyway = anyway.map(|one| {
            crate::ui::style::tabbable(button_style(false).id("add-torznab-anyway"))
                .debug_selector(|| "add-torznab-anyway".into())
                .role(Role::Button)
                .aria_label(SharedString::from(format!(
                    "Add {} without an answer",
                    one.label
                )))
                .text_sm()
                .py_1()
                .child("Add anyway")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.keep_torznab(one.clone(), false);
                    cx.notify();
                }))
        });
        let said = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .gap_y_2()
            .pb_2()
            .child(
                div()
                    .id("sources-settings-status")
                    .debug_selector(|| "sources-settings-status".into())
                    .role(Role::Status)
                    .aria_label(fields.status.clone())
                    .text_sm()
                    .text_color(rgb(0xff956b))
                    .child(fields.status.clone()),
            )
            .children(anyway);
        Some(
            div()
                .w_full()
                .on_children_prepainted(fields.said_rows.record())
                .child(said),
        )
    }

    /// A source was added: how to tell that titles play from it, after
    /// where it is kept when that is not for good.
    /// `answers`: it was asked, and did.
    fn say_added(&mut self, label: &str, answers: bool) {
        let fields = &mut self.settings_page.sources;
        let kept = match fields.status.starts_with("Kept until") {
            true => format!(" {}", fields.status),
            false => String::new(),
        };
        let tried = match answers {
            true => "is added, and it answers. Titles are looked for there from now on.",
            false => {
                "is added. Play any title to try it: “Working now” above then says whether it \
                 answers."
            }
        };
        fields.status = format!("{label} {tried}{kept}").into();
    }

    /// Add the indexer typed in, once it has answered: one that does not is
    /// said here, with what was typed still there to correct.
    pub(crate) fn add_torznab(&mut self, cx: &mut Context<Self>) {
        let fields = &self.settings_page.sources;
        if fields.checking.is_some() {
            return;
        }
        self.said_under("add-indexer");
        let fields = &self.settings_page.sources;
        let taken: Vec<&str> = fields
            .saved
            .torznab
            .iter()
            .map(|e| e.label.as_str())
            .collect();
        let label = match valid_label(&fields.torznab_label.text, &taken) {
            Ok(label) => label,
            Err(why) => {
                self.settings_page.sources.status = why.into();
                cx.notify();
                return;
            }
        };
        let url = fields.torznab_url.text.trim().to_owned();
        if let Err(why) = sources::valid_url(&url) {
            self.settings_page.sources.status = why.into();
            cx.notify();
            return;
        }
        let key = Some(fields.torznab_key.text.trim().to_owned()).filter(|k| !k.is_empty());
        let endpoint = SavedEndpoint { label, url, key };
        let fields = &mut self.settings_page.sources;
        fields.silent = None;
        fields.status = format!("Asking {} whether it answers…", endpoint.label).into();
        fields.checking = Some(endpoint.clone());
        let (http, check) = (self.http.clone(), self.check_indexer);
        let (url, key) = (endpoint.url.clone(), endpoint.key.clone());
        let asked = cx.background_spawn(async move { check(&http, &url, key) });
        cx.spawn(async move |this, cx| {
            let answer = asked.await;
            let _ = this.update(cx, |shell, cx| {
                shell.said_under("add-indexer");
                let fields = &mut shell.settings_page.sources;
                fields.checking = None;
                match answer {
                    Ok(()) => shell.keep_torznab(endpoint, true),
                    Err(e) => {
                        fields.status = format!(
                            "{} was not added: {} Correct it and press Add again.",
                            endpoint.label,
                            indexer_said(&e.failure)
                        )
                        .into();
                        fields.silent = Some(endpoint);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Save indexer `endpoint`, and clear the form if it still holds it.
    fn keep_torznab(&mut self, endpoint: SavedEndpoint, answers: bool) {
        let fields = &mut self.settings_page.sources;
        fields.silent = None;
        let mut saved = fields.saved.clone();
        if saved.torznab.iter().any(|e| e.label == endpoint.label) {
            return;
        }
        saved.torznab.push(endpoint.clone());
        if !self.save_sources(saved) {
            return;
        }
        self.say_added(&endpoint.label, answers);
        let fields = &mut self.settings_page.sources;
        if fields.holds(&endpoint) {
            fields.torznab_label.text.clear();
            fields.torznab_url.text.clear();
            fields.torznab_key.text.clear();
        }
    }

    fn add_feed(&mut self, cx: &mut Context<Self>) {
        self.said_under("add-rss");
        let fields = &self.settings_page.sources;
        let taken: Vec<&str> = fields
            .saved
            .feeds
            .iter()
            .map(|f| f.label.as_str())
            .collect();
        let label = match valid_label(&fields.feed_label.text, &taken) {
            Ok(label) => label,
            Err(why) => {
                self.settings_page.sources.status = why.into();
                cx.notify();
                return;
            }
        };
        let url = fields.feed_url.text.trim().to_owned();
        if let Err(why) = sources::valid_url(&url) {
            self.settings_page.sources.status = why.into();
            cx.notify();
            return;
        }
        let mut saved = fields.saved.clone();
        let added = label.clone();
        saved.feeds.push(SavedFeed { label, url });
        if !self.save_sources(saved) {
            cx.notify();
            return;
        }
        self.say_added(&added, false);
        let fields = &mut self.settings_page.sources;
        fields.feed_label.text.clear();
        fields.feed_url.text.clear();
        cx.notify();
    }

    pub(crate) fn source_input_key(
        &mut self,
        input: Input,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.sources.field(input).defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.settings_page.sources.field(input).key(event, cx) {
            Outcome::Submit => match input {
                Input::PeerTube => self.add_peertube(window, cx),
                Input::TorznabLabel | Input::TorznabUrl | Input::TorznabKey => self.add_torznab(cx),
                Input::FeedLabel | Input::FeedUrl => self.add_feed(cx),
            },
            Outcome::Cancel => {
                self.settings_page.sources.field(input).text.clear();
                self.settings_page.focus.focus(window, cx);
            }
            Outcome::Changed => self.settings_page.sources.status = SharedString::default(),
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    fn input(
        &mut self,
        input: Input,
        id: &'static str,
        name: &str,
        placeholder: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.settings_page
            .sources
            .field(input)
            .render(id, name, placeholder, window)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.source_input_key(input, event, window, cx)
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.settings_page
                    .sources
                    .field(input)
                    .focus
                    .focus(window, cx);
                cx.notify();
            }))
    }

    pub(crate) fn quality_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = self.settings.clone();
        let mut quality = choices();
        for q in Quality::ALL {
            quality =
                quality.child(
                    chip(
                        format!("quality-{q:?}"),
                        q.label().into(),
                        Role::RadioButton,
                        s.quality == q,
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.change_profile(|s| s.quality = q, w, cx)
                    })),
                );
        }
        let insist = chip(
            "insist-quality".into(),
            "Only this quality".into(),
            Role::CheckBox,
            s.insist_quality,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_profile(|s| s.insist_quality = !s.insist_quality, w, cx)
        }));
        let mut hdr = choices();
        for h in HdrChoice::ALL {
            hdr = hdr.child(
                chip(
                    format!("hdr-{h:?}"),
                    h.label().into(),
                    Role::RadioButton,
                    s.hdr == h,
                )
                .on_click(
                    cx.listener(move |this, _, w, cx| this.change_profile(|s| s.hdr = h, w, cx)),
                ),
            );
        }
        let mut region = choices().child(
            chip(
                "region-none".into(),
                "Original".into(),
                Role::RadioButton,
                s.region.is_none(),
            )
            .on_click(
                cx.listener(|this, _, w, cx| this.change_profile(|s| s.region = None, w, cx)),
            ),
        );
        let all = self.settings_page.unfolded.contains("regions");
        for (code, name) in REGIONS
            .iter()
            .filter(|(code, _)| all || s.region.as_deref() == Some(*code))
        {
            region = region.child(
                chip(
                    format!("region-{code}"),
                    (*name).into(),
                    Role::RadioButton,
                    s.region.as_deref() == Some(code),
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(|s| s.region = Some((*code).into()), w, cx)
                })),
            );
        }
        region = region.child(self.fold("regions", "Other countries", cx));
        section("Quality")
            .child(note(
                "quality-note",
                "Automatic picks the best this display shows. Without “Only this quality”, a \
                 better-seeded or checked source of another quality can still rank first.",
            ))
            .child(short_setting("Quality", quality.child(insist)))
            .child(short_setting("HDR", hdr))
            .child(short_setting("Release dates for", region))
    }

    /// Where titles play from, as far as most need: the free films, torrents
    /// and how what is searched answers.
    pub(crate) fn providers_section(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let d = self.device.clone();
        let archive = chip(
            "archive-search".into(),
            "Search the Internet Archive".into(),
            Role::CheckBox,
            d.archive_search,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_device(|d| d.archive_search = !d.archive_search, w, cx)
        }));
        let allow = chip(
            "torrents-allowed".into(),
            "Allow torrent transfers".into(),
            Role::CheckBox,
            d.torrents_allowed,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_device(|d| d.torrents_allowed = !d.torrents_allowed, w, cx)
        }));
        let now = torflix_store::now_ms();
        let mut health: Vec<_> = self.health.values().cloned().collect();
        // Those with something wrong first.
        health.sort_by(|a, b| (a.failures == 0, &a.provider).cmp(&(b.failures == 0, &b.provider)));
        let mut status = div().flex().flex_col().gap_1().text_sm();
        let failing = health.iter().filter(|h| h.failures > 0).count();
        let summary: SharedString = match (health.len(), failing) {
            (0, _) => "Nothing asked yet. Play any title, and what answers shows here.".into(),
            (1, 0) => "The one asked is answering".into(),
            (all, 0) => format!("All {all} are answering").into(),
            (all, failing) => format!("{} of {all} are answering", all - failing).into(),
        };
        let unfolded = self.settings_page.health_open;
        for h in &health {
            let kind = match h.provider.split_once(':') {
                Some(("peertube", _)) => " (PeerTube)",
                Some(("feed", _)) => " (feed)",
                _ => "",
            };
            let line = format!(
                "{}{kind}: {}",
                crate::ui::discover::provider_name(&h.provider),
                h.describe(now)
            );
            status = status.child(
                div()
                    .id(SharedString::from(format!("health-{}", h.provider)))
                    .role(Role::Paragraph)
                    .aria_label(SharedString::from(line.clone()))
                    .text_color(rgb(if h.failures > 0 { 0xff956b } else { MUTED }))
                    .child(line),
            );
        }
        let health = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id("health-summary")
                            .debug_selector(|| "health-summary".into())
                            .role(Role::Status)
                            .aria_label(summary.clone())
                            .text_sm()
                            .text_color(rgb(if failing > 0 { style::CAUTION } else { MUTED }))
                            .child(summary),
                    )
                    .when(!health.is_empty(), |row| {
                        row.child(
                            button_style(false)
                                .id("health-details")
                                .debug_selector(|| "health-details".into())
                                .role(Role::Button)
                                .aria_label("How each provider has answered")
                                .aria_expanded(unfolded)
                                .text_sm()
                                .child(if unfolded { "Hide details" } else { "Details" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.settings_page.health_open =
                                        !this.settings_page.health_open;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(unfolded, |part| part.child(status));
        section("Where titles play from")
            .child(note(
                "providers-note",
                "The free films work as they are. Most other titles come as torrents, from the \
                 sources you add below.",
            ))
            .child(short_setting("Free films", choices().child(archive)))
            .child(short_setting(
                "Torrents",
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(choices().child(allow))
                    .child(note(
                        "torrents-note",
                        "Other people's computers and the trackers see this computer's IP address \
                         and what it plays, and it uploads the pieces it has while a title plays. \
                         Nothing connects until you allow it, and transfers stop when playback \
                         stops and when Torflix quits.",
                    )),
            ))
            .child(short_setting("Working now", health))
    }

    /// The viewer's own sources: what is added in sight, and each form for
    /// another behind its button.
    pub(crate) fn own_sources_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let d = self.device.clone();
        let mut hosts = choices();
        for host in &d.peertube_hosts {
            let gone = host.clone();
            hosts = hosts.child(
                chip(
                    format!("peertube-{host}"),
                    format!("{host}  ×"),
                    Role::Button,
                    false,
                )
                .aria_label(SharedString::from(format!("Remove {host}")))
                .on_click(cx.listener(move |this, _, w, cx| {
                    let gone = gone.clone();
                    this.change_device(move |d| d.peertube_hosts.retain(|h| *h != gone), w, cx)
                })),
            );
        }
        let add_host = self.input(
            Input::PeerTube,
            "peertube-host",
            "PeerTube instance",
            "video.example.org",
            window,
            cx,
        );
        let saved = self.settings_page.sources.saved.clone();
        let count = saved.torznab.len();
        while self.settings_page.sources.order.len() < count {
            self.settings_page.sources.order.push(cx.focus_handle());
        }
        let mut torznab = div()
            .on_children_prepainted(self.settings_page.order_rows.record())
            .id("torznab-order")
            .role(Role::List)
            .aria_label("Torznab endpoints, most trusted first")
            .flex()
            .flex_col()
            .gap_2();
        if count > 1 {
            torznab = torznab.child(note(
                "torznab-order-note",
                "Most trusted first. Between similar releases, one from a higher indexer ranks \
                 first. Alt+↑ and Alt+↓ move the focused indexer; I on this page focuses the first.",
            ));
        }
        for (i, endpoint) in saved.torznab.iter().enumerate() {
            let text = format!("{} · {}", endpoint.label, sources::host(&endpoint.url));
            let order =
                |id: &'static str, glyph: &'static str, what: &str, by: isize, can: bool| {
                    let label = SharedString::from(format!("Move {} {what}", endpoint.label));
                    if !can {
                        // Flat, dim and inert, as every control that cannot act.
                        return style::unavailable(
                            (id, i),
                            glyph,
                            if by < 0 {
                                "Already the most trusted"
                            } else {
                                "Already the least trusted"
                            },
                        )
                        .debug_selector(move || format!("{id}-{i}"))
                        .aria_label(label)
                        .text_sm()
                        .px_2()
                        .into_any_element();
                    }
                    button_style(false)
                        .id((id, i))
                        .debug_selector(move || format!("{id}-{i}"))
                        .role(Role::Button)
                        .aria_label(label)
                        .text_sm()
                        .px_2()
                        .active(|s| s.bg(rgb(style::PRESSED)))
                        .on_click(cx.listener(move |this, _, _, cx| this.move_torznab(i, by, cx)))
                        .child(glyph)
                        .into_any_element()
                };
            let handle = self.settings_page.sources.order[i].clone();
            let focused = handle.is_focused(window);
            torznab = torznab.child(
                div()
                    .id(("torznab-row", i))
                    .debug_selector(move || format!("torznab-row-{i}"))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{}. {text}", i + 1)))
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .aria_keyshortcuts("Alt+Up Alt+Down")
                    .track_focus(&handle)
                    .on_key_down(cx.listener(move |this, event, window, cx| {
                        this.torznab_key(i, event, window, cx)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(h) = this.settings_page.sources.order.get(i) {
                            h.clone().focus(window, cx);
                        }
                        cx.notify();
                    }))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(if focused {
                        rgb(style::FOCUS)
                    } else {
                        gpui::transparent_black().into()
                    })
                    .when(focused, |row| row.bg(rgb(style::SELECTED)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(24.))
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(format!("{}.", i + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(text.clone()),
                    )
                    .when(count > 1, |row| {
                        row.child(order("torznab-up", "↑", "up", -1, i > 0))
                            .child(order("torznab-down", "↓", "down", 1, i + 1 < count))
                    })
                    .child(
                        button_style(false)
                            .id(("remove-torznab", i))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!("Remove {text}")))
                            .text_sm()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut saved = this.settings_page.sources.saved.clone();
                                if i < saved.torznab.len() {
                                    this.settings_page.sources.said_at = "";
                                    saved.torznab.remove(i);
                                }
                                let _ = this.save_sources(saved);
                                cx.notify();
                            }))
                            .child("Remove"),
                    ),
            );
        }
        let mut feeds = div().flex().flex_col().gap_2();
        for (i, feed) in saved.feeds.iter().enumerate() {
            let text = format!("{} · {}", feed.label, sources::host(&feed.url));
            feeds = feeds.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().child(text.clone()))
                    .child(
                        button_style(false)
                            .id(("remove-feed", i))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!("Remove {text}")))
                            .text_sm()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut saved = this.settings_page.sources.saved.clone();
                                if i < saved.feeds.len() {
                                    this.settings_page.sources.said_at = "";
                                    saved.feeds.remove(i);
                                }
                                let _ = this.save_sources(saved);
                                cx.notify();
                            }))
                            .child("Remove"),
                    ),
            );
        }
        let torznab_label = self.input(
            Input::TorznabLabel,
            "torznab-label",
            "Torznab name",
            "Name",
            window,
            cx,
        );
        let torznab_url = self.input(
            Input::TorznabUrl,
            "torznab-url",
            "Torznab address",
            "https://…/api",
            window,
            cx,
        );
        let torznab_key = self.input(
            Input::TorznabKey,
            "torznab-key",
            "Torznab API key",
            "API key (optional)",
            window,
            cx,
        );
        let feed_label = self.input(
            Input::FeedLabel,
            "feed-label",
            "Feed name",
            "Name",
            window,
            cx,
        );
        let feed_url = self.input(
            Input::FeedUrl,
            "feed-url",
            "Feed address",
            "https://…/rss",
            window,
            cx,
        );
        let add = |id: &'static str, text: &'static str| {
            button_style(false)
                .id(id)
                .role(Role::Button)
                .aria_label(text)
                .child("Add")
        };
        let open = |id: &str| self.settings_page.unfolded.contains(id);
        let (host_open, indexer_open, feed_open) =
            (open("add-site"), open("add-indexer"), open("add-rss"));
        // What each kind of viewer needs, before any form.
        let way = |id: &'static str, what: &'static str, needs: &'static str| {
            div()
                .id(id)
                .role(Role::ListItem)
                .aria_label(SharedString::from(format!("{what}. {needs}")))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(style::ROW))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(260.))
                        .child(div().child(what))
                        .child(div().text_sm().text_color(rgb(MUTED)).child(needs)),
                )
        };
        let does = |id: &'static str, text: &'static str, said: &'static str| {
            button_style(false)
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .aria_label(said)
                .flex_none()
                .text_sm()
                .child(text)
        };
        let ways = div()
            .id("source-ways")
            .role(Role::List)
            .aria_label("What you can play")
            .flex()
            .flex_col()
            .gap_2()
            .child(
                way(
                    "way-files",
                    "Free films, and videos on this computer",
                    "Nothing to set up.",
                )
                .child(
                    does(
                        "way-files-add",
                        "Add files…",
                        "Add video files from this computer",
                    )
                    .track_focus(&self.settings_page.sources.choice)
                    .on_click(cx.listener(|this, _, w, cx| this.open_file(w, cx))),
                ),
            )
            .child(
                way(
                    "way-torrent",
                    "A magnet link or .torrent file you have",
                    "Nothing to set up.",
                )
                .child(
                    does(
                        "way-torrent-add",
                        "Add a torrent…",
                        "Add a magnet link or torrent file",
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.show_import(w, cx))),
                ),
            )
            .child(
                way(
                    "way-indexer",
                    "Any title, found by its name",
                    match count {
                        0 => {
                            "Needs an indexer: a free program on this computer that searches \
                              torrent sites for you."
                        }
                        _ => "Your indexers below are asked for it.",
                    },
                )
                .when(count == 0, |row| {
                    row.child(
                        does(
                            "way-indexer-add",
                            "Show me how",
                            "Show how to add an indexer",
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.add_an_indexer(w, cx))),
                    )
                }),
            );
        let indexer_step = |number: usize, said: &'static str| {
            div()
                .id(("indexer-step", number))
                .debug_selector(move || format!("indexer-step-{number}"))
                .role(Role::Paragraph)
                .aria_label(SharedString::from(format!("Step {number}. {said}")))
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
                .child(div().flex_1().min_w_0().child(said))
        };
        section("Your own sources")
            .child(note(
                "own-sources-note",
                "What do you want to play? Only finding other titles by name needs a source of \
                 your own.",
            ))
            .child(ways)
            .child(
                div()
                    .on_children_prepainted(self.settings_page.steps.record())
                    .child(
                        // The form it unfolds to has the whole line.
                        folding_setting(
                            indexer_open || count > 0,
                            "Torrent indexers",
                            // Takes the rest of the line, so the note wraps inside it.
                            div()
                                .flex_1()
                                .min_w(px(280.))
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(torznab)
                                .child(choices().child(self.fold(
                                    "add-indexer",
                                    "Add an indexer",
                                    cx,
                                )))
                                .children(indexer_open.then(|| {
                                    div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(indexer_step(
                                            1,
                                            "Install Prowlarr or Jackett, both free, and add the \
                                             sites it should search.",
                                        ))
                                        .child(indexer_step(
                                            2,
                                            "Copy its address. Jackett: Copy Torznab Feed beside \
                                             the site. Prowlarr: the Torznab address in the \
                                             site's details.",
                                        ))
                                        .child(indexer_step(
                                            3,
                                            "Copy its API key. Jackett: at the top of the same \
                                             page. Prowlarr: under Settings, General.",
                                        ))
                                        .child(indexer_step(
                                            4,
                                            "Paste both here, with a name to know it by. Add asks it \
                                             for an answer first.",
                                        )),
                                )
                                .child(torznab_label.min_w(px(120.)).w(px(130.)))
                                .child(torznab_url.min_w(px(190.)).flex_1())
                                .child(torznab_key.min_w(px(190.)).flex_1())
                                .child(match &self.settings_page.sources.checking {
                                    Some(_) => crate::ui::style::busy(
                                        "add-torznab",
                                        "Checking…",
                                        "Unavailable while the indexer is asked",
                                    ),
                                    None => add("add-torznab", "Add Torznab endpoint")
                                        .debug_selector(|| "add-torznab".into())
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.add_torznab(cx)),
                                        ),
                                })
                                .children(self.sources_said("add-indexer", cx))
                                })),
                        )
                        .items_start(),
                    ),
            )
            .child(folding_setting(
                feed_open,
                "RSS feeds",
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(feeds)
                    .child(choices().child(self.fold("add-rss", "Add a feed", cx)))
                    .children(feed_open.then(|| {
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(feed_label.min_w(px(120.)).w(px(130.)))
                            .child(feed_url.min_w(px(150.)).flex_1())
                            .child(
                                add("add-feed", "Add feed")
                                    .on_click(cx.listener(|this, _, _, cx| this.add_feed(cx))),
                            )
                            .children(self.sources_said("add-rss", cx))
                    })),
            ))
            .child(folding_setting(
                host_open,
                "PeerTube",
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(hosts.child(self.fold("add-site", "Add a site", cx)))
                    .children(host_open.then(|| {
                        div().flex().flex_wrap().gap_2().child(add_host).child(
                            add("add-peertube", "Add PeerTube instance")
                                .on_click(cx.listener(|this, _, w, cx| this.add_peertube(w, cx))),
                        )
                        .children(self.sources_said("add-site", cx))
                    })),
            ))
            .children(self.sources_said("", cx))
            .child(note(
                "providers-private",
                "Addresses and keys are kept in the system credential store and never written to \
                 logs.",
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_unique_and_present() {
        assert_eq!(valid_label(" Home ", &["Other"]), Ok("Home".into()));
        assert!(valid_label("", &[]).is_err());
        assert!(valid_label("home", &["Home"]).is_err());
    }
}
