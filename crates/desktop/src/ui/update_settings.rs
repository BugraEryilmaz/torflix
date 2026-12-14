//! Settings › Updates: the running version, how new ones arrive, and what
//! the updater is doing.

use gpui::{Context, Role, SharedString, div, prelude::*};
use torflix_core::UpdateMode;
use torflix_update::now_ms;

use crate::ui::home::{Shell, button_style};
use crate::ui::settings::{chip, choices, note, section, setting};
use crate::updates::{Status, VERSION};

/// Release notes are shown as text, cut to this many characters.
const NOTES_MAX: usize = 2000;

const MODES: &[(UpdateMode, &str)] = &[
    (UpdateMode::Automatic, "Download automatically"),
    (UpdateMode::Notify, "Ask before downloading"),
    (UpdateMode::Manual, "Only when I check"),
];

fn ago(ms: i64) -> String {
    let minutes = (now_ms() - ms).max(0) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=2879 => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}

/// The status in one sentence.
pub(crate) fn describe(status: &Status) -> String {
    match status {
        Status::Unavailable(why) => why.clone(),
        Status::Idle {
            checked_ms: Some(at),
        } => format!("Up to date. Last checked {}.", ago(*at)),
        Status::Idle { checked_ms: None } => "Not checked yet.".into(),
        Status::Checking => "Checking for a new version…".into(),
        Status::Failed(why) => format!("{why}. Torflix tries again later."),
        Status::Available(available) => format!("Torflix {} is available.", available.version),
        Status::Downloading {
            version,
            done,
            total,
        } => format!(
            "Downloading Torflix {version}: {}%.",
            done * 100 / (*total).max(1)
        ),
        Status::Ready(staged) => format!(
            "Torflix {} is downloaded and checked. It installs when you quit Torflix.",
            staged.version
        ),
    }
}

impl Shell {
    pub(crate) fn updates_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mode = self.device.updates;
        let available = self.updater.is_some();
        let mut modes = choices();
        for (choice, text) in MODES {
            let choice = *choice;
            modes = modes.child(
                chip(
                    format!("update-mode-{choice:?}").to_lowercase(),
                    (*text).into(),
                    Role::RadioButton,
                    mode == choice,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_device(|d| d.updates = choice, w, cx);
                    if let Some(updater) = &this.updater {
                        updater.set_mode(choice);
                    }
                })),
            );
        }
        let status = SharedString::from(describe(&self.update));
        let busy = matches!(self.update, Status::Checking | Status::Downloading { .. });
        let mut actions = div().flex().flex_wrap().items_center().gap_2();
        if available && !busy && !matches!(self.update, Status::Ready(_)) {
            actions = actions.child(
                button_style(false)
                    .id("update-check")
                    .role(Role::Button)
                    .aria_label("Check now")
                    .child("Check now")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(updater) = &this.updater {
                            updater.check();
                        }
                        cx.notify();
                    })),
            );
        }
        if let Status::Available(found) = &self.update {
            actions = actions.child(
                button_style(true)
                    .id("update-download")
                    .role(Role::Button)
                    .aria_label(format!("Download {}", found.version))
                    .child(format!("Download {}", found.version))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(updater) = &this.updater {
                            updater.download();
                        }
                        cx.notify();
                    })),
            );
        }
        if matches!(self.update, Status::Ready(_)) {
            actions = actions.child(
                button_style(true)
                    .id("update-restart")
                    .role(Role::Button)
                    .aria_label("Restart to update")
                    .child("Restart to update")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.restart_after_quit = true;
                        this.quit(cx);
                    })),
            );
        }
        let notes = match &self.update {
            Status::Available(found) => Some(found.notes.clone()),
            Status::Ready(staged) => Some(staged.notes.clone()),
            _ => None,
        }
        .filter(|n| !n.trim().is_empty())
        .map(|n| n.chars().take(NOTES_MAX).collect::<String>());
        let mut section = section("Updates")
            .child(setting(
                "Version",
                note("update-version", format!("Torflix {VERSION}")),
            ))
            .child(setting("New versions", modes))
            .child(setting(
                "Status",
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("update-status")
                            .role(Role::Status)
                            .aria_label(status.clone())
                            .text_sm()
                            .child(status),
                    )
                    .child(actions),
            ));
        if let Some(notes) = notes {
            section = section.child(setting("What changed", note("update-notes", notes)));
        }
        section.child(note(
            "updates-note",
            "Torflix looks for new versions on GitHub once a day, and only installs one signed \
             with its release key. Downloads give way to playback. A new version installs when \
             you quit Torflix, never while it runs or hides in the tray. The previous version \
             is kept until the new one has started, and is put back if it fails to.",
        ))
    }
}
