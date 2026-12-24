//! Skipping an episode's intro, and where its end credits start. The file's
//! chapters say, or else IntroDB is asked once an episode from a series in
//! the catalog plays.

use gpui::{Context, FontWeight, MouseMoveEvent, Role, Window, div, prelude::*};
use torflix_core::policy::marks::{Span, intro, known_credits};
use torflix_player::Action;
use torflix_providers::introdb::{self, Marks};

use crate::ui::home::Shell;

/// "Skip intro" stands over the picture for this many seconds of the intro.
/// From then on it comes and goes with the bar, so one that is watched is
/// watched in peace.
const OFFERED: f64 = 10.;

/// What is known of where the playing episode's intro and credits are.
#[derive(Default)]
pub struct EpisodeMarks {
    /// IntroDB was asked.
    asked: bool,
    /// What it answered.
    pub found: Marks,
    /// The viewer skipped the intro: it is not offered again until playback
    /// has left it.
    skipped: bool,
}

/// The series and episode to ask IntroDB about.
type Asked = (String, (u32, u32));

impl Shell {
    /// Ask once where the intro and credits of the playing episode are.
    pub(crate) fn look_up_marks(&mut self, cx: &mut Context<Self>) {
        let Some((imdb, episode)) = self.marks_to_ask() else {
            return;
        };
        let Some(session) = self.session.as_mut() else {
            return;
        };
        session.marks.asked = true;
        let id = session.id;
        let http = self.http.clone();
        let (send, receive) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = send.send_blocking(introdb::marks(&http, &imdb, episode));
        });
        cx.spawn(async move |this, cx| {
            let Ok(found) = receive.recv().await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                let session = shell.session.as_mut().filter(|s| s.id == id);
                match (found, session) {
                    (Ok(found), Some(session)) => {
                        session.marks.found = found;
                        cx.notify();
                    }
                    (Ok(_), None) => {}
                    // Nothing the viewer waits for: the file's last seconds
                    // stand in for the credits, and the intro plays.
                    (Err(e), _) => log::info!("No intro and credits times: {e}"),
                }
            });
        })
        .detach();
    }

    /// What to ask IntroDB, if anything: an episode it can know, playing
    /// with the network, for a profile that allows it. It is not told of one
    /// whose own chapters say it all, which they do once the file is open.
    pub(crate) fn marks_to_ask(&self) -> Option<Asked> {
        let session = self.session.as_ref()?;
        let prepared = session.captions.prepared.as_ref()?;
        if session.marks.asked || prepared.offline || !self.settings.online_marks {
            return None;
        }
        let state = &session.state;
        let duration = state.duration.filter(|_| state.loaded)?;
        if intro(state.intro, None, duration).is_some()
            && known_credits(state.credits, None, duration).is_some()
        {
            return None;
        }
        let context = &prepared.context;
        Some((
            context.imdb.clone().filter(|_| context.series)?,
            context.released?,
        ))
    }

    /// The playing file's intro, if one is known. A film's opening credits
    /// run over the story as often as not, so they are no intro.
    fn intro(&self) -> Option<Span> {
        let session = self.session.as_ref()?;
        let context = session.captions.prepared.as_ref().map(|p| &p.context);
        if context.is_some_and(|c| c.catalog_id.is_some() && !c.series) {
            return None;
        }
        intro(
            session.state.intro,
            session.marks.found.intro,
            session.state.duration?,
        )
    }

    /// Where Skip intro goes to, while it is offered.
    pub(crate) fn intro_offered(&self, window: &Window, cx: &gpui::App) -> Option<f64> {
        let (from, to) = self.intro()?;
        let session = self.session.as_ref()?;
        let time = session.state.time?;
        // Skipping the last second is no skip.
        let inside = (from..to - 1.).contains(&time);
        (inside
            && !session.marks.skipped
            && !self.opening()
            && (time < from + OFFERED || self.bar_visible(window, cx)))
        .then_some(to)
    }

    /// Once playback is out of the intro, going back into it offers to skip
    /// it again.
    pub(crate) fn follow_intro(&mut self) {
        let span = self.intro();
        if let Some(session) = self.session.as_mut()
            && let Some(time) = session.state.time
            && span.is_none_or(|(from, to)| !(from..to).contains(&time))
        {
            session.marks.skipped = false;
        }
    }

    pub(crate) fn skip_intro(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, to)) = self.intro() else {
            return;
        };
        if let Some(session) = self.session.as_mut() {
            session.marks.skipped = true;
        }
        self.perform(
            Action::SeekTo((to * 1000.).round().max(0.) as u64),
            window,
            cx,
        );
        // The button goes: the player has the keys again.
        self.player_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn intro_view(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        self.intro_offered(window, cx)?;
        // Enter is the button's only while no panel is open and no bar
        // control has the keys.
        let enter = self.panel.is_none() && !self.control_focused(window, cx);
        let button = crate::ui::style::tab_button_style(true)
            .id("skip-intro")
            .debug_selector(|| "skip-intro".into())
            .role(Role::Button)
            .aria_label("Skip the intro")
            .when(enter, |b| b.aria_keyshortcuts("Enter"))
            .font_weight(FontWeight::SEMIBOLD)
            .occlude()
            // It stays with the bar while the pointer is on its way to it.
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, window, cx| {
                this.pointer_moved(false, window, cx)
            }))
            .on_click(cx.listener(|this, _, window, cx| this.skip_intro(window, cx)))
            .flex()
            .child("Skip intro")
            // The hint keeps its room, so the button does not move under a
            // click that focuses it.
            .child(div().when(!enter, |d| d.opacity(0.)).child("\u{a0}· Enter"));
        Some(crate::ui::motion::appear("intro-in", button).into_any_element())
    }
}
