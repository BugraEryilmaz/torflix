//! Settings: the active profile's playback defaults, this device's limits,
//! provider keys and where data lives. Every change is validated and saved
//! at once. A refused save restores the previous value.

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, Role, ScrollHandle,
    SharedString, Toggled, Window, div, prelude::*, px, rgb,
};
use torflix_core::settings::{LANGUAGES, SUBTITLE_LIFT_MAX, SUBTITLE_LIFT_STEP};
use torflix_core::{DeviceSettings, Framing, ProfileSettings, SubtitleMode};

use crate::platform::credentials::{Credentials, Storage};
use crate::ui::card::{ACCENT, MUTED, SURFACE};
use crate::ui::field::{Field, Outcome};
use crate::ui::home::{Page, Shell, button_style};
use crate::ui::source_settings::SourceFields;

/// The credential name of the TMDB API read access token.
pub const TMDB: &str = "tmdb";

const CACHE_SIZES: &[u64] = &[512, 1024, 2048, 4096, 8192, 16384];
/// Mbit/s. Zero is unlimited.
const RATES: &[u32] = &[0, 5, 10, 25, 50, 100];
/// MiB of free space kept on the cache's volume.
const FLOORS: &[u64] = &[1024, 2048, 5120, 10240, 20480];

pub struct SettingsPage {
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    pub tmdb: Field,
    pub tmdb_saved: bool,
    pub key_status: SharedString,
    pub sources: SourceFields,
}

impl SettingsPage {
    pub fn new(credentials: &Credentials, cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            tmdb: Field::new(cx.focus_handle(), 1024, true),
            tmdb_saved: credentials.get(TMDB).is_some(),
            key_status: SharedString::default(),
            sources: SourceFields::new(cx),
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
        .text_color(rgb(MUTED))
        .child(text)
}

pub(crate) fn section(title: &'static str) -> gpui::Stateful<gpui::Div> {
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
                .id("heading")
                .role(Role::Heading)
                .aria_level(2)
                .aria_label(title)
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
}

/// A named row. Screen readers announce the name with its choices.
pub(crate) fn setting(name: &'static str, control: impl IntoElement) -> gpui::Stateful<gpui::Div> {
    div()
        .id(name)
        .role(Role::Group)
        .aria_label(name)
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(div().w(px(190.)).flex_none().child(name))
        .child(control)
}

pub(crate) fn choices() -> gpui::Div {
    div().flex().flex_wrap().gap_2()
}

/// A radio or check button. `id` must be unique on the page.
pub(crate) fn chip(id: String, text: String, role: Role, on: bool) -> gpui::Stateful<gpui::Div> {
    button_style(on)
        .id(SharedString::from(id))
        .role(role)
        .aria_label(SharedString::from(text.clone()))
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .hover(|s| s.border_color(rgb(ACCENT)))
        .text_sm()
        .child(if role == Role::CheckBox {
            format!("{} {text}", if on { "✓" } else { "○" })
        } else {
            text
        })
}

pub(crate) fn size(mib: u64) -> String {
    if mib >= 1024 {
        format!("{} GiB", mib / 1024)
    } else {
        format!("{mib} MiB")
    }
}

impl Shell {
    pub fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_none() {
            return;
        }
        self.page = Page::Settings;
        self.reload_sources();
        self.settings_page.focus.focus(window, cx);
        cx.notify();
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
        let reply = self
            .store
            .run(move |r| r.save_profile_settings(profile, &next));
        cx.spawn_in(window, async move |this, cx| {
            if let Err(e) = reply.await {
                let _ = this.update(cx, |shell, cx| {
                    if shell.profile.as_ref().map(|p| p.id) == Some(profile) {
                        shell.settings = previous;
                    }
                    shell.report(format!("Cannot save settings: {e:#}"), cx);
                });
            }
        })
        .detach();
        cx.notify();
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
        // Withdrawing the allowance ends public transfers now, not at the
        // next title. Named peers never needed it.
        let torrent_playing = self.session.as_ref().is_some_and(|s| s.space.is_some());
        if previous.torrents_allowed
            && !next.torrents_allowed
            && self.config.peers.is_empty()
            && torrent_playing
        {
            self.send(torflix_player::Action::Quit);
            self.notice = "Stopped playback: torrent transfers are no longer allowed".into();
        }
        if previous.torrents_allowed && !next.torrents_allowed && self.config.peers.is_empty() {
            self.stop_resolving("Stopped: torrent transfers are no longer allowed");
            self.discover.cancel_adding();
        }
        let reply = self.store.run(move |r| r.save_device_settings(&next));
        cx.spawn_in(window, async move |this, cx| {
            if let Err(e) = reply.await {
                let _ = this.update(cx, |shell, cx| {
                    shell.device = previous;
                    shell.report(format!("Cannot save settings: {e:#}"), cx);
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn save_key(&mut self, cx: &mut Context<Self>) {
        let key = self.settings_page.tmdb.text.trim().to_owned();
        if key.is_empty() {
            self.settings_page.key_status = "Paste a key first".into();
            cx.notify();
            return;
        }
        self.settings_page.key_status = match self.credentials.set(TMDB, &key) {
            Storage::Os => "Saved in the system credential store".into(),
            Storage::Session { reason } => {
                format!("Kept until Torflix quits. The credential store refused it: {reason}")
                    .into()
            }
        };
        self.settings_page.tmdb.text.clear();
        self.settings_page.tmdb_saved = true;
        cx.notify();
    }

    fn remove_key(&mut self, cx: &mut Context<Self>) {
        self.settings_page.key_status = match self.credentials.delete(TMDB) {
            Ok(()) => "Removed".into(),
            Err(e) => format!("Cannot remove the key: {e}").into(),
        };
        self.settings_page.tmdb_saved = self.credentials.get(TMDB).is_some();
        cx.notify();
    }

    fn settings_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event.keystroke.key.as_str(), "escape" | "backspace" | "h") {
            self.show_home(window, cx);
        }
    }

    fn key_field(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        match self.settings_page.tmdb.key(event, cx) {
            Outcome::Submit => self.save_key(cx),
            Outcome::Cancel => {
                self.settings_page.tmdb.text.clear();
                self.settings_page.focus.focus(window, cx);
            }
            Outcome::Changed => self.settings_page.key_status = SharedString::default(),
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    fn playback_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = self.settings.clone();
        let radio = |id: String, text: String, on: bool| chip(id, text, Role::RadioButton, on);
        let mut spoken =
            choices().child(
                radio(
                    "audio-original".into(),
                    "Original".into(),
                    s.audio_language.is_none(),
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    this.change_profile(|s| s.audio_language = None, w, cx)
                })),
            );
        let mut understood = choices();
        let mut subtitle_language = choices();
        for (code, _, name) in LANGUAGES {
            spoken = spoken.child(
                radio(
                    format!("audio-{code}"),
                    (*name).into(),
                    s.audio_language.as_deref() == Some(code),
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(|s| s.audio_language = Some((*code).into()), w, cx)
                })),
            );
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
            subtitle_language = subtitle_language.child(
                radio(
                    format!("subtitle-{code}"),
                    (*name).into(),
                    s.subtitle_language == *code,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.change_profile(|s| s.subtitle_language = (*code).into(), w, cx)
                })),
            );
        }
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
                .hover(|s| s.border_color(rgb(ACCENT)))
                .child(text)
        };
        let lift = choices()
            .items_center()
            .child(
                step("lift-down", "−", "Lower subtitles").on_click(cx.listener(
                    |this, _, w, cx| {
                        this.change_profile(
                            |s| {
                                s.subtitle_lift = s.subtitle_lift.saturating_sub(SUBTITLE_LIFT_STEP)
                            },
                            w,
                            cx,
                        )
                    },
                )),
            )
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
            .child(
                step("lift-up", "+", "Raise subtitles").on_click(cx.listener(|this, _, w, cx| {
                    this.change_profile(
                        |s| {
                            s.subtitle_lift =
                                (s.subtitle_lift + SUBTITLE_LIFT_STEP).min(SUBTITLE_LIFT_MAX)
                        },
                        w,
                        cx,
                    )
                })),
            );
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
        let name = self
            .profile
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_default();
        section("Playback")
            .child(note(
                "playback-note",
                format!(
                    "For {name}. Other profiles keep their own. Changes apply from the next title you play."
                ),
            ))
            .child(setting("Spoken language", spoken))
            .child(setting("Languages I understand", understood))
            .child(setting("Subtitles", mode))
            .child(setting("Subtitle language", subtitle_language))
            .child(setting("Subtitle position", lift))
            .child(setting("Framing", framing))
            .child(setting("Volume", volume))
    }

    fn device_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
        if !CACHE_SIZES.contains(&d.cache_limit_mib) {
            cache = cache.child(label(size(d.cache_limit_mib)));
        }
        let tray = chip(
            "close-to-tray".into(),
            "Hide to the tray".into(),
            Role::CheckBox,
            d.close_to_tray,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_device(|d| d.close_to_tray = !d.close_to_tray, w, cx)
        }));
        let hwdec = chip(
            "hardware-decoding".into(),
            "Use the GPU when supported".into(),
            Role::CheckBox,
            d.hardware_decoding,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_device(|d| d.hardware_decoding = !d.hardware_decoding, w, cx)
        }));
        section("This device")
            .child(note(
                "device-note",
                "Shared by every profile on this computer.",
            ))
            .child(setting("Media cache", cache))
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
            .child(setting("Hardware decoding", hwdec))
    }

    fn torrents_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
        if !RATES.contains(&d.download_limit_mbps) {
            download = download.child(label(rate(d.download_limit_mbps)));
        }
        if !RATES.contains(&d.upload_limit_mbps) {
            upload = upload.child(label(rate(d.upload_limit_mbps)));
        }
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
        let allow = chip(
            "torrents-allowed".into(),
            "Allow torrent transfers".into(),
            Role::CheckBox,
            d.torrents_allowed,
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.change_device(|d| d.torrents_allowed = !d.torrents_allowed, w, cx)
        }));
        section("Torrents")
            .child(note(
                "torrents-note",
                "Torrent playback connects to other people's computers. They and the trackers see \
                 this computer's IP address and what it plays, and it uploads the pieces it has \
                 while a title plays. Nothing connects until you allow it, and transfers stop \
                 when playback stops and when Torflix quits.",
            ))
            .child(setting("Peers", allow))
            .child(setting("Download limit", download))
            .child(setting("Upload limit", upload))
            .child(setting("Keep free on the cache drive", floor))
            .child(note(
                "floor-note",
                "Torrent playback will not start, and stops, saving its position, when the cache \
                 drive has less free space than this.",
            ))
    }

    fn keys_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let page = &self.settings_page;
        let storage = match self.credentials.storage() {
            Storage::Os => "Keys are kept in the system credential store.".to_owned(),
            Storage::Session { reason } => format!(
                "The system credential store is unavailable ({reason}). Keys are kept until Torflix quits."
            ),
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
        section("Provider keys")
            .child(note("storage-note", storage))
            .child(setting(
                "TMDB token",
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(field)
                    .child(
                        button_style(true)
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
            ))
            .child(
                div()
                    .id("key-status")
                    .role(Role::Status)
                    .aria_label(page.key_status.clone())
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if page.key_status.is_empty() {
                        if page.tmdb_saved {
                            SharedString::from(
                                "A token is saved. Discover (D on Home) searches the catalog.",
                            )
                        } else {
                            SharedString::from(
                                "Not set. Discover needs it to search movies and series.",
                            )
                        }
                    } else {
                        page.key_status.clone()
                    }),
            )
    }

    fn storage_section(&self) -> impl IntoElement + use<> {
        let row = |name: &'static str, path: &std::path::Path| {
            setting(name, div().text_sm().child(path.display().to_string()))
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
        let playback = self.playback_section(cx);
        let device = self.device_section(cx);
        let torrents = self.torrents_section(cx);
        let quality = self.quality_section(cx);
        let providers = self.providers_section(window, cx);
        let keys = self.keys_section(window, cx);
        let storage = self.storage_section();
        div()
            .id("settings")
            .key_context("Settings")
            .role(Role::Main)
            .aria_label("Settings")
            .track_focus(&self.settings_page.focus)
            .on_key_down(cx.listener(Self::settings_key))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .px_6()
                    .py_4()
                    .border_b_1()
                    .border_color(rgb(SURFACE))
                    .child(
                        button_style(false)
                            .id("settings-back")
                            .role(Role::Button)
                            .aria_label("Back to Home")
                            .aria_keyshortcuts("Escape")
                            .on_click(cx.listener(|this, _, w, cx| this.show_home(w, cx)))
                            .child("‹ Home"),
                    )
                    .child(
                        div()
                            .id("settings-heading")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label("Settings")
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Settings"),
                    )
                    .child(
                        div()
                            .id("settings-notice")
                            .role(Role::Status)
                            .aria_label(self.notice.clone())
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(0xff956b))
                            .child(self.notice.clone()),
                    ),
            )
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_page.scroll)
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .child(playback)
                    .child(device)
                    .child(quality)
                    .child(torrents)
                    .child(providers)
                    .child(keys)
                    .child(storage),
            )
            .into_any_element()
    }
}
