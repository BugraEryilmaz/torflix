//! The operating system's media session: hardware and headset media keys,
//! and the system's now-playing overlay. Windows uses the System Media
//! Transport Controls of the app window; macOS the remote command center and
//! the now-playing info center. Both work while Torflix is not the focused
//! window, as they do for browsers and other players.

/// A media key or an overlay button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Play,
    Pause,
    /// Play or pause, whichever the title is not doing. Windows sends Play
    /// or Pause instead.
    #[cfg_attr(windows, allow(dead_code))]
    Toggle,
    Next,
    /// Back to the start of the title.
    Previous,
    Stop,
    Forward,
    Back,
}

/// What the system shows about the title playing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NowPlaying {
    /// The show or film.
    pub title: String,
    /// The episode, if any: "S1 E3 · The Pier".
    pub subtitle: String,
    pub paused: bool,
    /// Nothing plays yet: only Stop acts.
    pub opening: bool,
    /// It is over, and the next one is asked about: Play and Next say yes.
    pub asks: bool,
    /// It waits for data: the position stands still.
    pub waiting: bool,
    /// A next episode can be played.
    pub next: bool,
    /// Seconds.
    pub position: Option<f64>,
    pub duration: Option<f64>,
}

/// The app window's media session. Buttons arrive on `buttons`, from any
/// thread.
pub struct Media {
    #[cfg(windows)]
    inner: windows_media::Session,
    #[cfg(target_os = "macos")]
    inner: mac_media::Session,
    /// What the system shows now and when it was shown, to skip updates
    /// that change nothing.
    shown: std::cell::RefCell<Option<(NowPlaying, std::time::Instant)>>,
    /// The last update failed: the next one is sent whatever it says.
    failed: std::cell::Cell<bool>,
}

impl Media {
    pub fn new(
        window: &gpui::Window,
        buttons: async_channel::Sender<Button>,
    ) -> Result<Self, String> {
        #[cfg(windows)]
        let inner = windows_media::Session::new(window, buttons)?;
        #[cfg(target_os = "macos")]
        let inner = {
            let _ = window;
            mac_media::Session::new(buttons)?
        };
        Ok(Self {
            inner,
            shown: Default::default(),
            failed: Default::default(),
        })
    }

    /// Show `now`, or nothing when playback ended. A position that moved
    /// on with playback since the last update is not sent again: the
    /// system moves it on by itself.
    pub fn show(&self, now: Option<NowPlaying>) {
        let mut shown = self.shown.borrow_mut();
        if !self.failed.get() && same(shown.as_ref(), now.as_ref()) {
            return;
        }
        if let Err(e) = self.inner.show(now.as_ref()) {
            log::warn!("Cannot update the system media session: {e}");
            // Not shown, so the next update tries again rather than
            // taking it as said.
            self.failed.set(true);
            return;
        }
        self.failed.set(false);
        *shown = now.map(|now| (now, std::time::Instant::now()));
    }
}

/// Whether `now` says nothing new over what was shown.
fn same(shown: Option<&(NowPlaying, std::time::Instant)>, now: Option<&NowPlaying>) -> bool {
    match (shown, now) {
        (None, None) => true,
        (Some((a, at)), Some(b)) => {
            let moved = if a.paused || a.waiting {
                0.
            } else {
                at.elapsed().as_secs_f64()
            };
            a.title == b.title
                && a.subtitle == b.subtitle
                && a.paused == b.paused
                && a.opening == b.opening
                && a.asks == b.asks
                && a.waiting == b.waiting
                && a.next == b.next
                && a.duration == b.duration
                && match (a.position, b.position) {
                    (Some(x), Some(y)) => (x + moved - y).abs() < 3.,
                    (x, y) => x.is_none() == y.is_none(),
                }
        }
        _ => false,
    }
}

/// Splits a session title "Coastline S01E03 · The Pier" or "Coastline ·
/// S1 E3 · The Pier" into the show and the episode, as the overlay shows
/// them; a film keeps its whole title.
pub fn split_title(title: &str) -> (String, String) {
    if let Some((show, episode)) = crate::ui::controls::episode_in(title) {
        return (show.to_owned(), episode);
    }
    // "S1 E3 · The Pier" after the show's name.
    let numbered = |rest: &str| {
        let mut words = rest.split(' ');
        [('S', words.next()), ('E', words.next())]
            .into_iter()
            .all(|(letter, word)| {
                word.and_then(|w| w.strip_prefix(letter))
                    .is_some_and(|n| n.parse::<u32>().is_ok())
            })
    };
    match title.split_once(" · ") {
        Some((show, rest)) if numbered(rest) => (show.to_owned(), rest.to_owned()),
        _ => (title.to_owned(), String::new()),
    }
}

#[cfg(windows)]
mod windows_media {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Foundation::TypedEventHandler;
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
    use windows::core::HSTRING;

    use super::{Button, NowPlaying};

    pub struct Session {
        controls: SystemMediaTransportControls,
        token: i64,
    }

    impl Session {
        pub fn new(
            window: &gpui::Window,
            buttons: async_channel::Sender<Button>,
        ) -> Result<Self, String> {
            let hwnd = match HasWindowHandle::window_handle(window)
                .map_err(|e| e.to_string())?
                .as_raw()
            {
                RawWindowHandle::Win32(handle) => HWND(handle.hwnd.get() as *mut _),
                _ => return Err("the window has no HWND".into()),
            };
            Self::for_window(hwnd, buttons)
        }

        /// The session of the top-level window `hwnd`, of this process.
        pub fn for_window(
            hwnd: HWND,
            buttons: async_channel::Sender<Button>,
        ) -> Result<Self, String> {
            let error = |e: windows::core::Error| e.message();
            let interop = windows::core::factory::<
                SystemMediaTransportControls,
                ISystemMediaTransportControlsInterop,
            >()
            .map_err(error)?;
            // SAFETY: the HWND is this process's live top-level window.
            let controls: SystemMediaTransportControls =
                unsafe { interop.GetForWindow(hwnd) }.map_err(error)?;
            let handler = TypedEventHandler::<
                SystemMediaTransportControls,
                SystemMediaTransportControlsButtonPressedEventArgs,
            >::new(move |_, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                let button = match args.Button()? {
                    SystemMediaTransportControlsButton::Play => Button::Play,
                    SystemMediaTransportControlsButton::Pause => Button::Pause,
                    SystemMediaTransportControlsButton::Stop => Button::Stop,
                    SystemMediaTransportControlsButton::Next => Button::Next,
                    SystemMediaTransportControlsButton::Previous => Button::Previous,
                    SystemMediaTransportControlsButton::FastForward => Button::Forward,
                    SystemMediaTransportControlsButton::Rewind => Button::Back,
                    _ => return Ok(()),
                };
                let _ = buttons.try_send(button);
                Ok(())
            });
            let token = controls.ButtonPressed(&handler).map_err(error)?;
            controls.SetIsEnabled(false).map_err(error)?;
            Ok(Self { controls, token })
        }

        pub fn show(&self, now: Option<&NowPlaying>) -> Result<(), String> {
            let error = |e: windows::core::Error| e.message();
            let controls = &self.controls;
            let updater = controls.DisplayUpdater().map_err(error)?;
            let Some(now) = now else {
                controls
                    .SetPlaybackStatus(MediaPlaybackStatus::Closed)
                    .map_err(error)?;
                updater.ClearAll().map_err(error)?;
                updater.Update().map_err(error)?;
                return controls.SetIsEnabled(false).map_err(error);
            };
            controls.SetIsEnabled(true).map_err(error)?;
            let plays = !now.opening && !now.asks;
            controls
                .SetIsPlayEnabled(plays || now.asks)
                .map_err(error)?;
            controls.SetIsPauseEnabled(plays).map_err(error)?;
            controls.SetIsStopEnabled(true).map_err(error)?;
            controls.SetIsPreviousEnabled(plays).map_err(error)?;
            controls
                .SetIsNextEnabled(now.next && !now.opening)
                .map_err(error)?;
            controls.SetIsFastForwardEnabled(plays).map_err(error)?;
            controls.SetIsRewindEnabled(plays).map_err(error)?;
            updater.SetType(MediaPlaybackType::Video).map_err(error)?;
            let video = updater.VideoProperties().map_err(error)?;
            video.SetTitle(&HSTRING::from(&now.title)).map_err(error)?;
            video
                .SetSubtitle(&HSTRING::from(&now.subtitle))
                .map_err(error)?;
            updater.Update().map_err(error)?;
            controls
                .SetPlaybackStatus(if now.opening {
                    MediaPlaybackStatus::Changing
                } else if now.paused {
                    MediaPlaybackStatus::Paused
                } else {
                    MediaPlaybackStatus::Playing
                })
                .map_err(error)
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let _ = self.controls.RemoveButtonPressed(self.token);
            let _ = self.controls.SetIsEnabled(false);
        }
    }
}

#[cfg(target_os = "macos")]
mod mac_media;

#[cfg(test)]
mod tests {
    use super::*;

    /// The real Windows media session: what Torflix shows reaches the
    /// system's list of media sessions, which the volume flyout and media
    /// keys use. Its window is never shown, so it cannot take focus.
    /// Run with `cargo test -p torflix-desktop -- --ignored media_session`.
    #[cfg(windows)]
    #[test]
    #[ignore = "registers a media session with Windows for a moment"]
    fn the_windows_media_session_shows_what_plays() {
        use windows::Media::Control::{
            GlobalSystemMediaTransportControlsSessionManager,
            GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
        };
        use windows::core::w;

        // A plain top-level window, created hidden and never shown.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("Torflix media session check"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
        }
        .expect("a hidden window");
        let (send, buttons) = async_channel::unbounded();
        let session = windows_media::Session::for_window(hwnd, send).expect("a media session");
        let title = format!("Torflix check {}", std::process::id());
        let now = NowPlaying {
            opening: false,
            asks: false,
            waiting: false,
            title: title.clone(),
            subtitle: "S1 E3 · The Pier".into(),
            paused: false,
            next: true,
            position: Some(10.),
            duration: Some(600.),
        };
        session.show(Some(&now)).expect("shown");
        let find = || {
            let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .unwrap()
                .get()
                .unwrap();
            let sessions = manager.GetSessions().unwrap();
            (0..sessions.Size().unwrap()).find_map(|i| {
                let one = sessions.GetAt(i).unwrap();
                let properties = one.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
                (properties.Title().ok()? == title).then(|| {
                    (
                        properties.Subtitle().unwrap().to_string(),
                        one.GetPlaybackInfo().unwrap().PlaybackStatus().unwrap(),
                        one,
                    )
                })
            })
        };
        let mut found = None;
        for _ in 0..50 {
            found = find();
            if found.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let (subtitle, status, listed) = found.expect("Windows lists the session");
        assert_eq!(subtitle, "S1 E3 · The Pier");
        assert_eq!(status, Status::Playing);
        // What a media key or the overlay's buttons do: Windows asks the
        // session, and the press reaches Torflix.
        let pressed = |what: &str| {
            for _ in 0..50 {
                if let Ok(button) = buttons.try_recv() {
                    return button;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("{what} did not reach Torflix");
        };
        assert!(listed.TryPauseAsync().unwrap().get().unwrap());
        assert_eq!(pressed("pause"), Button::Pause);
        assert!(listed.TrySkipNextAsync().unwrap().get().unwrap());
        assert_eq!(pressed("next"), Button::Next);
        session
            .show(Some(&NowPlaying {
                paused: true,
                ..now
            }))
            .expect("paused");
        let mut paused = false;
        for _ in 0..50 {
            if find().is_some_and(|(_, status, _)| status == Status::Paused) {
                paused = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(paused, "the overlay follows a pause");
        // Play and Stop from the overlay reach Torflix too.
        assert!(listed.TryPlayAsync().unwrap().get().unwrap());
        assert_eq!(pressed("play"), Button::Play);
        assert!(listed.TryStopAsync().unwrap().get().unwrap());
        assert_eq!(pressed("stop"), Button::Stop);
        // The last episode: the overlay offers no Next.
        let next_enabled = || {
            find().map(|(_, _, one)| {
                one.GetPlaybackInfo()
                    .unwrap()
                    .Controls()
                    .unwrap()
                    .IsNextEnabled()
                    .unwrap()
            })
        };
        assert_eq!(next_enabled(), Some(true));
        session
            .show(Some(
                &NowPlaying {
                    next: false,
                    ..playing(10.)
                }
                .with_title(&title),
            ))
            .expect("last episode");
        let mut hidden = false;
        for _ in 0..50 {
            if next_enabled() == Some(false) {
                hidden = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(hidden, "no Next on the last episode");
        // While the next one opens there is no going past it either.
        session
            .show(Some(&playing(10.).with_title(&title)))
            .expect("playing");
        for _ in 0..50 {
            if next_enabled() == Some(true) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(next_enabled(), Some(true), "offered again");
        session
            .show(Some(
                &NowPlaying {
                    opening: true,
                    ..playing(10.)
                }
                .with_title(&title),
            ))
            .expect("opening");
        for _ in 0..50 {
            if next_enabled() == Some(false) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(next_enabled(), Some(false), "no Next while it opens");
        // Playback over: the system lists the title no more.
        session.show(None).expect("closed");
        let mut gone = false;
        for _ in 0..50 {
            if find().is_none_or(|(_, status, _)| status == Status::Closed) {
                gone = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(gone, "the session closes when playback ends");
        drop(session);
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }

    // Only the Windows session test names a title of its own.
    #[cfg(windows)]
    impl NowPlaying {
        fn with_title(self, title: &str) -> Self {
            Self {
                title: title.into(),
                ..self
            }
        }
    }

    fn playing(position: f64) -> NowPlaying {
        NowPlaying {
            opening: false,
            asks: false,
            waiting: false,
            title: "Coastline".into(),
            subtitle: "S1 E3 · The Pier".into(),
            paused: false,
            next: true,
            position: Some(position),
            duration: Some(600.),
        }
    }

    #[test]
    fn only_changes_reach_the_system() {
        let now = std::time::Instant::now();
        let shown = (playing(100.), now);
        // Playback moving on is not news; a seek, a pause or another title is.
        assert!(same(Some(&shown), Some(&playing(101.))));
        assert!(!same(Some(&shown), Some(&playing(200.))));
        assert!(!same(
            Some(&shown),
            Some(&NowPlaying {
                paused: true,
                ..playing(100.)
            })
        ));
        assert!(!same(
            Some(&shown),
            Some(&NowPlaying {
                next: false,
                ..playing(100.)
            })
        ));
        assert!(!same(Some(&shown), None));
        assert!(same(None, None));
    }

    #[test]
    fn an_episode_title_splits_into_show_and_episode() {
        assert_eq!(
            split_title("Coastline S01E03 · The Pier"),
            ("Coastline".to_owned(), "S1 E3 · The Pier".to_owned())
        );
        assert_eq!(
            split_title("Coastline · S1 E3 · The Pier"),
            ("Coastline".into(), "S1 E3 · The Pier".into())
        );
        assert_eq!(
            split_title("Coastline · Specials"),
            ("Coastline · Specials".into(), String::new())
        );
        assert_eq!(
            split_title("The Lighthouse"),
            ("The Lighthouse".to_owned(), String::new())
        );
    }
}
