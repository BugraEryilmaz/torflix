//! Subtitles while a title plays: Auto subtitles that follow the audio,
//! delays remembered per file and subtitle, subtitles from a local file or
//! found online, and audio and subtitle choices kept for a whole series.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    Context, FontWeight, PathPromptOptions, Role, SharedString, Window, div, prelude::*, rgb,
};
use torflix_core::policy::tracks::{
    SubtitleControl, Track, TrackKind, choose_subtitle, follow_audio, missing,
};
use torflix_core::settings::{SUBTITLE_LIFT_MAX, SUBTITLE_LIFT_STEP, SubtitleMode, language_name};
use torflix_core::{ProfileSettings, TrackRule, WorkId};
use torflix_player::{Action, AddSubtitle, Snapshot, SwitchStatus};
use torflix_providers::subtitles::{
    Candidate, OPENSUBTITLES_CREDIT, display_name, fetch_first, search, validate,
};
use torflix_store::{SubtitleMatch, WorkContext};

use crate::subtitles::{self, Auto};
use crate::ui::card::MUTED;
use crate::ui::home::{Shell, button_style};
use crate::ui::motion;

/// How far one press moves the subtitles, in percent of the picture.
const STEP: i32 = SUBTITLE_LIFT_STEP as i32;

/// Subtitle files larger than this are not subtitles.
const MAX_LOCAL: u64 = 4 << 20;

/// What the session learned before opening, from the library.
#[derive(Default)]
pub struct Prepared {
    pub context: WorkContext,
    pub rule: Option<TrackRule>,
    /// Remembered delays for this file, by subtitle.
    pub delays: Vec<(String, i64)>,
    /// What delays are remembered under.
    pub media: String,
    /// The file or release name, to match subtitles against.
    pub release: Option<String>,
    /// Subtitle files handed to the player at start.
    pub externals: usize,
    /// Subtitle files of the release that are still being read while it
    /// plays: true until each has been handed to the player or given up.
    pub late: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Playing a completed download, without the network.
    pub offline: bool,
    /// Something the viewer should know before it plays.
    pub notice: Option<String>,
    /// Seconds the title runs, known or usual, to tell a source too slow
    /// to play it. None for a title outside the catalog.
    pub runtime: Option<u64>,
    /// Its source was measured moments ago, and chosen knowing its rate.
    pub measured: bool,
}

/// Looking for subtitles online.
#[derive(Default)]
pub enum Online {
    #[default]
    Idle,
    Searching,
    Found(Vec<Candidate>),
    Fetching,
    Failed(String),
}

pub struct Captions {
    /// The profile's settings with this series' rule applied.
    pub prefs: ProfileSettings,
    pub rule: TrackRule,
    pub prepared: Option<Prepared>,
    pub control: SubtitleControl,
    /// The audio track last seen selected.
    audio: Option<i64>,
    /// Audio the profile's choice asked for, until the player shows it.
    pub awaiting: Option<i64>,
    /// The subtitle shown, by meaning, and whether it was seen yet.
    shown: Option<Option<String>>,
    delays: HashMap<String, i64>,
    /// A delay sent for the shown subtitle, not yet reported back.
    expected: Option<i64>,
    pub delay_ms: i64,
    pub online: Online,
    /// The automatic lookup ran.
    looked: bool,
    /// Subtitle files the player has listed so far.
    pub externals: usize,
    /// The last subtitles asked for that could not be used, said in the
    /// panel where they were asked for, beside what to do instead.
    pub problem: Option<Problem>,
}

/// Subtitles that could not be used: a plain sentence, what the site or
/// file said behind Details, and the result to try again, if any.
#[derive(Clone, Debug, Default)]
pub struct Problem {
    pub said: SharedString,
    pub detail: Option<String>,
    pub retry: Option<usize>,
    pub open: bool,
}

impl Problem {
    pub fn new(said: impl Into<SharedString>) -> Self {
        Self {
            said: said.into(),
            ..Default::default()
        }
    }
}

impl Captions {
    pub fn new(settings: &ProfileSettings) -> Self {
        Self {
            prefs: settings.clone(),
            rule: TrackRule::default(),
            prepared: None,
            control: SubtitleControl::Automatic,
            audio: None,
            awaiting: None,
            shown: None,
            delays: HashMap::new(),
            expected: None,
            delay_ms: 0,
            online: Online::Idle,
            looked: false,
            externals: 0,
            problem: None,
        }
    }

    /// Another file took over: delays are kept under `media` from here, and
    /// the shown subtitle takes the one remembered there.
    pub fn moved(&mut self, media: String, delays: Vec<(String, i64)>) {
        if let Some(prepared) = &mut self.prepared {
            prepared.media = media;
        }
        self.delays = delays.into_iter().collect();
        self.shown = None;
        self.expected = None;
    }

    pub fn original(&self) -> Option<&str> {
        self.prepared
            .as_ref()
            .and_then(|p| p.context.original_language.as_deref())
    }

    fn series(&self) -> Option<i64> {
        let context = &self.prepared.as_ref()?.context;
        context.series.then_some(context.catalog_id).flatten()
    }

    /// External tracks the player has listed reach the number handed to it.
    /// The player has listed the subtitle files handed to it, or has
    /// tried them all and some failed.
    pub fn externals_listed(&self, state: &Snapshot) -> bool {
        let wanted = self.prepared.as_ref().map_or(0, |p| p.externals);
        state.loaded || state.tracks.iter().filter(|t| t.external).count() >= wanted
    }

    /// Subtitle files of the release are still on their way.
    fn late_pending(&self) -> bool {
        self.prepared
            .as_ref()
            .and_then(|p| p.late.as_ref())
            .is_some_and(|late| late.load(std::sync::atomic::Ordering::Acquire))
    }
}

/// How many subtitle files the player lists beside the video's own tracks.
pub(crate) fn external_subtitles(tracks: &[Track]) -> usize {
    tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Subtitle && t.external)
        .count()
}

fn shown_subtitle(tracks: &[Track]) -> Option<&Track> {
    tracks
        .iter()
        .find(|t| t.kind == TrackKind::Subtitle && t.selected)
}

fn selected_audio(tracks: &[Track]) -> Option<i64> {
    tracks
        .iter()
        .find(|t| t.kind == TrackKind::Audio && t.selected)
        .map(|t| t.id)
}

/// The subtitle size after `size`, or before it; none past the ends.
fn next_size(size: u8, larger: bool) -> Option<u8> {
    let mut sizes = torflix_core::settings::SUBTITLE_SIZES.iter().copied();
    match larger {
        true => sizes.find(|s| *s > size),
        false => sizes.rfind(|s| *s < size),
    }
}

/// The subtitles in a file of the viewer's, if that is what it holds.
fn read_local(path: &std::path::Path) -> Result<Vec<u8>, String> {
    std::fs::metadata(path)
        .map_err(|_| "Cannot find that file".to_owned())
        .and_then(|m| {
            if m.len() > MAX_LOCAL {
                Err("That file is too large for subtitles".to_owned())
            } else {
                std::fs::read(path).map_err(|e| {
                    log::warn!("Cannot read the subtitle file: {e}");
                    "It could not be read".to_owned()
                })
            }
        })
        .and_then(|bytes| {
            let hint = path.extension().and_then(|e| e.to_str());
            validate(&bytes, hint).map(|(_, text)| text.into_bytes())
        })
}

impl Shell {
    pub(crate) fn prepared(&mut self, prepared: Prepared) {
        let Some(session) = &mut self.session else {
            return;
        };
        let captions = &mut session.captions;
        captions.delays = prepared.delays.iter().cloned().collect();
        captions.rule = prepared.rule.clone().unwrap_or_default();
        captions.prefs = self.settings.with_rule(&captions.rule);
        captions.prepared = Some(prepared);
    }

    fn work(&self) -> Option<WorkId> {
        self.session.as_ref()?.saving.as_ref().map(|s| s.work)
    }

    /// Follow the audio, keep delays and look for missing subtitles, once
    /// the profile's choice has been applied.
    pub(crate) fn follow_captions(&mut self, state: &Snapshot, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        if !session.tracks_chosen {
            return;
        }
        let tracks = &state.tracks;
        let captions = &mut session.captions;
        // Auto subtitles follow a change of spoken language.
        let audio = selected_audio(tracks);
        if captions.awaiting.is_some() {
            if audio == captions.awaiting {
                captions.awaiting = None;
                captions.audio = audio;
            }
        } else if let Some(audio) = audio {
            if captions.audio.is_some_and(|before| before != audio)
                && let Some(wanted) = follow_audio(tracks, audio, &captions.prefs, captions.control)
            {
                let _ = session
                    .actions
                    .send(Action::Subtitles(wanted.unwrap_or(0) as i32));
            }
            captions.audio = Some(audio);
        }
        // A subtitle file that arrived after the start: the profile's choice
        // is made again with it, unless the viewer chose or one is shown.
        let externals = external_subtitles(tracks);
        if externals > captions.externals
            && captions.control == SubtitleControl::Automatic
            && captions.awaiting.is_none()
            && shown_subtitle(tracks).is_none()
            && let Some(wanted) = choose_subtitle(tracks, captions.audio, &captions.prefs)
        {
            let _ = session.actions.send(Action::Subtitles(wanted as i32));
        }
        captions.externals = externals;
        // Each subtitle keeps its own delay on this file.
        let shown = shown_subtitle(tracks).map(subtitles::subtitle_key);
        let media = captions
            .prepared
            .as_ref()
            .map(|p| p.media.clone())
            .unwrap_or_default();
        if matches!(state.switch, SwitchStatus::Switching { .. }) {
            // Between two files no subtitle is listed, and the player takes
            // no delay.
        } else if captions.shown.as_ref() != Some(&shown) {
            let delay = shown
                .as_ref()
                .and_then(|key| captions.delays.get(key))
                .copied()
                .unwrap_or(0);
            captions.shown = Some(shown.clone());
            if delay != state.subtitle_delay_ms {
                captions.expected = Some(delay);
                let _ = session.actions.send(Action::SubtitleDelayTo(delay as i32));
            }
        } else if captions.expected.is_some() {
            if captions.expected == Some(state.subtitle_delay_ms) {
                captions.expected = None;
            }
        } else if state.subtitle_delay_ms != captions.delay_ms
            && let Some(key) = &shown
            && !media.is_empty()
        {
            let (key, delay) = (key.clone(), state.subtitle_delay_ms);
            captions.delays.insert(key.clone(), delay);
            let reply = self
                .store
                .run(move |r| r.save_subtitle_delay(&media, &key, delay));
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = reply.await {
                        log::warn!("Cannot save the subtitle delay: {e:#}");
                    }
                })
                .detach();
        }
        let session = self.session.as_mut().expect("checked above");
        session.captions.delay_ms = state.subtitle_delay_ms;
        self.look_online(state, cx);
    }

    /// Look online once when the wanted subtitles are not in the file.
    fn look_online(&mut self, state: &Snapshot, cx: &mut Context<Self>) {
        let work = self.work();
        let keys = subtitles::keys(&self.credentials);
        let Some(session) = &mut self.session else {
            return;
        };
        let id = session.id;
        let captions = &mut session.captions;
        if captions.looked
            || captions.prepared.is_none()
            || !captions.prefs.online_subtitles
            || !captions.externals_listed(state)
            // Wait for the audio the profile chose, which decides Auto.
            || captions.awaiting.is_some()
            || captions.audio.is_none()
            // And for the release's own subtitle files, still on their way.
            || captions.late_pending()
        {
            return;
        }
        captions.looked = true;
        let Some(need) = missing(&state.tracks, captions.audio, &captions.prefs) else {
            return;
        };
        let prepared = captions.prepared.as_ref().expect("checked above");
        if prepared.offline || !subtitles::searchable(&keys) {
            return;
        }
        let (Some(lookup), Some(work)) = (
            subtitles::lookup(&prepared.context, &need, prepared.release.clone()),
            work,
        ) else {
            return;
        };
        captions.online = Online::Searching;
        let http = self.http.clone();
        let (send, receive) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = send.send_blocking(subtitles::auto(&http, &keys, &lookup));
        });
        cx.spawn(async move |this, cx| {
            let Ok(found) = receive.recv().await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                let Some(session) = shell.session.as_mut().filter(|s| s.id == id) else {
                    return;
                };
                let captions = &mut session.captions;
                match found {
                    Auto::Fetched(fetched) => {
                        let (_, found) = *fetched;
                        // Still wanted for the audio playing now.
                        let select = captions.control == SubtitleControl::Automatic
                            && missing(&session.state.tracks, captions.audio, &captions.prefs)
                                .is_some();
                        captions.online = Online::Idle;
                        shell.add_match(work, found, select, cx);
                    }
                    Auto::Uncertain(candidates) => {
                        captions.online = Online::Found(candidates);
                        shell.notice = "Subtitles found online: choose one in Subtitles (V)".into();
                    }
                    Auto::Nothing(reason) => captions.online = Online::Failed(reason),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Save a subtitle for the work and hand it to the player.
    fn add_match(
        &mut self,
        work: WorkId,
        found: SubtitleMatch,
        select: bool,
        cx: &mut Context<Self>,
    ) {
        let written = subtitles::write_matches(
            &self.paths.cache.join("subtitles"),
            work.0,
            std::slice::from_ref(&found),
        );
        // The file's name, as when it loads from the cache or a download,
        // so its delay is remembered under one name.
        let title = subtitles::tagged_name(&found.name, &found.language);
        let language = found.language.clone();
        let reply = self.store.run(move |r| r.save_subtitle_match(work, &found));
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = reply.await {
                    log::warn!("Cannot keep the subtitles: {e:#}");
                }
            })
            .detach();
        let Some(path) = written.into_iter().next() else {
            self.notice = "Cannot hand the subtitles to the player".into();
            return;
        };
        if let Some(session) = &self.session {
            let add = AddSubtitle {
                path,
                title: Some(title),
                language: Some(language),
                select,
            };
            let _ = session.switcher.sender.send(add.into());
        }
    }

    /// The viewer picks a subtitle file from disk. It is kept with the title,
    /// so it plays again next time and goes with a download.
    pub(crate) fn load_subtitle_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Load subtitles".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |shell, cx| shell.add_subtitle_file(path, cx));
        })
        .detach();
    }

    pub(crate) fn add_subtitle_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let id = self.session.as_ref().map(|s| s.id);
        let from = path.clone();
        // The window does not wait for its drive.
        let read = cx.background_spawn(async move { read_local(&from) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |shell, cx| {
                // For the film it was chosen for, if that still plays.
                if shell.session.as_ref().map(|s| s.id) == id {
                    shell.local_subtitles(path, read, cx);
                }
            });
        })
        .detach();
    }

    fn local_subtitles(
        &mut self,
        path: PathBuf,
        read: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(e) => {
                let said: SharedString =
                    format!("That file could not be used as subtitles: {e}. Load another file, or find some online.")
                        .into();
                match self.session.as_mut() {
                    Some(session) => session.captions.problem = Some(Problem::new(said)),
                    None => self.notice = said,
                }
                cx.notify();
                return;
            }
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "subtitles.srt".into());
        let work = self.work();
        let language = torflix_player::file_language(&name)
            .or_else(|| self.settings.subtitle_languages.first().cloned())
            .unwrap_or_else(|| "en".into());
        let Some(session) = &mut self.session else {
            return;
        };
        session.captions.problem = None;
        session.captions.control = SubtitleControl::Manual;
        session.tracks_chosen = true;
        let found = SubtitleMatch {
            provider: "local".into(),
            provider_id: name.clone(),
            language: torflix_core::settings::normalize_language(&language),
            forced: false,
            hearing_impaired: false,
            release: String::new(),
            name,
            body: bytes,
        };
        match work {
            Some(work) => self.add_match(work, found, true, cx),
            // Not in the library: play it for this session only.
            None => {
                let _ = session.switcher.sender.send(
                    AddSubtitle {
                        path,
                        title: None,
                        language: Some(found.language),
                        select: true,
                    }
                    .into(),
                );
            }
        }
        cx.notify();
    }

    /// List subtitles online for the viewer to choose from.
    pub(crate) fn find_subtitles(&mut self, cx: &mut Context<Self>) {
        let keys = subtitles::keys(&self.credentials);
        let Some(session) = &mut self.session else {
            return;
        };
        let captions = &mut session.captions;
        if !subtitles::searchable(&keys) {
            captions.online =
                Online::Failed("Add a SubDL key or OpenSubtitles login in Settings".into());
            cx.notify();
            return;
        }
        let need = torflix_core::policy::tracks::Need {
            languages: captions.prefs.subtitle_languages.clone(),
            hearing_impaired: captions.prefs.accessibility,
        };
        let Some(lookup) = captions
            .prepared
            .as_ref()
            .and_then(|p| subtitles::lookup(&p.context, &need, p.release.clone()))
        else {
            captions.online =
                Online::Failed("Only titles matched to the catalog can be looked up".into());
            cx.notify();
            return;
        };
        captions.online = Online::Searching;
        let (http, id) = (self.http.clone(), session.id);
        let (send, receive) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = send.send_blocking(search(&http, &keys, &lookup));
        });
        cx.spawn(async move |this, cx| {
            let Ok(found) = receive.recv().await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                let Some(session) = shell.session.as_mut().filter(|s| s.id == id) else {
                    return;
                };
                session.captions.online = if found.candidates.is_empty() {
                    Online::Failed(match found.failures.first() {
                        Some(e) => {
                            log::warn!("Subtitle search: {e}");
                            "Nothing found: not every subtitle site answered. Search again later."
                                .into()
                        }
                        None => "Nothing found".into(),
                    })
                } else {
                    Online::Found(found.candidates)
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Download the candidate the viewer chose and show it.
    pub(crate) fn use_candidate(&mut self, index: usize, cx: &mut Context<Self>) {
        let keys = subtitles::keys(&self.credentials);
        let work = self.work();
        let Some(session) = &mut self.session else {
            return;
        };
        let captions = &mut session.captions;
        let Online::Found(candidates) = &captions.online else {
            return;
        };
        let Some(candidate) = candidates.get(index).cloned() else {
            return;
        };
        let need = torflix_core::policy::tracks::Need {
            languages: captions.prefs.subtitle_languages.clone(),
            hearing_impaired: captions.prefs.accessibility,
        };
        let Some(lookup) = captions
            .prepared
            .as_ref()
            .and_then(|p| subtitles::lookup(&p.context, &need, p.release.clone()))
        else {
            return;
        };
        let Some(work) = work else {
            return;
        };
        let previous = std::mem::replace(&mut captions.online, Online::Fetching);
        captions.problem = None;
        captions.control = SubtitleControl::Manual;
        session.tracks_chosen = true;
        let (http, id) = (self.http.clone(), session.id);
        let (send, receive) = async_channel::bounded(1);
        std::thread::spawn(move || {
            // Each provider listing it, until one delivers.
            let (fetched, errors) = fetch_first(&http, &keys, &[candidate], &lookup, 2);
            let fetched = match (fetched, errors.first()) {
                (Some((candidate, file)), _) => {
                    let language = lookup.languages.first().cloned().unwrap_or_default();
                    Ok(subtitles::to_match(&candidate, &file, &language))
                }
                (None, Some(e)) => Err(e.to_string()),
                (None, None) => Err("no provider could deliver it".to_owned()),
            };
            let _ = send.send_blocking(fetched);
        });
        cx.spawn(async move |this, cx| {
            let Ok(fetched) = receive.recv().await else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                let Some(session) = shell.session.as_mut().filter(|s| s.id == id) else {
                    return;
                };
                match fetched {
                    Ok(found) => {
                        session.captions.online = previous;
                        shell.add_match(work, found, true, cx);
                    }
                    Err(e) => {
                        session.captions.online = previous;
                        session.captions.problem = Some(Problem {
                            said: "Those subtitles could not be downloaded: the subtitle site \
                                   did not deliver them."
                                .into(),
                            detail: Some(e),
                            retry: Some(index),
                            open: false,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Keep what plays now for every episode of this series.
    pub(crate) fn keep_for_series(&mut self, kind: TrackKind, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let (Some(series), Some(saving)) = (session.captions.series(), &session.saving) else {
            return;
        };
        let profile = saving.profile;
        let tracks = &session.state.tracks;
        let rule = &mut session.captions.rule;
        match kind {
            TrackKind::Audio => {
                let Some(language) = tracks
                    .iter()
                    .find(|t| t.kind == TrackKind::Audio && t.selected)
                    .and_then(Track::spoken)
                else {
                    self.notice = "This audio track names no language".into();
                    cx.notify();
                    return;
                };
                rule.audio_languages = Some(vec![language]);
            }
            TrackKind::Subtitle => match shown_subtitle(tracks) {
                None => {
                    rule.subtitles = Some(SubtitleMode::Off);
                    rule.subtitle_languages = None;
                }
                Some(track) => {
                    let Some(language) = track.spoken() else {
                        self.notice = "This subtitle track names no language".into();
                        cx.notify();
                        return;
                    };
                    rule.subtitles = Some(if track.is_forced() {
                        SubtitleMode::ForcedOnly
                    } else {
                        SubtitleMode::Always
                    });
                    rule.subtitle_languages = Some(vec![language]);
                }
            },
        }
        let rule = rule.clone();
        session.captions.prefs = self.settings.with_rule(&rule);
        self.save_rule(profile, series, rule, cx);
    }

    pub(crate) fn forget_series_rule(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let (Some(series), Some(saving)) = (session.captions.series(), &session.saving) else {
            return;
        };
        let profile = saving.profile;
        session.captions.rule = TrackRule::default();
        session.captions.prefs = self.settings.clone();
        self.save_rule(profile, series, TrackRule::default(), cx);
    }

    fn save_rule(
        &mut self,
        profile: torflix_core::ProfileId,
        series: i64,
        rule: TrackRule,
        cx: &mut Context<Self>,
    ) {
        let reply = self
            .store
            .run(move |r| r.save_track_rule(profile, series, &rule));
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |shell, cx| {
                match result {
                    Ok(()) => shell.notice = "Saved for every episode of this series".into(),
                    Err(e) => shell.report(format!("Cannot save the series choice: {e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The series choice, for the Audio or Subtitles panel.
    pub(crate) fn series_section(
        &mut self,
        kind: TrackKind,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let captions = &self.session.as_ref()?.captions;
        captions.series()?;
        let kept = match kind {
            TrackKind::Audio => captions.rule.audio_languages.is_some(),
            TrackKind::Subtitle => {
                captions.rule.subtitles.is_some() || captions.rule.subtitle_languages.is_some()
            }
        };
        let id = match kind {
            TrackKind::Audio => "series-audio",
            TrackKind::Subtitle => "series-subtitles",
        };
        let mut row = div().flex().flex_wrap().gap_2().child(
            button_style(false)
                .id(id)
                .role(Role::Button)
                .aria_label("Use this choice for every episode of this series")
                .on_click(cx.listener(move |this, _, _, cx| this.keep_for_series(kind, cx)))
                .child("Use for this series"),
        );
        if !captions.rule.is_empty() {
            row = row.child(
                button_style(false)
                    .id(SharedString::from(format!("{id}-forget")))
                    .role(Role::Button)
                    .aria_label("Forget this series' audio and subtitle choice")
                    .on_click(cx.listener(|this, _, _, cx| this.forget_series_rule(cx)))
                    .child("Forget series choice"),
            );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_color(rgb(MUTED)).child(if kept {
                    "This series has its own choice"
                } else {
                    "Episodes follow your profile's languages"
                }))
                .child(row),
        )
    }

    /// Draw subtitles at `size` percent, now and from here on.
    pub(crate) fn size_subtitles(&mut self, size: u8, window: &mut Window, cx: &mut Context<Self>) {
        self.change_profile(move |s| s.subtitle_size = size, window, cx);
        self.perform(Action::SubtitleSize(size), window, cx);
    }

    /// Delay, position, size, local files and online results, below the
    /// subtitle tracks.
    pub(crate) fn captions_section(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(session) = &self.session else {
            return div();
        };
        let captions = &session.captions;
        let small = |id: &'static str, text: &'static str, description: &'static str| {
            button_style(false)
                .id(id)
                .role(Role::Button)
                .aria_label(description)
                .child(text)
        };
        // Less and more of one thing stay side by side at any text size.
        let pair = || div().flex().flex_none().gap_2();
        let delay = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_color(rgb(MUTED))
                    .child(format!("Delay  {:+.1} s", captions.delay_ms as f64 / 1000.)),
            )
            .child(
                pair()
                    .child(
                        small("delay-earlier", "−0.1 s", "Show subtitles earlier (Z)").on_click(
                            cx.listener(|this, _, w, cx| {
                                this.perform(Action::SubtitleDelay(-100), w, cx)
                            }),
                        ),
                    )
                    .child(
                        small("delay-later", "+0.1 s", "Show subtitles later (X)").on_click(
                            cx.listener(|this, _, w, cx| {
                                this.perform(Action::SubtitleDelay(100), w, cx)
                            }),
                        ),
                    ),
            )
            .child(
                small("delay-reset", "Reset", "Reset the subtitle delay").on_click(
                    cx.listener(|this, _, w, cx| this.perform(Action::SubtitleDelayTo(0), w, cx)),
                ),
            );
        // Where they stand and their size are the profile's, so the next title has it too.
        let lift = self.settings.subtitle_lift;
        let raised = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("subtitle-position")
                    .debug_selector(|| "subtitle-position".into())
                    .role(Role::Status)
                    .aria_label(SharedString::from(format!("Subtitles raised {lift}%")))
                    .text_color(rgb(MUTED))
                    .child(format!("Raised  {lift}%")),
            )
            .child(
                pair().children(
                    [
                        (
                            "subtitles-lower",
                            "Lower",
                            "Lower subtitles (Shift+↓)",
                            -STEP,
                        ),
                        (
                            "subtitles-raise",
                            "Raise",
                            "Raise subtitles (Shift+↑)",
                            STEP,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, text, said, by)| {
                        let end = if by < 0 { 0 } else { SUBTITLE_LIFT_MAX };
                        match lift == end {
                            false => small(id, text, said)
                                .debug_selector(move || id.into())
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.perform(Action::Subtitle(by), w, cx)
                                }))
                                .into_any_element(),
                            true => crate::ui::style::unavailable(
                                id,
                                text,
                                if by < 0 {
                                    "Already at the bottom"
                                } else {
                                    "Already at the top"
                                },
                            )
                            .into_any_element(),
                        }
                    }),
                ),
            );
        let size = self.settings.subtitle_size;
        let sized =
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("subtitle-size")
                        .debug_selector(|| "subtitle-size".into())
                        .role(Role::Status)
                        .aria_label(SharedString::from(format!("Subtitle size {size}%")))
                        .text_color(rgb(MUTED))
                        .child(format!("Size  {size}%")),
                )
                .child(
                    pair().children(
                        [
                            ("subtitles-smaller", "Smaller", "Smaller subtitles", false),
                            ("subtitles-larger", "Larger", "Larger subtitles", true),
                        ]
                        .into_iter()
                        .map(|(id, text, said, larger)| {
                            match next_size(size, larger) {
                                Some(to) => small(id, text, said)
                                    .debug_selector(move || id.into())
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.size_subtitles(to, w, cx)
                                    }))
                                    .into_any_element(),
                                None => crate::ui::style::unavailable(
                                    id,
                                    text,
                                    if larger {
                                        "Already the largest"
                                    } else {
                                        "Already the smallest"
                                    },
                                )
                                .into_any_element(),
                            }
                        }),
                    ),
                );
        let offline = captions.prepared.as_ref().is_some_and(|p| p.offline);
        let mut sources = div().flex().flex_wrap().gap_2().child(
            small("load-subtitles", "Load file…", "Load subtitles from a file")
                .on_click(cx.listener(|this, _, window, cx| this.load_subtitle_file(window, cx))),
        );
        if !offline {
            sources = sources.child(
                small("find-subtitles", "Find online", "Find subtitles online")
                    .on_click(cx.listener(|this, _, _, cx| this.find_subtitles(cx))),
            );
        }
        let mut online = div().flex().flex_col().gap_2();
        // What went wrong and its way out come first, in sight.
        let mut trouble = None;
        if let Some(problem) = &captions.problem {
            // Others to choose from are named only when they are listed.
            let others = matches!(&captions.online, Online::Found(c) if c.len() > 1);
            let said: SharedString = if problem.retry.is_some() && others {
                format!("{} Try again, or choose others below.", problem.said).into()
            } else if problem.retry.is_some() {
                format!("{} Try again, or load a file.", problem.said).into()
            } else {
                problem.said.clone()
            };
            let mut actions = div().flex().flex_wrap().gap_2();
            if let Some(index) = problem.retry {
                actions = actions.child(
                    small(
                        "subtitles-retry",
                        "Try again",
                        "Download those subtitles again",
                    )
                    .debug_selector(|| "subtitles-retry".into())
                    .on_click(cx.listener(move |this, _, _, cx| this.use_candidate(index, cx))),
                );
            }
            let open = problem.open;
            if problem.detail.is_some() {
                actions = actions.child(
                    small(
                        "subtitles-problem-details",
                        if open { "Hide details" } else { "Details" },
                        "What the subtitle site said",
                    )
                    .debug_selector(|| "subtitles-problem-details".into())
                    .aria_expanded(open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(p) = this
                            .session
                            .as_mut()
                            .and_then(|s| s.captions.problem.as_mut())
                        {
                            p.open = !p.open;
                        }
                        cx.notify();
                    })),
                );
            }
            trouble = Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("subtitles-problem")
                            .debug_selector(|| "subtitles-problem".into())
                            .role(Role::Alert)
                            .aria_label(said.clone())
                            .text_color(rgb(0xff956b))
                            .child(said),
                    )
                    .child(actions)
                    .when_some(problem.detail.clone().filter(|_| open), |box_, detail| {
                        box_.child(
                            div()
                                .id("subtitles-problem-detail")
                                .role(Role::Paragraph)
                                .aria_label(SharedString::from(detail.clone()))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(detail),
                        )
                    }),
            );
        }
        // Said as it changes, for screen readers too.
        let said = |text: SharedString, color: u32| {
            div()
                .id("online-status")
                .debug_selector(|| "online-status".into())
                .role(Role::Status)
                .aria_label(text.clone())
                .text_color(rgb(color))
                .child(text)
        };
        match &captions.online {
            Online::Idle => {}
            Online::Searching => {
                online = online.child(motion::waiting(
                    "online-ring",
                    said("Searching…".into(), MUTED),
                    0xffffff,
                ))
            }
            Online::Fetching => {
                online = online.child(motion::waiting(
                    "online-ring",
                    said("Downloading…".into(), MUTED),
                    0xffffff,
                ))
            }
            Online::Failed(reason) => online = online.child(said(reason.clone().into(), 0xff956b)),
            Online::Found(candidates) => {
                let shown = candidates.len().min(12);
                let mut list = div()
                    .id("online-subtitles")
                    .role(Role::List)
                    .aria_label(SharedString::from(format!(
                        "{shown} subtitle{} found online",
                        if shown == 1 { "" } else { "s" }
                    )))
                    .flex()
                    .flex_col()
                    .gap_1();
                for (i, candidate) in candidates.iter().take(12).enumerate() {
                    let s = &candidate.subtitle;
                    let name = if s.release.is_empty() {
                        s.file_name.clone().unwrap_or_else(|| "Subtitles".into())
                    } else {
                        s.release.clone()
                    };
                    let text = format!(
                        "{} · {} · {}",
                        language_name(&s.language),
                        candidate
                            .providers
                            .iter()
                            .map(|p| display_name(p))
                            .collect::<Vec<_>>()
                            .join(" + "),
                        candidate.reasons.join(", ")
                    );
                    list = list.child(
                        button_style(false)
                            .id(SharedString::from(format!("online-{i}")))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!("Use {name}")))
                            .on_click(cx.listener(move |this, _, _, cx| this.use_candidate(i, cx)))
                            .flex()
                            .flex_col()
                            .child(div().truncate().child(name))
                            .child(div().text_xs().text_color(rgb(MUTED)).child(text)),
                    );
                }
                online = online.child(list);
                if candidates.iter().any(|c| {
                    c.providers
                        .contains(&torflix_providers::opensubtitles::NAME)
                }) {
                    online = online.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(OPENSUBTITLES_CREDIT),
                    );
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().h_px().bg(rgb(0x333142)))
            .children(trouble)
            .child(raised)
            .child(sized)
            .child(delay)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("More subtitles"),
            )
            .child(sources)
            .child(online)
    }
}
