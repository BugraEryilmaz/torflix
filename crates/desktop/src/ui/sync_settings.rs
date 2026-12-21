//! Settings › Watch sync: link the active profile to a sync space, review
//! the first merge, settle conflicts, and see the link's status. A linked
//! device can invite another, list and remove devices, unlink, or delete
//! the space.
//!
//! Requests run on their own threads. An answer that arrives after the
//! viewer switched profiles is dropped.

use std::collections::HashSet;

use gpui::{Context, KeyDownEvent, Role, SharedString, Window, div, prelude::*, px, rgb};
use torflix_core::ProfileId;
use torflix_store::{Conflict, Preview, SyncLink, now_ms};
use torflix_sync_client::{Client, Error};
use torflix_sync_protocol::{Device, MAX_NAME, Record};

use crate::platform::credentials::Storage;
use crate::sync::{Command, credential_name};
use crate::ui::card::MUTED;
use crate::ui::field::{Field, Outcome};
use crate::ui::home::Shell;
use crate::ui::settings::{choices, label, note, section, setting};
use crate::ui::style::tab_button_style as button_style;

/// The service Torflix's own builds offer by default.
pub const DEFAULT_SERVER: &str = "https://torflix.thiscord.com.tr";

pub struct SyncPanel {
    pub server: Field,
    pub invitation: Field,
    pub name: Field,
    pub status: SharedString,
    pub link: Option<SyncLink>,
    /// What finishing the first merge would do, while reviewing.
    pub preview: Option<Preview>,
    /// Works where the viewer keeps this device's side.
    pub keep_local: HashSet<String>,
    pub conflicts: Vec<Conflict>,
    /// An invitation for another device: what the page shows, and the
    /// code itself, which stays out of the accessibility tree; Copy code
    /// hands it over.
    pub invitation_code: Option<SharedString>,
    pub(crate) invitation_value: Option<String>,
    pub devices: Option<Vec<Device>>,
    /// Delete was pressed once.
    pub confirm_delete: bool,
    pub busy: bool,
    /// Bumped when the profile changes, so late answers are dropped.
    generation: u64,
}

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
            status: SharedString::default(),
            link: None,
            preview: None,
            keep_local: HashSet::new(),
            conflicts: Vec::new(),
            invitation_code: None,
            invitation_value: None,
            devices: None,
            confirm_delete: false,
            busy: false,
            generation: 0,
        }
    }

    /// Forget what was shown for the previous profile.
    pub fn reset(&mut self) {
        self.generation += 1;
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
        self.invitation.text.clear();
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
    match link.pending {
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
        parts.push(format!("{error}{retry}"));
    }
    parts.join(" ")
}

impl Shell {
    fn active_profile(&self) -> Option<ProfileId> {
        self.profile.as_ref().map(|p| p.id)
    }

    pub(crate) fn sync_command(&self, command: Command) {
        if let Some(syncer) = &self.syncer {
            syncer.send(command);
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
            Ok((link, conflicts, preview))
        });
        cx.spawn_in(window, async move |this, cx| {
            let loaded = reply.await;
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.settings_page.sync;
                if panel.generation != generation {
                    return;
                }
                match loaded {
                    Ok((link, conflicts, preview)) => {
                        if panel.preview.is_none() {
                            // Each work starts on the space's side.
                            panel.keep_local.clear();
                        }
                        panel.link = link;
                        panel.conflicts = conflicts;
                        panel.preview = preview;
                    }
                    Err(e) => panel.status = format!("Cannot read sync status: {e:#}").into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The active profile's client, with its credential.
    fn sync_client(&self) -> Result<Client, String> {
        let link = self
            .settings_page
            .sync
            .link
            .as_ref()
            .ok_or("This profile is not linked")?;
        let credential = self
            .credentials
            .get(&credential_name(&link.space, link.device))
            .ok_or("This device's sync credential is missing. Unlink and link again.")?;
        Client::new(&link.server, Some(credential)).map_err(|e| e.to_string())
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

    pub(crate) fn link_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        let panel = &mut self.settings_page.sync;
        let server = panel.server.text.trim().to_owned();
        let invitation = panel.invitation.text.trim().to_owned();
        let name = panel.name.text.trim().to_owned();
        if invitation.is_empty() || name.is_empty() {
            panel.status = "Enter the invitation code and a name for this device".into();
            cx.notify();
            return;
        }
        let client = match Client::new(&server, None) {
            Ok(client) => client,
            Err(e) => {
                panel.status = e.to_string().into();
                cx.notify();
                return;
            }
        };
        let store = self.store.clone();
        self.sync_request(
            "Linking…",
            true,
            move || {
                let paired = client.pair(&invitation, &name)?;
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
                            shell.settings_page.sync.status = e.to_string().into();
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
                shell.sync_command(Command::Now(profile));
                if !active {
                    return;
                }
                shell.settings_page.sync.invitation.text.clear();
                shell.settings_page.sync.status = match storage {
                    Storage::Os => "Linked. Reading the space…".into(),
                    Storage::Session { reason } => format!(
                        "Linked until Torflix quits: the credential store refused the credential ({reason})."
                    )
                    .into(),
                };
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
                    shell.settings_page.sync.status = "Linked. Syncing…".into();
                    shell.sync_command(Command::Now(profile));
                    shell.reload_sync(window, cx);
                    shell.refresh(None, window, cx);
                }
                Err(e) => shell.report(format!("Cannot finish linking: {e:#}"), cx),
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
                    shell.sync_command(Command::Now(profile));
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
                        shell.sync_command(Command::Now(profile));
                    }
                    shell.reload_sync(window, cx);
                }
                Err(e) => shell.report(format!("Cannot change sync: {e:#}"), cx),
            });
        })
        .detach();
    }

    pub(crate) fn sync_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        self.settings_page.sync.status = "Syncing…".into();
        self.sync_command(Command::Now(profile));
        self.reload_sync(window, cx);
    }

    pub(crate) fn invite_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = match self.sync_client() {
            Ok(client) => client,
            Err(e) => return self.report(e, cx),
        };
        self.sync_request(
            "Asking for an invitation…",
            false,
            move || client.invite(),
            |shell, invitation, _, _| match invitation {
                Ok(invitation) => {
                    let minutes = ((invitation.expires_ms - now_ms()) / 60_000).max(1);
                    shell.settings_page.sync.invitation_code = Some(
                        format!(
                            "Invitation {}: enter it on the other device within {minutes} min. It works once.",
                            invitation.code
                        )
                        .into(),
                    );
                    shell.settings_page.sync.invitation_value = Some(invitation.code.clone());
                }
                Err(e) => shell.settings_page.sync.status = e.to_string().into(),
            },
            window,
            cx,
        );
    }

    pub(crate) fn list_sync_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = match self.sync_client() {
            Ok(client) => client,
            Err(e) => return self.report(e, cx),
        };
        self.sync_request(
            "Listing devices…",
            false,
            move || client.devices(),
            |shell, devices, _, _| match devices {
                Ok(devices) => shell.settings_page.sync.devices = Some(devices),
                Err(e) => shell.settings_page.sync.status = e.to_string().into(),
            },
            window,
            cx,
        );
    }

    fn revoke_sync_device(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let client = match self.sync_client() {
            Ok(client) => client,
            Err(e) => return self.report(e, cx),
        };
        self.sync_request(
            "Removing the device…",
            false,
            move || client.revoke(id).and_then(|()| client.devices()),
            |shell, devices, _, _| match devices {
                Ok(devices) => {
                    shell.settings_page.sync.devices = Some(devices);
                    shell.settings_page.sync.status =
                        "Removed. It can no longer read or change this space.".into();
                }
                Err(e) => shell.settings_page.sync.status = e.to_string().into(),
            },
            window,
            cx,
        );
    }

    /// Unlink here, after removing this device from the space if possible.
    pub(crate) fn unlink_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.settings_page.sync.link.clone() else {
            return;
        };
        let client = self.sync_client();
        let name = self.settings_page.sync.name.text.clone();
        self.sync_request(
            "Unlinking…",
            true,
            move || match client {
                Ok(client) => client.revoke(link.device),
                Err(e) => Err(Error::Local(e)),
            },
            move |shell, revoked, window, cx| {
                let note = match revoked {
                    Ok(()) | Err(Error::Revoked) => "Unlinked. Your history here is kept.".into(),
                    Err(e) => format!(
                        "Unlinked here, and your history is kept. The space could not be told ({e}), \
                         so remove “{name}” from another linked device's list."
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
            Err(e) => return self.report(e, cx),
        };
        let space = link.space.clone();
        self.sync_request(
            "Deleting the space…",
            true,
            move || client.delete_space(&space),
            move |shell, deleted, window, cx| match deleted {
                Ok(()) => shell.forget_sync_link(
                    &link,
                    "The space and its devices' access are deleted. Your history here is kept."
                        .into(),
                    window,
                    cx,
                ),
                Err(e) => {
                    if shell.active_profile() == Some(link.profile) {
                        shell.settings_page.sync.status = e.to_string().into();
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
                        shell.report(format!("Cannot unlink: {e:#}"), cx);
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
                    Err(e) => shell.report(format!("Cannot unlink: {e:#}"), cx),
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
                SyncField::Server => self.settings_page.sync.invitation.focus.focus(window, cx),
                SyncField::Invitation => self.settings_page.sync.name.focus.focus(window, cx),
                SyncField::Name => self.link_sync(window, cx),
            },
            Outcome::Cancel => self.settings_page.focus.focus(window, cx),
            Outcome::Changed => self.settings_page.sync.status = SharedString::default(),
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
        let status = div()
            .id("sync-status")
            .debug_selector(|| "sync-status".into())
            .role(Role::Status)
            .aria_label(panel.status.clone())
            .text_sm()
            .text_color(rgb(MUTED))
            .child(match panel.busy && !panel.status.is_empty() {
                true => crate::ui::motion::waiting("sync-ring", panel.status.clone(), 0xffffff),
                false => div().child(panel.status.clone()),
            });
        let mut part = section("Watch sync");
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
            return part
                .child(note(
                    "sync-note",
                    "Optional. Continue on another computer where you left off. A sync space \
                     shares, for each movie and episode with a TMDB match, its position, length, \
                     watched state and when it changed. Files, sources, searches, follows, settings \
                     and keys stay here. The space's operator can see what this profile watches.",
                ))
                .child(setting(
                    "Server",
                    field(SyncField::Server, "sync-server", "Sync server address", DEFAULT_SERVER),
                ))
                .child(setting(
                    "Invitation",
                    field(
                        SyncField::Invitation,
                        "sync-invitation",
                        "Invitation code",
                        "XXXX-XXXX-XXXX",
                    ),
                ))
                .child(setting(
                    "This device's name",
                    field(SyncField::Name, "sync-name", "This device's name", "Laptop"),
                ))
                .child(choices().child(
                    button("sync-link", "Link this profile", "Link this profile to the sync space", true)
                        .on_click(cx.listener(|this, _, w, cx| this.link_sync(w, cx))),
                ))
                .child(status);
        };

        if link.reviewing {
            part = part.child(note(
                "sync-review-note",
                "Nothing is uploaded until you finish linking. Titles on only one side are added \
                 to the other. For titles both sides have differently, choose which to keep.",
            ));
            match &panel.preview {
                None => part = part.child(label("Reading the space…")),
                Some(preview) => {
                    let text = SharedString::from(format!(
                        "{} from this device will be shared. {} from the space will be added here. {} differ.",
                        preview.upload,
                        preview.download,
                        preview.conflicts.len()
                    ));
                    part = part.child(
                        div()
                            .id("sync-preview")
                            .role(Role::Status)
                            .aria_label(text.clone())
                            .child(text),
                    );
                    for (i, conflict) in preview.conflicts.iter().enumerate() {
                        let keep = panel.keep_local.contains(&conflict.key);
                        let title = conflict
                            .title
                            .clone()
                            .unwrap_or_else(|| conflict.key.clone());
                        let (here, there) = (conflict.key.clone(), conflict.key.clone());
                        let choice = |id: String, text: String, on: bool| {
                            crate::ui::settings::chip(id, text, Role::RadioButton, on)
                        };
                        part = part.child(setting_row(
                            i,
                            &title,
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
                                        format!("The space: {}", describe_remote(&conflict.remote)),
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
                                button("sync-finish", "Finish linking", "Finish linking", true)
                                    .on_click(
                                        cx.listener(|this, _, w, cx| {
                                            this.finish_sync_review(w, cx)
                                        }),
                                    ),
                            )
                            .child(
                                button("sync-cancel", "Cancel", "Cancel linking", false).on_click(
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
        for (i, conflict) in panel.conflicts.iter().enumerate() {
            let title = conflict
                .title
                .clone()
                .unwrap_or_else(|| conflict.key.clone());
            let (here, there) = (conflict.key.clone(), conflict.key.clone());
            part = part.child(setting_row(
                i,
                &title,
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
                .child(
                    button("sync-now", "Sync now", "Sync now", true)
                        .on_click(cx.listener(|this, _, w, cx| this.sync_now(w, cx))),
                )
                .child(
                    crate::ui::settings::chip(
                        "sync-enabled".into(),
                        "Sync this profile".into(),
                        Role::CheckBox,
                        enabled,
                    )
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.set_sync_enabled(!enabled, w, cx)),
                    ),
                )
                .child(
                    button(
                        "sync-invite",
                        "Invite a device",
                        "Invite another device",
                        false,
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.invite_device(w, cx))),
                )
                .child(
                    button(
                        "sync-devices",
                        "Devices",
                        "List this space's devices",
                        false,
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.list_sync_devices(w, cx))),
                )
                .child(
                    button("sync-unlink", "Unlink", "Unlink this profile", false)
                        .on_click(cx.listener(|this, _, w, cx| this.unlink_sync(w, cx))),
                )
                .child(
                    button(
                        "sync-delete",
                        if panel.confirm_delete {
                            "Confirm: delete the space"
                        } else {
                            "Delete space"
                        },
                        if panel.confirm_delete {
                            "Confirm deleting the space for every device"
                        } else {
                            "Delete the space"
                        },
                        false,
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.delete_sync_space(w, cx))),
                ),
        );
        if panel.confirm_delete {
            part = part.child(note(
                "sync-delete-note",
                "Deleting removes every record in the space and every device's access. Each \
                 device keeps its own history. Press it again to confirm.",
            ));
        }
        if let Some(code) = &panel.invitation_code {
            part = part.child(
                div()
                    .id("sync-invitation-code")
                    .debug_selector(|| "sync-invitation-code".into())
                    .role(Role::Status)
                    // The code itself is shown, never said: Copy code hands
                    // it to the other device's screen reader user.
                    .aria_label(
                        "An invitation is ready: it is shown on screen and works once. Copy \
                         code puts it on the clipboard.",
                    )
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(code.clone())
                    .child(
                        button_style(false)
                            .id("sync-copy-code")
                            .debug_selector(|| "sync-copy-code".into())
                            .role(Role::Button)
                            .aria_label("Copy the invitation code")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(code) = &this.settings_page.sync.invitation_value {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        code.clone(),
                                    ));
                                    this.settings_page.sync.status =
                                        "Invitation code copied".into();
                                    cx.notify();
                                }
                            }))
                            .child("Copy code"),
                    ),
            );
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
        part.child(status)
    }
}

/// A conflict's row: the title, then its choices.
fn setting_row(i: usize, title: &str, control: impl IntoElement) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("sync-item-{i}")))
        .role(Role::Group)
        .aria_label(SharedString::from(title.to_owned()))
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(div().min_w(px(190.)).child(title.to_owned()))
        .child(control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_read_naturally() {
        assert_eq!(position(37 * 60_000), "37 min");
        assert_eq!(position(65 * 60_000), "1 h 05 min");
        assert_eq!(describe((0, true)), "watched");
        assert_eq!(describe((12 * 60_000, false)), "at 12 min");
    }
}
