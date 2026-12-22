//! Settings › Updates: the running version, how new ones arrive, and what
//! the updater is doing.

use gpui::{
    App, Context, FontWeight, KeyBinding, Role, SharedString, Window, actions, div, prelude::*, rgb,
};
use torflix_core::UpdateMode;
use torflix_update::now_ms;

use crate::ui::card::{ACCENT, MUTED};
use crate::ui::home::Shell;
use crate::ui::settings::{chip, choices, fact, note, section, setting};
use crate::ui::style::tab_button_style as button_style;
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
        Status::Failed { why, .. } => (*why).to_owned(),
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
            "Torflix {} is downloaded and checked. Restart to install it, or Torflix offers it the next time it starts.",
            staged.version
        ),
    }
}

actions!(
    update_offer,
    [InstallOffer, SkipOffer, NextInOffer, PreviousInOffer]
);

/// The update offer's keys, while it has focus.
pub fn bind_keys(cx: &mut App) {
    let context = Some("UpdateOffer");
    cx.bind_keys([
        KeyBinding::new("enter", InstallOffer, context),
        KeyBinding::new("escape", SkipOffer, context),
        KeyBinding::new("tab", NextInOffer, context),
        KeyBinding::new("shift-tab", PreviousInOffer, context),
    ]);
}

impl Shell {
    fn install_offer(&mut self, cx: &mut Context<Self>) {
        self.restart_after_quit = true;
        self.quit(cx);
    }

    /// Which part of the offer has the keys: itself, or one of its buttons.
    fn offer_part(&self, window: &Window) -> Option<usize> {
        let [install, skip] = &self.update_offer_buttons;
        [&self.update_offer_focus, install, skip]
            .iter()
            .position(|part| part.is_focused(window))
    }

    /// Tab goes through the offer's buttons, then on to the shelves; back
    /// from them it leads to the offer, and on to the bar above.
    fn step_offer(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let [install, skip] = &self.update_offer_buttons;
        match (self.offer_part(window), back) {
            (Some(0), false) => install.focus(window, cx),
            (Some(1), false) => skip.focus(window, cx),
            (Some(2), true) => install.focus(window, cx),
            (Some(1), true) => self.update_offer_focus.focus(window, cx),
            (_, false) => self.focus_shelf(window, cx),
            (_, true) => cx.propagate(),
        }
        cx.notify();
    }

    fn skip_offer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.offer_part(window).is_some();
        self.update_offer = None;
        if focused {
            self.focus_shelf(window, cx);
        }
        cx.notify();
    }

    /// Offers the version that was waiting when Torflix started.
    pub(crate) fn update_offer_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let version = self.update_offer.clone()?;
        let line = format!("Torflix {version} is ready to install");
        let focused = self.update_offer_focus.is_focused(window);
        Some(
            div()
                .id("update-offer")
                .key_context("UpdateOffer")
                .track_focus(&self.update_offer_focus)
                .role(Role::Alert)
                .aria_label(SharedString::from(format!(
                    "{line}. Installing restarts Torflix. Enter installs, Escape skips."
                )))
                .on_action(cx.listener(|this, _: &InstallOffer, w, cx| {
                    // A button with the keys takes Enter itself.
                    match this.update_offer_focus.is_focused(w) {
                        true => this.install_offer(cx),
                        false => cx.propagate(),
                    }
                }))
                .on_action(cx.listener(|this, _: &SkipOffer, w, cx| this.skip_offer(w, cx)))
                .on_action(
                    cx.listener(|this, _: &NextInOffer, w, cx| this.step_offer(false, w, cx)),
                )
                .on_action(
                    cx.listener(|this, _: &PreviousInOffer, w, cx| this.step_offer(true, w, cx)),
                )
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .p_4()
                .rounded_lg()
                .bg(rgb(0x1f1d33))
                .border_1()
                .border_color(rgb(if focused { 0xffffff } else { ACCENT }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(line))
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child("Installing restarts Torflix."),
                        ),
                )
                .child(
                    button_style(true)
                        .id("update-offer-install")
                        .track_focus(&self.update_offer_buttons[0])
                        .debug_selector(|| "update-offer-install".into())
                        .role(Role::Button)
                        .aria_label("Install and restart")
                        .child("Install and restart")
                        .on_click(cx.listener(|this, _, _, cx| this.install_offer(cx))),
                )
                .child(
                    button_style(false)
                        .id("update-offer-skip")
                        .track_focus(&self.update_offer_buttons[1])
                        .debug_selector(|| "update-offer-skip".into())
                        .role(Role::Button)
                        .aria_label("Skip this update for now")
                        .child("Skip")
                        .on_click(cx.listener(|this, _, w, cx| this.skip_offer(w, cx))),
                ),
        )
    }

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
        let detail = match &self.update {
            Status::Failed { detail, .. } => Some(SharedString::from(detail.clone())),
            _ => None,
        };
        let unfolded = self.settings_page.update_detail;
        if detail.is_some() {
            actions = actions.child(
                button_style(false)
                    .id("update-details")
                    .debug_selector(|| "update-details".into())
                    .role(Role::Button)
                    .aria_label("What the update said, in detail")
                    .aria_expanded(unfolded)
                    .child(if unfolded { "Hide details" } else { "Details" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_page.update_detail = !this.settings_page.update_detail;
                        cx.notify();
                    })),
            );
        }
        let mut section = section("Updates")
            .child(fact(
                "Version",
                note("update-version", format!("Torflix {VERSION}")),
            ))
            .child(setting("New versions", modes))
            .child(fact(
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
                            .child(if busy {
                                crate::ui::motion::waiting("update-ring", status, 0xffffff)
                            } else {
                                div().child(status)
                            }),
                    )
                    .child(actions)
                    .children(detail.filter(|_| unfolded).map(|detail| {
                        div()
                            .id("update-detail")
                            .debug_selector(|| "update-detail".into())
                            .role(Role::Paragraph)
                            .aria_label(detail.clone())
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(detail)
                    })),
            ));
        if let Some(notes) = notes {
            section = section.child(fact("What changed", note("update-notes", notes)));
        }
        section.child(note(
            "updates-note",
            "Torflix looks for new versions on GitHub once a day, and only installs one signed \
             with its release key. Downloads give way to playback. A new version installs only \
             when you choose Restart to update, or Install and restart when Torflix starts. The previous version \
             is kept until the new one has started, and is put back if it fails to.",
        ))
    }
}
