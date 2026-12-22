//! The system's media session for the player: media keys, headset buttons
//! and the now-playing overlay act on the title playing, and the overlay
//! follows it.

use gpui::{Context, Window};
use torflix_player::Action;

use crate::platform::media::{Button, Media, NowPlaying, split_title};
use crate::ui::home::Shell;

impl Shell {
    /// Join the system's media session and act on its buttons.
    pub fn listen_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (send, buttons) = async_channel::unbounded();
        match Media::new(window, send) {
            Ok(media) => self.media = Some(media),
            Err(e) => {
                log::warn!("No media keys or now-playing overlay: {e}");
                return;
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(button) = buttons.recv().await {
                if this
                    .update_in(cx, |shell, window, cx| {
                        shell.media_button(button, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// A media key or overlay button, for the title playing.
    pub(crate) fn media_button(
        &mut self,
        button: Button,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() {
            // The next one is still opening: Stop gives up on it, as on
            // its card. The others have nothing to act on yet.
            match button {
                Button::Stop => {
                    self.end_handoff(window, cx);
                    self.sync_media();
                }
                // Asked whether to go on: these say yes.
                Button::Play | Button::Toggle | Button::Next => self.take_next(window, cx),
                _ => {}
            }
            return;
        }
        // Until a picture is up only Stop acts, as the overlay shows.
        if self.opening() && button != Button::Stop {
            return;
        }
        match button {
            // Said outright, not toggled: two presses before the player's
            // next sample still leave it paused, or playing.
            Button::Play => self.perform(Action::Paused(false), window, cx),
            Button::Pause => self.perform(Action::Paused(true), window, cx),
            Button::Toggle => self.perform(Action::Pause, window, cx),
            Button::Next => self.play_next(window, cx),
            Button::Previous => self.perform(Action::SeekTo(0), window, cx),
            Button::Stop => self.perform(Action::Quit, window, cx),
            Button::Forward => self.perform(Action::Seek(10), window, cx),
            Button::Back => self.perform(Action::Seek(-10), window, cx),
        }
        cx.notify();
    }

    /// What the system's overlay should show now.
    pub(crate) fn now_playing(&self) -> Option<NowPlaying> {
        // Between two titles the overlay stays, with the one being opened.
        let Some(session) = self.session.as_ref() else {
            return self.handoff.then(|| {
                let asks = self.next_asks.is_some();
                let (title, subtitle) = match self.handoff_title() {
                    Some(name) => split_title(&name),
                    None => ("Opening the next episode".to_owned(), String::new()),
                };
                NowPlaying {
                    title,
                    subtitle,
                    opening: !asks,
                    // Nothing moves until the viewer says so.
                    asks,
                    paused: asks,
                    next: asks,
                    ..Default::default()
                }
            });
        };
        let (title, subtitle) = split_title(&session.title);
        Some(NowPlaying {
            title,
            subtitle,
            // Its source may still be connecting: nothing plays yet.
            opening: self.opening(),
            paused: session.state.paused,
            asks: false,
            waiting: session.state.starving,
            next: session.next.is_some(),
            position: session.state.time,
            duration: session.state.duration,
        })
    }

    /// Bring the system's overlay up to date.
    pub(crate) fn sync_media(&self) {
        if let Some(media) = &self.media {
            media.show(self.now_playing());
        }
    }
}
