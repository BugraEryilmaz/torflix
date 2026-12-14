//! The player page: the embedded video, a control bar beneath it and an
//! optional details panel beside it. On Windows nothing GPUI draws can cover
//! the video, so the controls take their own space. In fullscreen the bar
//! hides after a few seconds without input and the video grows into its space.

use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, Context, FontWeight, KeyDownEvent, Role, SharedString, Toggled,
    Window, div, prelude::*, px, relative, rgb,
};
use torflix_core::policy::tracks::SubtitleControl;
use torflix_player::{Action, Edge, TrackKind, shortcut};

use crate::ui::card::{ACCENT, MUTED};
use crate::ui::home::{Shell, button_style};

const BAR_TIMEOUT: Duration = Duration::from_secs(3);

/// The side panel beside the video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Details,
    Audio,
    Subtitles,
    Sources,
}

fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn label(text: &str) -> gpui::Div {
    div().text_color(rgb(MUTED)).child(text.to_owned())
}

impl Shell {
    fn button(
        &self,
        name: &str,
        description: &str,
        action: Action,
        active: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        button_style(active)
            .id(SharedString::from(format!("{action:?}")))
            .debug_selector(move || format!("{action:?}"))
            .role(Role::Button)
            .aria_label(SharedString::from(description.to_owned()))
            .hover(|s| s.bg(rgb(0xd7471a)).text_color(rgb(0xffffff)))
            .on_click(cx.listener(move |this, _, window, cx| this.perform(action, window, cx)))
            .child(name.to_owned())
    }

    /// Fullscreen belongs to the app window. Everything else goes to libmpv.
    pub(crate) fn perform(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Fullscreen => window.toggle_fullscreen(),
            Action::Windowed if window.is_fullscreen() => window.toggle_fullscreen(),
            Action::Windowed => {}
            action => {
                if let (Action::Seek(_), Some(session)) = (action, self.session.as_mut()) {
                    // Samples cannot tell a seek clamped at the end from playback.
                    session.watch.seeked();
                }
                self.send(action)
            }
        }
        self.activity(window, cx);
    }

    pub(crate) fn bar_visible(&self, window: &Window, cx: &App) -> bool {
        let now = cx.background_executor().now();
        !window.is_fullscreen() || self.bar_until.is_some_and(|until| now < until)
    }

    /// Show the bar, and in fullscreen hide it again after a quiet spell.
    pub(crate) fn activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hidden = !self.bar_visible(window, cx);
        self.bar_until = Some(cx.background_executor().now() + BAR_TIMEOUT);
        if hidden {
            cx.notify();
        }
        if self.bar_task.is_some() {
            return;
        }
        self.bar_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let wait = this
                    .update(cx, |shell, cx| {
                        let now = cx.background_executor().now();
                        shell
                            .bar_until
                            .map(|until| until.saturating_duration_since(now))
                    })
                    .ok()
                    .flatten();
                match wait {
                    Some(wait) if !wait.is_zero() => cx.background_executor().timer(wait).await,
                    _ => break,
                }
            }
            let _ = this.update(cx, |shell, cx| {
                shell.bar_task = None;
                cx.notify();
            });
        }));
    }

    fn toggle_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = (self.panel != Some(panel)).then_some(panel);
        if self.panel == Some(Panel::Sources) {
            self.load_sources(window, cx);
        }
        self.activity(window, cx);
        cx.notify();
    }

    /// The viewer's choice replaces the profile's preference for this session.
    /// A subtitle choice, Off included, then stays when the audio changes.
    pub(crate) fn choose_track(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = &mut self.session {
            session.tracks_chosen = true;
            if matches!(action, Action::Subtitles(_)) {
                session.captions.control = SubtitleControl::Manual;
            }
        }
        self.perform(action, window, cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "h" | "backspace" => self.show_home(window, cx),
            "i" => self.toggle_panel(Panel::Details, window, cx),
            "l" => self.toggle_panel(Panel::Audio, window, cx),
            "v" => self.toggle_panel(Panel::Subtitles, window, cx),
            "o" => self.toggle_panel(Panel::Sources, window, cx),
            key => match shortcut(key) {
                Some(action) => self.perform(action, window, cx),
                None => self.activity(window, cx),
            },
        }
    }

    fn bar(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = self.session.as_ref().expect("a session");
        let s = &session.state;
        let title = session.title.clone();
        let progress = match (s.time, s.duration) {
            (Some(time), Some(total)) if total > 0. => (time / total).clamp(0., 1.),
            _ => 0.,
        };
        let fullscreen = window.is_fullscreen();
        let paused = s.paused;
        let position = s.position.clone();
        div()
            .id("bar")
            .role(Role::Toolbar)
            .aria_label("Playback")
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pt_2()
            .pb_3()
            .bg(gpui::rgba(0x100f1cc0))
            .child(
                div()
                    .id("progress")
                    .role(Role::ProgressIndicator)
                    .aria_label("Position")
                    .aria_value(SharedString::from(position.clone()))
                    .aria_numeric_value(progress * 100.)
                    .aria_min_numeric_value(0.)
                    .aria_max_numeric_value(100.)
                    .h(px(4.))
                    .w_full()
                    .rounded_full()
                    .bg(rgb(0x2c2b3d))
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .w(relative(progress as f32))
                            .bg(rgb(ACCENT)),
                    ),
            )
            .child(
                row()
                    .child(
                        button_style(false)
                            .id("back-home")
                            .role(Role::Button)
                            .aria_label("Back to Home")
                            .aria_keyshortcuts("H")
                            .hover(|s| s.bg(rgb(0x3a3950)))
                            .on_click(cx.listener(|this, _, window, cx| this.show_home(window, cx)))
                            .child("‹ Home"),
                    )
                    .child(self.button(
                        if paused { "Play" } else { "Pause" },
                        if paused {
                            "Resume playback"
                        } else {
                            "Pause playback"
                        },
                        Action::Pause,
                        true,
                        cx,
                    ))
                    .child(self.button("−10 s", "Back ten seconds", Action::Seek(-10), false, cx))
                    .child(self.button("+10 s", "Forward ten seconds", Action::Seek(10), false, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(label(&position).flex_none())
                    .children(
                        [
                            (Panel::Sources, "sources", "Other sources", "O", "Sources"),
                            (Panel::Audio, "audio", "Audio tracks", "L", "Audio"),
                            (
                                Panel::Subtitles,
                                "subtitles",
                                "Subtitle tracks",
                                "V",
                                "Subtitles",
                            ),
                            (
                                Panel::Details,
                                "details",
                                "Framing and diagnostics",
                                "I",
                                "Details",
                            ),
                        ]
                        .map(|(panel, id, description, key, text)| {
                            let open = self.panel == Some(panel);
                            button_style(open)
                                .id(id)
                                .role(Role::Button)
                                .aria_label(description)
                                .aria_keyshortcuts(key)
                                .aria_expanded(open)
                                .hover(|s| s.bg(rgb(0x3a3950)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.toggle_panel(panel, window, cx)
                                }))
                                .child(text)
                        }),
                    )
                    .child(if fullscreen {
                        self.button(
                            "Exit fullscreen",
                            "Exit fullscreen",
                            Action::Windowed,
                            false,
                            cx,
                        )
                    } else {
                        self.button("Fullscreen", "Fullscreen", Action::Fullscreen, false, cx)
                    })
                    .child(self.button("Stop", "Stop playback", Action::Quit, false, cx)),
            )
    }

    fn details_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = self.session.as_ref().expect("a session").state.clone();
        let f = s.framing;
        let mut edges = div().flex().flex_col().gap_2();
        for (edge, value) in [Edge::Left, Edge::Top, Edge::Right, Edge::Bottom]
            .into_iter()
            .zip(f.edges)
        {
            edges = edges.child(
                row()
                    .child(
                        div()
                            .w(px(110.))
                            .child(label(&format!("{edge:?}  {value} px"))),
                    )
                    .child(self.button(
                        "−",
                        &format!("Restore {edge:?} edge"),
                        Action::Crop(edge, -4),
                        false,
                        cx,
                    ))
                    .child(self.button(
                        "+",
                        &format!("Crop {edge:?} edge"),
                        Action::Crop(edge, 4),
                        false,
                        cx,
                    )),
            );
        }
        let fit = self.button("Fit", "Fit picture", Action::Fit, !f.fill, cx);
        let fill = self.button("Fill", "Fill window", Action::Fill, f.fill, cx);
        let mut button = |name: &str, description: &str, action| {
            self.button(name, description, action, false, cx)
        };
        let framing = row()
            .child(button(
                "Crop 276 px bars",
                "Crop 276 pixel bars",
                Action::Bars,
            ))
            .child(button("Reset", "Reset framing", Action::Reset));
        let zoom = row()
            .child(label(&format!("Zoom  {:.2}×", f.scale())))
            .child(button("−", "Zoom out", Action::Zoom(-1)))
            .child(button("+", "Zoom in", Action::Zoom(1)));
        let pan = row()
            .child(label("Pan"))
            .child(button("←", "Pan left", Action::Pan(-1, 0)))
            .child(button("↑", "Pan up", Action::Pan(0, -1)))
            .child(button("↓", "Pan down", Action::Pan(0, 1)))
            .child(button("→", "Pan right", Action::Pan(1, 0)));
        let subtitles = row()
            .child(label(&format!("Subtitle lift  {}%", f.subtitle_lift)))
            .child(button("Up", "Raise subtitles", Action::Subtitle(5)))
            .child(button("Down", "Lower subtitles", Action::Subtitle(-5)));
        div()
            .id("details-panel")
            .role(Role::Region)
            .aria_label("Framing and diagnostics")
            .w(px(380.))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x14131f))
            .child(
                row()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Framing"))
                    .child(label("Crop in source pixels")),
            )
            .child(row().child(fit).child(fill))
            .child(framing)
            .child(edges)
            .child(zoom)
            .child(pan)
            .child(subtitles)
            .child(div().h_px().bg(rgb(0x333142)))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Output"))
            .child(s.transfer.clone())
            .child(row().child(label("Source")).child(s.source.clone()))
            .child(row().child(label("Renderer")).child(s.renderer.clone()))
            .child(s.timing.clone())
            .child(s.mapping)
            .child(label(&s.display))
            .child(div().text_color(rgb(0xff956b)).child(s.notice.clone()))
            .child(label(
                "Space pause · ←/→ seek · F fullscreen · Esc leave fullscreen · 1/2 Fit/Fill · \
                 B bars · R reset · =/− zoom · WASD pan · ↑/↓ subtitles · Z/X subtitle delay · L audio · \
                 V subtitle tracks · O sources · I details · H Home · Q stop",
            ))
    }

    fn tracks_panel(
        &mut self,
        kind: TrackKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tracks: Vec<_> = self
            .session
            .as_ref()
            .map(|s| {
                s.state
                    .tracks
                    .iter()
                    .filter(|t| t.kind == kind)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let (title, id) = match kind {
            TrackKind::Audio => ("Audio", "audio-panel"),
            TrackKind::Subtitle => ("Subtitles", "subtitles-panel"),
        };
        let option = |id: String, text: String, on: bool| {
            button_style(on)
                .id(SharedString::from(id))
                .role(Role::RadioButton)
                .aria_label(SharedString::from(text.clone()))
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .hover(|s| s.bg(rgb(0xd7471a)).text_color(rgb(0xffffff)))
                .child(text)
        };
        let mut list = div()
            .id(SharedString::from(format!("{id}-list")))
            .role(Role::RadioGroup)
            .aria_label(title)
            .flex()
            .flex_col()
            .gap_2();
        if kind == TrackKind::Subtitle {
            let off = !tracks.iter().any(|t| t.selected);
            list = list.child(option("subtitle-off".into(), "Off".into(), off).on_click(
                cx.listener(|this, _, window, cx| {
                    this.choose_track(Action::Subtitles(0), window, cx)
                }),
            ));
        }
        for track in &tracks {
            let action = match kind {
                TrackKind::Audio => Action::Audio(track.id as i32),
                TrackKind::Subtitle => Action::Subtitles(track.id as i32),
            };
            list = list.child(
                option(format!("{id}-{}", track.id), track.label(), track.selected).on_click(
                    cx.listener(move |this, _, window, cx| this.choose_track(action, window, cx)),
                ),
            );
        }
        if tracks.is_empty() {
            list = list.child(label(match kind {
                TrackKind::Audio => "No audio tracks reported yet",
                TrackKind::Subtitle => "No subtitle tracks in this file",
            }));
        }
        let series = self.series_section(kind, cx);
        let more = (kind == TrackKind::Subtitle).then(|| self.captions_section(cx));
        div()
            .id(id)
            .role(Role::Region)
            .aria_label(title)
            .w(px(320.))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x14131f))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(list)
            .children(series)
            .children(more)
    }

    pub fn player(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(session) = &self.session else {
            return div().into_any_element();
        };
        let title = session.title.clone();
        let video = match &self.video {
            Ok(host) => host.element(),
            Err(error) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0xff956b))
                .child(error.clone())
                .into_any_element(),
        };
        let bar = self.bar_visible(window, cx).then(|| self.bar(window, cx));
        let details = match self.panel {
            Some(Panel::Details) => Some(self.details_panel(cx).into_any_element()),
            Some(Panel::Audio) => Some(self.tracks_panel(TrackKind::Audio, cx).into_any_element()),
            Some(Panel::Sources) => Some(self.sources_panel(cx).into_any_element()),
            Some(Panel::Subtitles) => Some(
                self.tracks_panel(TrackKind::Subtitle, cx)
                    .into_any_element(),
            ),
            None => None,
        };
        div()
            .id("player")
            .key_context("Player")
            .role(Role::Region)
            .aria_label(SharedString::from(format!("Playing {title}")))
            .track_focus(&self.player_focus)
            .size_full()
            .relative()
            .text_sm()
            .on_key_down(
                cx.listener(|this, event: &KeyDownEvent, window, cx| this.key(event, window, cx)),
            )
            .on_mouse_move(cx.listener(|this, _, window, cx| this.activity(window, cx)))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .child(
                        div()
                            .id("video")
                            .role(Role::Video)
                            .aria_label(SharedString::from(format!("Video: {title}")))
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(video)
                            // Takes the mouse over the video. On macOS a native
                            // view would otherwise receive it, and blocking it
                            // also hides it from the elements behind, so the
                            // handlers live here.
                            .child(
                                div()
                                    .id("video-input")
                                    .absolute()
                                    .inset_0()
                                    .occlude()
                                    .on_click(cx.listener(
                                        |this, event: &ClickEvent, window, cx| {
                                            if event.click_count() == 2 {
                                                this.perform(Action::Fullscreen, window, cx);
                                            }
                                        },
                                    ))
                                    .on_mouse_move(
                                        cx.listener(|this, _, window, cx| {
                                            this.activity(window, cx)
                                        }),
                                    ),
                            ),
                    )
                    .children(details),
            )
            .children(bar.map(|bar| div().absolute().bottom_0().left_0().right_0().child(bar)))
            .into_any_element()
    }
}
