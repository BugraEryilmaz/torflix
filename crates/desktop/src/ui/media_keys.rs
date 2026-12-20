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
        let session = self.session.as_ref()?;
        let (title, subtitle) = split_title(&session.title);
        Some(NowPlaying {
            title,
            subtitle,
            paused: session.state.paused,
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
