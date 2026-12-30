//! Settings › Watch sync: turn sync on for the active profile with one
//! press, or join another device's with its code, settle conflicts, and see
//! how it goes. From there another device is added, devices are listed and
//! removed, and sync is turned off or deleted from the server. What the
//! service calls a space is never named here.
//!
//! Requests run on their own threads. An answer that arrives after the
//! viewer switched profiles is dropped.

use std::collections::HashSet;

use gpui::{Context, KeyDownEvent, Role, SharedString, Window, div, prelude::*, px, rgb};
use torflix_core::ProfileId;
use torflix_store::{Conflict, Preview, SyncLink, now_ms};
use torflix_sync_client::{Client, Error};
use torflix_sync_protocol::{Device, Key, MAX_NAME, Paired, Record};

use crate::platform::credentials::Storage;
use crate::sync::{Command, credential_name};
use crate::ui::card::MUTED;
use crate::ui::field::{Field, Outcome};
use crate::ui::home::Shell;
use crate::ui::settings::{TMDB, choices, label, note, section, setting};
use crate::ui::style::tab_button_style as button_style;

/// The service Torflix's own builds offer by default.
pub const DEFAULT_SERVER: &str = "https://torflix.thiscord.com.tr";

/// How to run a sync server of one's own.
pub const OWN_SERVER: &str =
    "https://github.com/BugraEryilmaz/torflix/blob/master/docs/sync-deploy.md#your-own-server";

pub struct SyncPanel {
    pub server: Field,
    pub invitation: Field,
    pub name: Field,
    /// The field for another device's code is shown.
    pub have_code: bool,
    /// What is seldom needed is unfolded: the server, this device's name,
    /// pausing and deleting.
    pub advanced: bool,
    pub status: SharedString,
    pub link: Option<SyncLink>,
    /// What finishing the first merge would do, while reviewing.
    pub preview: Option<Preview>,
    /// Works where the viewer keeps this device's side.
    pub keep_local: HashSet<String>,
    pub conflicts: Vec<Conflict>,
    /// Titles the other devices speak of whose details are missing here.
    pub missing: usize,
    /// A code for another device: what to do with it, and the code itself,
    /// which stays out of the accessibility tree; Copy code hands it over.
    pub invitation_code: Option<SharedString>,
    pub(crate) invitation_value: Option<String>,
    pub devices: Option<Vec<Device>>,
    /// Delete was pressed once.
    pub confirm_delete: bool,
    pub busy: bool,
    /// A sync the viewer asked for is under way, counted so that a late
    /// check never ends a newer one.
    pub(crate) syncing: Option<u64>,
    syncs: u64,
    /// What went wrong with the last request, until the next.
    pub(crate) trouble: Option<Trouble>,
    /// What the service said of the last failed sync is unfolded.
    pub(crate) error_open: bool,
    /// Bumped when the profile changes, so late answers are dropped.
    generation: u64,
}

/// A request that failed: one plain sentence, what to press, and what was
/// said behind Details.
#[derive(Clone, Debug)]
pub(crate) struct Trouble {
    pub said: SharedString,
    pub again: Option<Ask>,
    pub detail: String,
    pub open: bool,
}

/// What a press asks of the sync service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Start,
    Link,
    Invite,
    Devices,
    Revoke(u64),
    Unlink,
    Delete,
    Now,
    /// Read how to run a sync server.
    OwnServer,
}

/// What went wrong, in plain words, and what helps: the same again, or
/// turning sync off when this device was removed from it.
pub(crate) fn trouble(error: &Error, ask: Ask) -> Trouble {
    let (said, again, detail) = match error {
        Error::Address(why) => (format!("{}.", why.trim_end_matches('.')), None, ""),
        Error::Offline(why) => (
            "The sync service cannot be reached. Check the connection and try again.".into(),
            Some(ask),
            why.as_str(),
        ),
        Error::Revoked => (
            "This device was removed from sync, or sync was deleted for every device. Turn it \
             off here; your history stays."
                .into(),
            Some(Ask::Unlink),
            "",
        ),
        Error::Full if ask == Ask::Start => (
            "This sync server is full and takes nobody new. You can run your own sync server and \
             enter its address under Advanced."
                .into(),
            Some(Ask::OwnServer),
            "",
        ),
        Error::Full => (FULL.into(), None, ""),
        Error::Refused {
            status: 403,
            message,
        } if ask == Ask::Start => (
            "Sync was turned on too many times from your network. Turn it off for a profile that \
             does not need it, or run your own sync server."
                .into(),
            Some(Ask::OwnServer),
            message.as_str(),
        ),
        Error::Refused {
            status: 429,
            message,
        } if ask == Ask::Start => (
            "Sync was turned on too often from your network. Try again in an hour.".into(),
            Some(ask),
            message.as_str(),
        ),
        Error::Refused {
            status: 404,
            message,
        } if ask == Ask::Start => (
            "This sync server is older than this Torflix, and sync cannot be turned on until it \
             is updated."
                .into(),
            Some(ask),
            message.as_str(),
        ),
        Error::Refused {
            status: 429,
            message,
        } => (
            "The sync service was asked too often. Wait a minute, then try again.".into(),
            Some(ask),
            message.as_str(),
        ),
        Error::Refused { message, .. } if ask == Ask::Link => (
            "That code did not work. A code works once and only for an hour: press Add a device \
             on the other computer for a new one, and check that all of it is here. If that \
             device uses another sync server, enter its address under Advanced first."
                .into(),
            None,
            message.as_str(),
        ),
        Error::Refused { message, .. } => (
            "The sync service did not accept that. Try again in a moment.".into(),
            Some(ask),
            message.as_str(),
        ),
        Error::Local(why) => (
            "This computer could not do its part. Try again.".into(),
            Some(ask),
            why.as_str(),
        ),
    };
    Trouble {
        said: said.into(),
        again,
        detail: detail.to_owned(),
        open: false,
    }
}

const FULL: &str = "The sync server keeps no more history for this profile.";

/// How the last sync failed, in plain words, from what was saved of it.
fn plain_failure(error: &str) -> &'static str {
    if error.starts_with("The sync service is unreachable") {
        "The sync service cannot be reached."
    } else if error.starts_with("This device is no longer") {
        "This device was removed from sync, or sync was deleted for every device: turn it off here."
    } else if error.starts_with("The sync service is full") {
        FULL
    } else if error.starts_with("The sync service refused") {
        "The sync service did not accept the last changes."
    } else {
        "The last sync did not work."
    }
}

/// A sync that has said nothing for this long is not waited for.
const SYNC_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

fn device_name() -> String {
    let name = std::env::var(if cfg!(windows) {
        "COMPUTERNAME"
    } else {
        "HOST"
    })
    .ok()
    .filter(|n| !n.trim().is_empty())
    .unwrap_or_else(|| if cfg!(windows) { "Windows PC" } else { "Mac" }.into());
    name.trim().chars().take(MAX_NAME).collect()
}

impl SyncPanel {
    pub fn new(cx: &mut gpui::App) -> Self {
        let mut server = Field::new(cx.focus_handle(), 200, false);
        server.text = DEFAULT_SERVER.into();
        let mut name = Field::new(cx.focus_handle(), MAX_NAME, false);
        name.text = device_name();
        // Filled in for the viewer: typing replaces them.
        server.select_all();
        name.select_all();
        Self {
            server,
            // A pairing code grants access: kept out of the tree.
            invitation: Field::new(cx.focus_handle(), 32, false).private(),
            name,
            have_code: false,
            advanced: false,
            status: SharedString::default(),
            link: None,
            preview: None,
            keep_local: HashSet::new(),
            conflicts: Vec::new(),
            missing: 0,
            invitation_code: None,
            invitation_value: None,
            devices: None,
            confirm_delete: false,
            busy: false,
            syncing: None,
            syncs: 0,
            trouble: None,
            error_open: false,
            generation: 0,
        }
    }

    /// Forget what was shown for the previous profile.
    pub fn reset(&mut self) {
        self.generation += 1;
        self.have_code = false;
        self.advanced = false;
        self.status = SharedString::default();
        self.link = None;
        self.preview = None;
        self.keep_local.clear();
        self.conflicts.clear();
        self.invitation_code = None;
        self.invitation_value = None;
        self.devices = None;
        self.confirm_delete = false;
        self.busy = false;
        self.syncing = None;
        self.trouble = None;
        self.error_open = false;
        self.invitation.text.clear();
        // Folded away, another server would be used unseen.
        self.server.text = DEFAULT_SERVER.into();
        self.server.select_all();
    }

    pub(crate) fn field(&mut self, which: SyncField) -> &mut Field {
        match which {
            SyncField::Server => &mut self.server,
            SyncField::Invitation => &mut self.invitation,
            SyncField::Name => &mut self.name,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncField {
    Server,
    Invitation,
    Name,
}

/// "37 min" or "1 h 05 min".
fn position(ms: u64) -> String {
    let minutes = ms / 60_000;
    if minutes >= 60 {
        format!("{} h {:02} min", minutes / 60, minutes % 60)
    } else {
        format!("{minutes} min")
    }
}

fn describe(local: (u64, bool)) -> String {
    match local {
        (0, true) => "watched".into(),
        (0, false) => "not started".into(),
        (at, true) => format!("watched, at {}", position(at)),
        (at, false) => format!("at {}", position(at)),
    }
}

fn describe_remote(record: &Record) -> String {
    describe((record.position_ms, record.watched))
}

fn ago(ms: i64) -> String {
    let minutes = (now_ms() - ms).max(0) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=2879 => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}

/// What is said of `count` titles whose details are missing here.
fn missing(count: usize, token: bool) -> Option<String> {
    let titles = match count {
        0 => return None,
        1 => "1 title".to_owned(),
        n => format!("{n} titles"),
    };
    Some(match token {
        true => format!("The details of {titles} from your other devices are still to come."),
        false => format!(
            "{titles} from your other devices will show here once you add a TMDB token under \
             Accounts and keys."
        ),
    })
}

/// The link's state in one sentence.
fn summary(link: &SyncLink) -> String {
    let mut parts = Vec::new();
    if !link.enabled {
        parts.push("Paused.".to_string());
    }
    parts.push(match link.last_success_ms {
        Some(at) => format!("Last synced {}.", ago(at)),
        None => "Not synced yet.".into(),
    });
    match link.pending + link.marks + link.settings {
        0 => {}
        1 => parts.push("1 change waiting.".into()),
        n => parts.push(format!("{n} changes waiting.")),
    }
    if let Some(error) = &link.last_error {
        let retry = if link.enabled && link.failures > 0 {
            " Trying again automatically."
        } else {
            ""
        };
        parts.push(format!("{}{retry}", plain_failure(error)));
    }
    parts.join(" ")
}

impl Shell {
    pub(crate) fn active_profile(&self) -> Option<ProfileId> {
        self.profile.as_ref().map(|p| p.id)
    }

    pub(crate) fn sync_command(&self, command: Command) {
        if let Some(syncer) = &self.syncer {
            syncer.send(command);
        }
    }

    /// Sync now, saying `said` until the pass is over.
    fn sync_and_say(&mut self, said: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        let panel = &mut self.settings_page.sync;
        panel.syncs += 1;
        let this_one = panel.syncs;
        panel.syncing = Some(this_one);
        panel.trouble = None;
        panel.status = said.into();
        self.sync_command(Command::Now(profile));
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SYNC_WAIT).await;
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.settings_page.sync;
                if panel.syncing == Some(this_one) {
                    panel.syncing = None;
                    panel.status = SharedString::default();
                    let error = Error::Offline("no answer in 90 s".into());
                    panel.trouble = Some(trouble(&error, Ask::Now));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The pass of the profile shown is over: how it went is in the link's
    /// own sentence.
    pub(crate) fn sync_over(&mut self) {
        let panel = &mut self.settings_page.sync;
        if panel.syncing.take().is_some() {
            panel.status = SharedString::default();
        }
    }

    /// Say why the request did not work, with the way on beside it.
    fn sync_failed(&mut self, error: &Error, ask: Ask, cx: &mut Context<Self>) {
        log::warn!("Watch sync: {error}");
        let panel = &mut self.settings_page.sync;
        panel.status = SharedString::default();
        panel.trouble = Some(trouble(error, ask));
        cx.notify();
    }

    /// The action beside what went wrong.
    pub(crate) fn sync_ask(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        if ask == Ask::OwnServer {
            // What went wrong stays, with the field for the address.
            self.settings_page.sync.advanced = true;
            cx.open_url(OWN_SERVER);
            cx.notify();
            return;
        }
        self.settings_page.sync.trouble = None;
        // The button that was pressed goes with the trouble.
        self.settings_page.focus.focus(window, cx);
        match ask {
            Ask::Start => self.turn_sync_on(window, cx),
            Ask::Link => self.link_sync(window, cx),
            Ask::OwnServer => {}
            Ask::Invite => self.invite_device(window, cx),
            Ask::Devices => self.list_sync_devices(window, cx),
            Ask::Revoke(id) => self.revoke_sync_device(id, window, cx),
            Ask::Unlink => self.unlink_sync(window, cx),
            Ask::Delete => {
                // It was confirmed already.
                self.settings_page.sync.confirm_delete = true;
                self.delete_sync_space(window, cx)
            }
            Ask::Now => self.sync_now(window, cx),
        }
    }

    /// Reload the link, its conflicts and, while reviewing, the preview.
    pub(crate) fn reload_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        let generation = self.settings_page.sync.generation;
        let reply = self.store.run(move |r| {
            let link = r.sync_link(profile)?;
            let conflicts = r.sync_conflicts(profile)?;
            let preview = match &link {
                Some(link) if link.reviewing && link.last_success_ms.is_some() => {
                    Some(r.sync_preview(profile)?)
                }
                _ => None,
            };
            let missing = r.titles_wanted(profile)?.len();
            Ok((link, conflicts, preview, missing))
        });
        cx.spawn_in(window, async move |this, cx| {
            let loaded = reply.await;
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.settings_page.sync;
                if panel.generation != generation {
                    return;
                }
                match loaded {
                    Ok((link, conflicts, preview, missing)) => {
                        if panel.preview.is_none() {
                            // Each work starts on the space's side.
                            panel.keep_local.clear();
                        }
                        panel.link = link;
                        panel.conflicts = conflicts;
                        panel.preview = preview;
                        panel.missing = missing;
                    }
                    Err(e) => shell.report(format!("Cannot read how sync is doing: {e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The active profile's client, with its credential.
    fn sync_client(&self) -> Result<Client, Error> {
        let link = self
            .settings_page
            .sync
            .link
            .as_ref()
            .ok_or_else(|| Error::Address("This profile is not linked".into()))?;
        let credential = self
            .credentials
            .get(&credential_name(&link.space, link.device))
            // Without its key the service no longer knows this device.
            .ok_or(Error::Revoked)?;
        Client::new(&link.server, Some(credential))
    }

    /// Run `request` on its own thread, then `done` with its answer. If the
    /// profile changed meanwhile, `done` runs only when `always` is set:
    /// for work that must finish, such as storing a new credential.
    fn sync_request<T: Send + 'static>(
        &mut self,
        busy: &str,
        always: bool,
        request: impl FnOnce() -> Result<T, Error> + Send + 'static,
        done: impl FnOnce(&mut Shell, Result<T, Error>, &mut Window, &mut Context<Shell>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.settings_page.sync;
        if panel.busy {
            return;
        }
        panel.busy = true;
        panel.trouble = None;
        panel.status = busy.to_owned().into();
        let generation = panel.generation;
        let (send, receive) = async_channel::bounded(1);
        if cfg!(test) {
            // Window tests answer at once, so no other thread wakes the window.
            let _ = send.try_send(request());
        } else {
            std::thread::spawn(move || {
                let _ = send.send_blocking(request());
            });
        }
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = receive.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                let current = shell.settings_page.sync.generation == generation;
                if !current && !always {
                    return;
                }
                if current {
                    shell.settings_page.sync.busy = false;
                    shell.settings_page.sync.status = SharedString::default();
                }
                done(shell, answer, window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Settings with the field for another device's code, ready to be typed
    /// in.
    pub(crate) fn enter_sync_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings_at(crate::ui::settings::Category::Sync, window, cx);
        let panel = &mut self.settings_page.sync;
        panel.have_code = true;
        panel.invitation.focus.focus(window, cx);
        cx.notify();
    }

    /// Turn sync on: the server makes this profile a place of its own, and
    /// what it has goes there.
    pub(crate) fn turn_sync_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.join_sync(
            Ask::Start,
            "Turning sync on…",
            Client::new_space,
            window,
            cx,
        );
    }

    /// Join the sync of the device that gave out the code.
    pub(crate) fn link_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &mut self.settings_page.sync;
        let invitation = panel.invitation.text.trim().to_owned();
        if invitation.is_empty() {
            panel.status = "Enter the code from the other device".into();
            cx.notify();
            return;
        }
        let pair = move |client: &Client, name: &str| client.pair(&invitation, name);
        self.join_sync(Ask::Link, "Connecting…", pair, window, cx);
    }

    /// Get this device a credential with `pair`, given its name, and link
    /// the active profile with it. The first sync does the rest.
    fn join_sync(
        &mut self,
        ask: Ask,
        busy: &str,
        pair: impl FnOnce(&Client, &str) -> Result<Paired, Error> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        let panel = &mut self.settings_page.sync;
        let server = panel.server.text.trim().to_owned();
        let mut name = panel.name.text.trim().to_owned();
        if name.is_empty() {
            name = device_name();
            panel.name.text = name.clone();
        }
        let client = match Client::new(&server, None) {
            Ok(client) => client,
            Err(e) => {
                self.settings_page.sync.advanced = true;
                return self.sync_failed(&e, ask, cx);
            }
        };
        let store = self.store.clone();
        self.sync_request(
            busy,
            true,
            move || {
                let paired = pair(&client, &name)?;
                let (space, device) = (paired.space.clone(), paired.device);
                store
                    .run_blocking(move |r| r.link_sync(profile, &server, &space, device))
                    .map_err(|e| Error::Local(format!("Cannot save the link: {e:#}")))?;
                Ok(paired)
            },
            move |shell, paired, window, cx| {
                let active = shell.active_profile() == Some(profile);
                let paired = match paired {
                    Ok(paired) => paired,
                    Err(e) => {
                        if active {
                            // With a server of one's own as the way on, its
                            // address is asked for right here.
                            shell.settings_page.sync.advanced |= e == Error::Full;
                            shell.sync_failed(&e, ask, cx);
                        }
                        return;
                    }
                };
                // The link is saved: its credential is kept even if the
                // viewer switched profiles meanwhile.
                let storage = shell.credentials.set(
                    &credential_name(&paired.space, paired.device),
                    &paired.credential,
                );
                shell.sync_command(Command::Credential(profile, Some(paired.credential)));
                if !active {
                    shell.sync_command(Command::Now(profile));
                    return;
                }
                let panel = &mut shell.settings_page.sync;
                panel.invitation.text.clear();
                panel.have_code = false;
                panel.advanced = false;
                shell.sync_and_say("Sync is on. Syncing…", window, cx);
                if let Storage::Session { reason } = storage {
                    shell.fail(
                        "Sync is on until Torflix quits: this computer would not keep the key."
                            .into(),
                        crate::ui::home::Retry::Nothing,
                        reason,
                        cx,
                    );
                }
                shell.reload_sync(window, cx);
            },
            window,
            cx,
        );
    }

    pub(crate) fn finish_sync_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        let keep = self.settings_page.sync.keep_local.clone();
        let reply = self.store.run(move |r| r.finish_review(profile, &keep));
        cx.spawn_in(window, async move |this, cx| {
            let finished = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match finished {
                Ok(()) => {
                    shell.settings_page.sync.preview = None;
                    shell.sync_and_say("Syncing…", window, cx);
                    shell.reload_sync(window, cx);
                    shell.refresh(None, window, cx);
                    shell.refresh_suggestions(window, cx);
                }
                Err(e) => shell.report(format!("Cannot finish turning sync on: {e:#}"), cx),
            });
        })
        .detach();
    }

    fn resolve_sync_conflict(
        &mut self,
        key: String,
        keep_local: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        let reply = self
            .store
            .run(move |r| r.resolve_conflict(profile, &key, keep_local));
        cx.spawn_in(window, async move |this, cx| {
            let resolved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match resolved {
                Ok(()) => {
                    shell.sync_and_say("Syncing…", window, cx);
                    shell.reload_sync(window, cx);
                    shell.refresh(None, window, cx);
                }
                Err(e) => shell.report(format!("Cannot settle it: {e:#}"), cx),
            });
        })
        .detach();
    }

    fn set_sync_enabled(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        let reply = self
            .store
            .run(move |r| r.set_sync_enabled(profile, enabled));
        cx.spawn_in(window, async move |this, cx| {
            let saved = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match saved {
                Ok(()) => {
                    if enabled {
                        shell.sync_and_say("Syncing…", window, cx);
                    }
                    shell.reload_sync(window, cx);
                }
                Err(e) => shell.report(format!("Cannot change sync: {e:#}"), cx),
            });
        })
        .detach();
    }

    pub(crate) fn sync_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_page.sync.syncing.is_some() {
            return;
        }
        if let Err(e) = self.sync_client() {
            return self.sync_failed(&e, Ask::Now, cx);
        }
        self.sync_and_say("Syncing…", window, cx);
        self.reload_sync(window, cx);
    }

    pub(crate) fn invite_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = match self.sync_client() {
            Ok(client) => client,
            Err(e) => return self.sync_failed(&e, Ask::Invite, cx),
        };
        self.sync_request(
            "Asking for a code…",
            false,
            move || client.invite(),
            |shell, invitation, _, cx| match invitation {
                Ok(invitation) => {
                    let left = (invitation.expires_ms - now_ms()).max(1) as u64;
                    let minutes = left.div_ceil(60_000);
                    let panel = &mut shell.settings_page.sync;
                    let own = panel.link.as_ref().filter(|l| l.server != DEFAULT_SERVER);
                    let server = own.map_or(String::new(), |link| {
                        format!(" Under Advanced, enter {} as the server.", link.server)
                    });
                    let said = format!(
                        "On the other device, open Settings › Sync.{server} Choose I have a code \
                         and enter this one within {minutes} min. It works once."
                    );
                    panel.invitation_code = Some(said.into());
                    panel.invitation_value = Some(invitation.code.clone());
                }
                Err(e) => shell.sync_failed(&e, Ask::Invite, cx),
            },
            window,
            cx,
        );
    }

    pub(crate) fn list_sync_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = match self.sync_client() {
            Ok(client) => client,
            Err(e) => return self.sync_failed(&e, Ask::Devices, cx),
        };
        self.sync_request(
            "Listing devices…",
            false,
            move || client.devices(),
            |shell, devices, _, cx| match devices {
                Ok(devices) => shell.settings_page.sync.devices = Some(devices),
                Err(e) => shell.sync_failed(&e, Ask::Devices, cx),
            },
            window,
            cx,
        );
    }

    fn revoke_sync_device(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let client = match self.sync_client() {
            Ok(client) => client,
            Err(e) => return self.sync_failed(&e, Ask::Revoke(id), cx),
        };
        self.sync_request(
            "Removing the device…",
            false,
            move || client.revoke(id).and_then(|()| client.devices()),
            move |shell, devices, _, cx| match devices {
                Ok(devices) => {
                    shell.settings_page.sync.devices = Some(devices);
                    shell.settings_page.sync.status =
                        "Removed. It no longer syncs with this one.".into();
                }
                Err(e) => shell.sync_failed(&e, Ask::Revoke(id), cx),
            },
            window,
            cx,
        );
    }

    /// Turn sync off here, after removing this device from the server if
    /// possible.
    pub(crate) fn unlink_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.settings_page.sync.link.clone() else {
            return;
        };
        let client = self.sync_client();
        let name = self.settings_page.sync.name.text.clone();
        self.sync_request(
            "Turning sync off…",
            true,
            move || match client {
                Ok(client) => client.revoke(link.device),
                Err(e) => Err(e),
            },
            move |shell, revoked, window, cx| {
                let note = match revoked {
                    Ok(()) | Err(Error::Revoked) => {
                        "Sync is off here. Your history is kept.".into()
                    }
                    Err(_) => format!(
                        "Sync is off here, and your history is kept. The server could not be told, \
                         so remove “{name}” under Devices on another of your devices."
                    ),
                };
                shell.forget_sync_link(&link, note, window, cx);
            },
            window,
            cx,
        );
    }

    fn delete_sync_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings_page.sync.confirm_delete {
            self.settings_page.sync.confirm_delete = true;
            cx.notify();
            return;
        }
        self.settings_page.sync.confirm_delete = false;
        let Some(link) = self.settings_page.sync.link.clone() else {
            return;
        };
        let client = match self.sync_client() {
            Ok(client) => client,
            Err(e) => return self.sync_failed(&e, Ask::Delete, cx),
        };
        let space = link.space.clone();
        self.sync_request(
            "Deleting from the server…",
            true,
            move || client.delete_space(&space),
            move |shell, deleted, window, cx| match deleted {
                Ok(()) => shell.forget_sync_link(
                    &link,
                    "Deleted from the server, and sync is off. Your history here is kept.".into(),
                    window,
                    cx,
                ),
                Err(e) => {
                    if shell.active_profile() == Some(link.profile) {
                        shell.sync_failed(&e, Ask::Delete, cx);
                    }
                }
            },
            window,
            cx,
        );
    }

    /// Remove the link, its queue and its credential from this device.
    fn forget_sync_link(
        &mut self,
        link: &SyncLink,
        note: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let profile = link.profile;
        let _ = self
            .credentials
            .delete(&credential_name(&link.space, link.device));
        // Only this link: the profile may have been linked again meanwhile.
        let (space, device) = (link.space.clone(), link.device);
        let reply = self.store.run(move |r| {
            let same = r
                .sync_link(profile)?
                .is_some_and(|l| l.space == space && l.device == device);
            if same {
                r.unlink_sync(profile)?;
            }
            Ok(same)
        });
        cx.spawn_in(window, async move |this, cx| {
            let unlinked = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if let Ok(true) = unlinked {
                    shell.sync_command(Command::Credential(profile, None));
                }
                if shell.active_profile() != Some(profile) {
                    if let Err(e) = unlinked {
                        shell.report(format!("Cannot turn sync off: {e:#}"), cx);
                    }
                    return;
                }
                match unlinked {
                    Ok(true) => {
                        let panel = &mut shell.settings_page.sync;
                        panel.reset();
                        panel.status = note.into();
                    }
                    // Linked again since; that link stays.
                    Ok(false) => {}
                    Err(e) => shell.report(format!("Cannot turn sync off: {e:#}"), cx),
                }
                shell.reload_sync(window, cx);
            });
        })
        .detach();
    }

    pub(crate) fn sync_typed(
        &mut self,
        which: SyncField,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.sync.field(which).defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.settings_page.sync.field(which).key(event, cx) {
            Outcome::Submit => match which {
                SyncField::Invitation => self.link_sync(window, cx),
                SyncField::Server => self.settings_page.sync.name.focus.focus(window, cx),
                SyncField::Name => self.settings_page.focus.focus(window, cx),
            },
            Outcome::Cancel => self.settings_page.focus.focus(window, cx),
            Outcome::Changed => {
                self.settings_page.sync.status = SharedString::default();
                self.settings_page.sync.trouble = None;
            }
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    pub(crate) fn sync_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let panel = &self.settings_page.sync;
        let button = |id: &'static str, text: &str, description: &str, main: bool| {
            button_style(main)
                .debug_selector(move || id.to_string())
                .id(id)
                .role(Role::Button)
                .aria_label(SharedString::from(description.to_owned()))
                .child(text.to_owned())
        };
        let waits = panel.busy || panel.syncing.is_some();
        let failed = panel.trouble.clone().map(|trouble| {
            let open = trouble.open;
            let detail = trouble.detail.clone();
            div()
                .id("sync-trouble")
                .debug_selector(|| "sync-trouble".into())
                .role(Role::Alert)
                .aria_label(trouble.said.clone())
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_lg()
                .bg(rgb(crate::ui::style::ROW))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(260.))
                                .text_color(rgb(crate::ui::style::CAUTION))
                                .child(trouble.said),
                        )
                        .when_some(trouble.again, |row, ask| {
                            let (text, said) = match ask {
                                Ask::Unlink => ("Turn off", "Turn sync off for this profile"),
                                Ask::OwnServer => (
                                    "Run your own server",
                                    "Read how to run your own sync server",
                                ),
                                _ => ("Try again", "Try that again"),
                            };
                            row.child(button("sync-again", text, said, true).text_sm().on_click(
                                cx.listener(move |this, _, w, cx| this.sync_ask(ask, w, cx)),
                            ))
                        })
                        .when(!detail.is_empty(), |row| {
                            row.child(
                                button(
                                    "sync-trouble-details",
                                    if open { "Hide details" } else { "Details" },
                                    "What the sync service said",
                                    false,
                                )
                                .aria_expanded(open)
                                .text_sm()
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(t) = this.settings_page.sync.trouble.as_mut() {
                                            t.open = !t.open;
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                )
                .when(open, |part| {
                    part.child(note("sync-trouble-detail", detail.clone()))
                })
        });
        let on_button = panel.syncing.is_some()
            && !panel.busy
            && panel
                .link
                .as_ref()
                .is_some_and(|l| l.enabled && !l.reviewing);
        let status = div()
            .id("sync-status")
            .debug_selector(|| "sync-status".into())
            .role(Role::Status)
            .aria_label(panel.status.clone())
            .text_sm()
            .text_color(rgb(MUTED))
            // Sync now turns by itself: it is not said twice.
            .children(
                (!on_button && !panel.status.is_empty()).then(|| match waits {
                    true => crate::ui::motion::waiting("sync-ring", panel.status.clone(), 0xffffff),
                    false => div().child(panel.status.clone()),
                }),
            );
        // Said first, where the eyes are, and not under every button.
        let status = div().flex().flex_col().child(status).children(failed);
        let mut part = section("Watch sync");
        let advanced = panel.advanced;
        let fold = crate::ui::style::quiet(
            "sync-advanced",
            if advanced {
                "Hide advanced"
            } else {
                "Advanced"
            },
        )
        .debug_selector(|| "sync-advanced".into())
        .aria_expanded(advanced)
        .text_sm()
        .on_click(cx.listener(|this, _, _, cx| {
            let panel = &mut this.settings_page.sync;
            panel.advanced = !panel.advanced;
            panel.confirm_delete = false;
            cx.notify();
        }));
        let Some(link) = &panel.link else {
            let field = |which: SyncField, id: &'static str, name: &str, hint: &str| {
                let field = match which {
                    SyncField::Server => &panel.server,
                    SyncField::Invitation => &panel.invitation,
                    SyncField::Name => &panel.name,
                };
                field
                    .render(id, name, hint, window)
                    .debug_selector(move || id.to_string())
                    .on_key_down(cx.listener(move |this, event, window, cx| {
                        this.sync_typed(which, event, window, cx)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings_page.sync.field(which).focus.focus(window, cx);
                        cx.notify();
                    }))
            };
            let have_code = panel.have_code;
            return part
                .child(note(
                    "sync-note",
                    "Optional. Continue on another computer where you left off. Shared for this \
                     profile: which movies and episodes with a TMDB match you watched, how far \
                     and when, the series you follow, your watchlist, favorites, ratings and \
                     other marks, and your languages, subtitles, genres and autoplay. Files, \
                     sources, searches, keys and the other settings stay here. Whoever runs the sync server can see \
                     what is shared, and the network address sync was turned on from. The server's \
                     copy is deleted once sync is off on every device.",
                ))
                .child(
                    choices()
                        .child(
                            button(
                                "sync-start",
                                "Turn on sync",
                                "Turn on sync for this profile",
                                !have_code && panel.trouble.is_none(),
                            )
                            .on_click(cx.listener(|this, _, w, cx| this.turn_sync_on(w, cx))),
                        )
                        .child(
                            button(
                                "sync-have-code",
                                "I have a code",
                                "Enter a code from another device",
                                false,
                            )
                            .aria_expanded(have_code)
                            .on_click(cx.listener(|this, _, w, cx| {
                                let panel = &mut this.settings_page.sync;
                                panel.have_code = !panel.have_code;
                                match panel.have_code {
                                    true => panel.invitation.focus.focus(w, cx),
                                    false => this.settings_page.focus.focus(w, cx),
                                }
                                cx.notify();
                            })),
                        ),
                )
                .when(have_code, |part| {
                    part.child(note(
                        "sync-code-note",
                        "On the device that already syncs, open Settings › Sync and press Add a \
                         device. Then type the code from that screen into this field.",
                    ))
                    .child(setting(
                        "Code",
                        choices()
                            .child(field(
                                SyncField::Invitation,
                                "sync-invitation",
                                "Code from the other device",
                                "XXXX-XXXX-XXXX",
                            ))
                            .child(
                                button("sync-link", "Connect", "Connect with this code", true)
                                    .on_click(cx.listener(|this, _, w, cx| this.link_sync(w, cx))),
                            ),
                    ))
                })
                .child(status.child(choices().child(fold)))
                .when(advanced, |part| {
                    part.child(setting(
                        "Server",
                        field(
                            SyncField::Server,
                            "sync-server",
                            "Sync server address",
                            DEFAULT_SERVER,
                        ),
                    ))
                    .child(setting(
                        "This device's name",
                        field(SyncField::Name, "sync-name", "This device's name", "Laptop"),
                    ))
                });
        };

        if link.reviewing {
            match &panel.preview {
                // How reading it goes is told under this.
                None if waits || panel.trouble.is_some() || link.last_success_ms.is_some() => {}
                None => {
                    part = part
                        .child(note(
                            "sync-unfinished",
                            "Sync is not on yet: this device has not reached the sync server.",
                        ))
                        .child(
                            choices()
                                .child(
                                    button("sync-read", "Try again", "Try again", true).on_click(
                                        cx.listener(|this, _, w, cx| this.sync_now(w, cx)),
                                    ),
                                )
                                .child(
                                    button(
                                        "sync-cancel",
                                        "Cancel",
                                        "Cancel turning sync on",
                                        false,
                                    )
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.unlink_sync(w, cx)),
                                    ),
                                ),
                        )
                }
                Some(preview) => {
                    part = part.child(note(
                        "sync-review-note",
                        "This profile and your other devices both have a history. Merging them \
                         cannot be undone, so press Cancel if the code is from another viewer's \
                         profile. Nothing here is shared until you press Merge. For titles that \
                         differ, choose which to keep. Of two ratings of one title, the later \
                         one stays.",
                    ));
                    let mut text = format!(
                        "{} from this device will be added to the others. {} from the others \
                         will be added here. {} differ.",
                        preview.upload,
                        preview.download,
                        preview.conflicts.len()
                    );
                    match link.marks {
                        0 => {}
                        1 => text += " 1 follow, rating or other mark goes with it.",
                        n => text += &format!(" {n} follows, ratings and other marks go with it."),
                    }
                    let text = SharedString::from(text);
                    part = part.child(
                        div()
                            .id("sync-preview")
                            .role(Role::Status)
                            .aria_label(text.clone())
                            .child(text),
                    );
                    for (i, conflict) in preview.conflicts.iter().enumerate() {
                        let keep = panel.keep_local.contains(&conflict.key);
                        let (title, known_as) = conflict_said(conflict);
                        let (here, there) = (conflict.key.clone(), conflict.key.clone());
                        let choice = |id: String, text: String, on: bool| {
                            crate::ui::settings::chip(id, text, Role::RadioButton, on)
                        };
                        part = part.child(setting_row(
                            i,
                            &title,
                            known_as,
                            choices()
                                .child(
                                    choice(
                                        format!("sync-review-{i}-local"),
                                        format!("This device: {}", describe(conflict.local)),
                                        keep,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.settings_page.sync.keep_local.insert(here.clone());
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    choice(
                                        format!("sync-review-{i}-remote"),
                                        format!(
                                            "Other devices: {}",
                                            describe_remote(&conflict.remote)
                                        ),
                                        !keep,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.settings_page.sync.keep_local.remove(&there);
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ));
                    }
                    part = part.child(
                        choices()
                            .child(
                                button("sync-finish", "Merge", "Merge both histories", true)
                                    .on_click(
                                        cx.listener(|this, _, w, cx| {
                                            this.finish_sync_review(w, cx)
                                        }),
                                    ),
                            )
                            .child(
                                button("sync-cancel", "Cancel", "Cancel without merging", false)
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.unlink_sync(w, cx)),
                                    ),
                            ),
                    );
                }
            }
            return part.child(status);
        }

        part = part.child(
            div()
                .id("sync-summary")
                .debug_selector(|| "sync-summary".into())
                .role(Role::Status)
                .aria_label(SharedString::from(summary(link)))
                .child(summary(link)),
        );
        if let Some(said) = missing(panel.missing, self.credentials.has(TMDB)) {
            part = part.child(note("sync-missing", said));
        }
        if let Some(error) = link.last_error.clone() {
            let open = panel.error_open;
            part = part
                .child(
                    choices().child(
                        button(
                            "sync-error-details",
                            if open { "Hide details" } else { "Details" },
                            "What the last sync said",
                            false,
                        )
                        .aria_expanded(open)
                        .text_sm()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let panel = &mut this.settings_page.sync;
                            panel.error_open = !panel.error_open;
                            cx.notify();
                        })),
                    ),
                )
                .when(open, |part| part.child(note("sync-error-detail", error)));
        }
        for (i, conflict) in panel.conflicts.iter().enumerate() {
            let (title, known_as) = conflict_said(conflict);
            let (here, there) = (conflict.key.clone(), conflict.key.clone());
            part = part.child(setting_row(
                i,
                &title,
                known_as,
                choices()
                    .child(label(format!(
                        "Here {}, on another device {}",
                        describe(conflict.local),
                        describe_remote(&conflict.remote)
                    )))
                    .child(
                        button_style(false)
                            .id(SharedString::from(format!("sync-conflict-{i}-local")))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!(
                                "Keep this device's for {title}"
                            )))
                            .child("Keep this device's")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.resolve_sync_conflict(here.clone(), true, w, cx)
                            })),
                    )
                    .child(
                        button_style(false)
                            .id(SharedString::from(format!("sync-conflict-{i}-remote")))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!(
                                "Use the other device's for {title}"
                            )))
                            .child("Use the other's")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.resolve_sync_conflict(there.clone(), false, w, cx)
                            })),
                    ),
            ));
        }
        let enabled = link.enabled;
        part = part.child(
            choices()
                .child(if !enabled {
                    crate::ui::style::unavailable("sync-now", "Sync now", "Sync is paused")
                        .debug_selector(|| "sync-now".into())
                } else if panel.syncing.is_some() {
                    crate::ui::style::busy("sync-now", "Syncing…", "A sync is under way")
                        .debug_selector(|| "sync-now".into())
                } else {
                    button("sync-now", "Sync now", "Sync now", panel.trouble.is_none())
                        .on_click(cx.listener(|this, _, w, cx| this.sync_now(w, cx)))
                })
                .child(
                    button("sync-invite", "Add a device", "Add another device", false)
                        .on_click(cx.listener(|this, _, w, cx| this.invite_device(w, cx))),
                )
                .child(
                    button("sync-devices", "Devices", "List your devices", false)
                        .on_click(cx.listener(|this, _, w, cx| this.list_sync_devices(w, cx))),
                )
                .child(
                    button(
                        "sync-unlink",
                        "Turn off",
                        "Turn sync off for this profile here",
                        false,
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.unlink_sync(w, cx))),
                ),
        );
        if let Some((said, code)) = panel
            .invitation_code
            .clone()
            .zip(panel.invitation_value.clone())
        {
            part = part.child(
                div()
                    .id("sync-invitation-code")
                    .debug_selector(|| "sync-invitation-code".into())
                    .role(Role::Status)
                    // The code itself is shown, never said: Copy code hands
                    // it to the other device's screen reader user.
                    .aria_label(
                        "A code for the other device is ready: it is shown on screen and works \
                         once. Copy code puts it on the clipboard.",
                    )
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(div().text_2xl().child(code))
                    .child(
                        button_style(false)
                            .id("sync-copy-code")
                            .debug_selector(|| "sync-copy-code".into())
                            .role(Role::Button)
                            .aria_label("Copy the code")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(code) = &this.settings_page.sync.invitation_value {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        code.clone(),
                                    ));
                                    this.settings_page.sync.status = "Code copied".into();
                                    cx.notify();
                                }
                            }))
                            .child("Copy code"),
                    ),
            );
            part = part.child(note("sync-code-use", said));
        }
        if let Some(devices) = &panel.devices {
            for device in devices {
                let id = device.id;
                let seen = device
                    .last_seen_ms
                    .map(|at| format!("seen {}", ago(at)))
                    .unwrap_or_else(|| "never synced".into());
                let mut row = choices()
                    .items_center()
                    .child(format!("{} · {seen}", device.name));
                if device.current {
                    row = row.child(label("this device"));
                } else {
                    row = row.child(
                        button_style(false)
                            .id(SharedString::from(format!("sync-revoke-{id}")))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!("Remove {}", device.name)))
                            .child("Remove")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.revoke_sync_device(id, w, cx)
                            })),
                    );
                }
                part = part.child(row);
            }
        }
        let server = link.server.clone();
        part.child(status.child(choices().child(fold)))
            .when(advanced, |part| {
                part.child(
                    choices()
                        .items_center()
                        .child(
                            crate::ui::settings::chip(
                                "sync-enabled".into(),
                                "Sync this profile".into(),
                                Role::CheckBox,
                                enabled,
                            )
                            .on_click(cx.listener(
                                move |this, _, w, cx| this.set_sync_enabled(!enabled, w, cx),
                            )),
                        )
                        .child(
                            button(
                                "sync-delete",
                                match panel.confirm_delete {
                                    true => "Confirm: delete from the server",
                                    false => "Delete from the server",
                                },
                                match panel.confirm_delete {
                                    true => "Confirm deleting it for every device",
                                    false => "Delete this profile's history from the server",
                                },
                                false,
                            )
                            .on_click(cx.listener(|this, _, w, cx| this.delete_sync_space(w, cx))),
                        ),
                )
                .when(panel.confirm_delete, |part| {
                    part.child(note(
                        "sync-delete-note",
                        "This deletes the server's copy and turns sync off on every device. Each \
                         device keeps its own history. Press it again to confirm.",
                    ))
                })
                .child(label(format!("Server: {server}")))
            })
    }
}

/// A conflict's row: the title, then its choices.
/// `known_as` tells a title without a name here from another, for whoever
/// looks closer.
fn setting_row(
    i: usize,
    title: &str,
    known_as: Option<String>,
    control: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("sync-item-{i}")))
        .role(Role::Group)
        .aria_label(SharedString::from(title.to_owned()))
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(
            div()
                .id(SharedString::from(format!("sync-title-{i}")))
                .min_w(px(190.))
                .child(title.to_owned())
                .when_some(known_as, |name, known| {
                    name.role(Role::Label)
                        .aria_label(SharedString::from(format!("{title}, {known}")))
                        .tooltip(crate::ui::style::tip(known))
                }),
        )
        .child(control)
}

/// What a conflict is about. A title this computer has no name for is said
/// by what it is, and which one it is on TMDB comes beside it.
fn conflict_said(conflict: &Conflict) -> (String, Option<String>) {
    if let Some(title) = &conflict.title {
        return (title.clone(), None);
    }
    match Key::parse(&conflict.key) {
        Some(Key::Movie(id)) => (
            "A movie not in this library".into(),
            Some(format!("TMDB movie {id}")),
        ),
        Some(Key::Episode {
            series,
            season,
            number,
        }) => (
            format!("S{season} E{number} of a series not in this library"),
            Some(format!("TMDB series {series}")),
        ),
        None => (
            "A title not in this library".into(),
            Some(conflict.key.clone()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A title without a name here is said by what it is.
    #[test]
    fn a_conflict_without_a_name_is_said_in_words() {
        let of = |key: Key| {
            let key = key.to_string();
            conflict_said(&Conflict {
                key: key.clone(),
                title: None,
                local: (60_000, false),
                remote: Record {
                    key,
                    revision: 1,
                    generation: 1,
                    position_ms: 0,
                    duration_ms: None,
                    watched: true,
                    activity_ms: 0,
                },
            })
        };
        let (said, known) = of(Key::Episode {
            series: 1396,
            season: 1,
            number: 2,
        });
        assert_eq!(said, "S1 E2 of a series not in this library");
        assert_eq!(known.as_deref(), Some("TMDB series 1396"));
        let (said, known) = of(Key::Movie(77));
        assert_eq!(said, "A movie not in this library");
        assert_eq!(known.as_deref(), Some("TMDB movie 77"));
    }

    #[test]
    fn positions_read_naturally() {
        assert_eq!(position(37 * 60_000), "37 min");
        assert_eq!(position(65 * 60_000), "1 h 05 min");
        assert_eq!(describe((0, true)), "watched");
        assert_eq!(describe((12 * 60_000, false)), "at 12 min");
    }

    /// What the service or a library said is never the sentence shown.
    #[test]
    fn a_failure_is_plain_and_has_a_way_on() {
        let offline = trouble(
            &Error::Offline("dns error: no such host".into()),
            Ask::Devices,
        );
        assert!(!offline.said.contains("dns"), "{}", offline.said);
        assert_eq!(offline.again, Some(Ask::Devices));
        assert!(offline.detail.contains("dns"));
        let gone = trouble(&Error::Revoked, Ask::Invite);
        assert_eq!(gone.again, Some(Ask::Unlink));
        let full = trouble(&Error::Full, Ask::Start);
        assert!(full.said.contains("run your own"), "{}", full.said);
        assert_eq!(full.again, Some(Ask::OwnServer));
        assert_eq!(trouble(&Error::Full, Ask::Now).again, None);
        let refused = |status, ask| {
            let message = "credential revoked or unknown".to_owned();
            trouble(&Error::Refused { status, message }, ask)
        };
        let code = refused(404, Ask::Link);
        assert!(code.said.contains("code") && code.again.is_none());
        assert!(refused(404, Ask::Start).said.contains("older"));
        assert_eq!(refused(403, Ask::Start).again, Some(Ask::OwnServer));
        assert_eq!(refused(429, Ask::Link).again, Some(Ask::Link));
        assert!(!refused(400, Ask::Invite).said.contains("credential"));
        let saved = Error::Offline("timed out".into()).to_string();
        assert_eq!(plain_failure(&saved), "The sync service cannot be reached.");
        assert!(plain_failure(&Error::Revoked.to_string()).contains("turn it off"));
    }
}
