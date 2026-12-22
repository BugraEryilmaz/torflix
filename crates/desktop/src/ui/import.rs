//! Adding a torrent and correcting a saved title. A magnet link or
//! `.torrent` file resolves on a worker. The viewer chooses one video file,
//! sees which subtitle sidecars come with it and confirms or edits the
//! provisional title. The same page renames any saved title and replaces a
//! torrent title's source while keeping its history.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, FocusHandle, KeyDownEvent, PathPromptOptions, Role, ScrollHandle,
    SharedString, Window, div, prelude::*, rgb,
};
use torflix_core::WorkId;
use torflix_core::policy::torrent::{sidecars, videos};
use torflix_store::Imported;
use torflix_torrent::{Cancel, Metainfo};

use crate::torrents;
use crate::ui::card::MUTED;
use crate::ui::field::{Field, Outcome};
use crate::ui::home::{Page, Retry, Shell, button_style};
use crate::ui::matching::Matching;
use crate::ui::settings::{choices, note, plain_chip as chip, section, setting};

/// What the page is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Add a new title.
    New,
    /// Rename a saved title and, for a torrent title, replace its source.
    Correct {
        work: WorkId,
        card: u64,
        title: String,
        torrent: bool,
    },
}

pub enum Stage {
    Idle,
    Resolving,
    Resolved {
        metainfo: Arc<Metainfo>,
        /// Playable files, largest first.
        videos: Vec<usize>,
        chosen: usize,
    },
}

pub struct ImportPage {
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    /// A magnet link.
    pub link: Field,
    pub title: Field,
    /// The viewer typed the title, so it is no longer provisional.
    pub title_edited: bool,
    pub target: Target,
    pub stage: Stage,
    pub status: SharedString,
    /// Ends the resolution in progress.
    pub cancel: Option<Cancel>,
    /// The link or file last opened, for Try again.
    pub asked: String,
    /// What was chosen before transfers were allowed: it opens once they are.
    pub(crate) waiting: Option<String>,
    /// What had the keys when it was opened: they move to what was found
    /// only if they are still there.
    from: Option<FocusHandle>,
    /// The film or series it is matched to.
    pub(crate) matching: Matching,
}

impl ImportPage {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            link: Field::new(cx.focus_handle(), 8192, false),
            title: Field::new(cx.focus_handle(), torflix_core::model::TITLE_MAX, false),
            title_edited: false,
            target: Target::New,
            stage: Stage::Idle,
            status: SharedString::default(),
            asked: String::new(),
            waiting: None,
            from: None,
            cancel: None,
            matching: Matching::new(cx),
        }
    }

    /// The keys are here as a torrent is opened.
    pub(crate) fn asked_from(&mut self, window: &Window, cx: &App) {
        self.from = window.focused(cx);
    }

    /// Stop any resolution and forget the page's state.
    fn reset(&mut self, target: Target) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.matching.reset();
        self.link.text.clear();
        self.title.text = match &target {
            Target::New => String::new(),
            Target::Correct { title, .. } => title.clone(),
        };
        self.title.select_all();
        self.title_edited = false;
        self.target = target;
        self.stage = Stage::Idle;
        self.status = SharedString::default();
    }
}

fn megabytes(bytes: u64) -> String {
    crate::ui::style::size(bytes)
}

impl Shell {
    /// Open the page to add a torrent.
    pub fn show_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_none() {
            return;
        }
        self.import.reset(Target::New);
        self.navigate(Page::Import);
        self.import.link.focus.focus(window, cx);
        cx.notify();
    }

    /// Open the page to correct the selected saved title.
    pub fn correct_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shelf) = self.shelves.get(self.current) else {
            return;
        };
        let Some(card) = shelf.works.get(shelf.selected) else {
            return;
        };
        let Some(work) = card.work else {
            self.notice = "Only saved titles can be corrected".into();
            cx.notify();
            return;
        };
        let target = Target::Correct {
            work,
            card: card.id,
            title: card.title.to_string(),
            torrent: matches!(
                card.source,
                Some(crate::ui::library::Source::Torrent { .. })
            ),
        };
        self.import.reset(target);
        self.navigate(Page::Import);
        self.import.title.focus.focus(window, cx);
        self.load_guess(false, window, cx);
        cx.notify();
    }

    /// Leave the page, stopping a resolution in progress.
    pub fn close_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cancel) = self.import.cancel.take() {
            cancel.cancel();
        }
        self.import.waiting = None;
        self.go_back(window, cx);
    }

    /// Resolve a magnet link or a `.torrent` file on a worker.
    pub fn resolve_input(&mut self, input: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = input.trim().to_owned();
        if input.is_empty() {
            self.import.status = "Paste a magnet link or choose a .torrent file".into();
            cx.notify();
            return;
        }
        if !input.starts_with("magnet:") && !crate::is_torrent(&input) {
            self.import.status = "That is not a magnet link".into();
            cx.notify();
            return;
        }
        if self.config.peers.is_empty() && !self.device.torrents_allowed {
            self.import.status = "Torrents are not allowed yet. Allow them below, and this one \
                                  opens."
                .into();
            self.import.waiting = Some(input);
            cx.notify();
            return;
        }
        self.import.waiting = None;
        if let Some(previous) = self.import.cancel.take() {
            previous.cancel();
        }
        let cancel = Cancel::new();
        self.import.cancel = Some(cancel.clone());
        self.import.asked = input.clone();
        self.import.asked_from(window, cx);
        self.import.stage = Stage::Resolving;
        self.import.status =
            "Finding the torrent's file list. A magnet link can take up to a minute.".into();
        let (config, device) = (self.config.clone(), self.device.clone());
        let (send, receive) = async_channel::bounded(1);
        let worker = cancel.clone();
        std::thread::spawn(move || {
            let _ = send.send_blocking(torrents::resolve(&input, &config, &device, &worker));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = receive.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                // A later resolution or leaving the page replaced this one.
                if !cancel.is_cancelled() {
                    shell.import.cancel = None;
                    shell.resolved(result, window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Cancel a resolution still looking for the torrent.
    pub(crate) fn stop_resolving(&mut self, status: &'static str) {
        if let Some(cancel) = self.import.cancel.take() {
            cancel.cancel();
            self.import.stage = Stage::Idle;
            self.import.status = status.into();
        }
    }

    /// Show what a resolution found.
    pub fn resolved(
        &mut self,
        result: Result<Metainfo, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.import.from.take();
        match result {
            Ok(metainfo) => {
                let found = videos(&metainfo.files);
                let Some(&chosen) = found.first() else {
                    self.import.stage = Stage::Idle;
                    self.import.status = "This torrent has no video Torflix can play.".into();
                    cx.notify();
                    return;
                };
                self.import.status = SharedString::default();
                self.import.stage = Stage::Resolved {
                    metainfo: Arc::new(metainfo),
                    videos: found,
                    chosen,
                };
                self.choose_file(chosen, cx);
                if from.is_none() || window.focused(cx) == from {
                    self.import.focus.focus(window, cx);
                }
            }
            Err(error) => {
                self.import.stage = Stage::Idle;
                self.import.status = SharedString::default();
                let lower = error.to_lowercase();
                let said = if lower.contains("timed out") || lower.contains("no peers") {
                    "Nobody answered for this torrent, so it is probably not shared any more. \
                     Try again later, or choose a .torrent file."
                } else if lower.contains("parse")
                    || lower.contains("invalid")
                    || lower.contains("bencode")
                {
                    "Torflix cannot read this torrent. Check that the whole magnet link was \
                     pasted, or choose another file."
                } else if lower.contains("dns")
                    || lower.contains("connect")
                    || lower.contains("network")
                {
                    "The torrent could not be reached. Check the connection and try again."
                } else {
                    "The torrent could not be opened. Try again, or choose a .torrent file."
                };
                let asked = self.import.asked.clone();
                self.fail(said.into(), Retry::Import(asked), error, cx);
            }
        }
        cx.notify();
    }

    /// Choose which video of the torrent to play.
    pub fn choose_file(&mut self, file: usize, cx: &mut Context<Self>) {
        let page = &mut self.import;
        let Stage::Resolved {
            metainfo, chosen, ..
        } = &mut page.stage
        else {
            return;
        };
        *chosen = file;
        if page.target == Target::New && !page.title_edited {
            page.title.text = torrents::suggested_title(metainfo, file);
            page.title.select_all();
        }
        cx.notify();
    }

    /// Add the chosen file to the library, or make it the corrected title's
    /// source.
    pub fn confirm_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = &self.import;
        let Stage::Resolved {
            metainfo, chosen, ..
        } = &page.stage
        else {
            return;
        };
        let Some(torrent) = torrents::chosen(metainfo, *chosen) else {
            return;
        };
        let provisional = !page.title_edited;
        let title = page.title.text.clone();
        match page.target.clone() {
            Target::New => {
                let reply = self
                    .store
                    .run(move |r| r.add_torrent(&torrent, &title, provisional));
                cx.spawn_in(window, async move |this, cx| {
                    let added = reply.await;
                    let _ = this.update_in(cx, |shell, window, cx| match added {
                        Ok(imported) => {
                            let work = imported.work();
                            shell.notice = match &imported {
                                Imported::Added(_) => format!("Added “{}”", work.title),
                                Imported::Existing(_) => {
                                    format!("Already in the library as “{}”", work.title)
                                }
                            }
                            .into();
                            let card = work.id.0 as u64;
                            shell.show_home(window, cx);
                            shell.refresh(Some(card), window, cx);
                        }
                        Err(e) => {
                            shell.import.status = SharedString::default();
                            shell.fail(
                                "It could not be added to the library. Try again.".into(),
                                Retry::SaveImport,
                                format!("{e:#}"),
                                cx,
                            );
                        }
                    });
                })
                .detach();
            }
            Target::Correct { work, card, .. } => {
                if self
                    .session
                    .as_ref()
                    .is_some_and(|session| session.card == card)
                {
                    self.import.status = "Stop playback before replacing its source".into();
                    cx.notify();
                    return;
                }
                let reply = self.store.run(move |r| r.replace_source(work, &torrent));
                cx.spawn_in(window, async move |this, cx| {
                    let replaced = reply.await;
                    let _ = this.update_in(cx, |shell, window, cx| match replaced {
                        Ok(work) => {
                            shell.notice =
                                format!("“{}” plays from the new source", work.title).into();
                            shell.show_home(window, cx);
                            shell.refresh(Some(card), window, cx);
                        }
                        Err(e) => {
                            shell.import.status = SharedString::default();
                            shell.fail(
                                "The new source could not be saved, so the title keeps the one \
                                 it has. Try again."
                                    .into(),
                                Retry::SaveImport,
                                format!("{e:#}"),
                                cx,
                            );
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Save the corrected title.
    pub fn save_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Target::Correct { work, card, .. } = self.import.target else {
            return;
        };
        let title = self.import.title.text.clone();
        if let Err(e) = torflix_core::model::work_title(&title) {
            self.import.status = e.into();
            cx.notify();
            return;
        }
        let reply = self.store.run(move |r| r.rename(work, &title));
        cx.spawn_in(window, async move |this, cx| {
            let renamed = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| match renamed {
                Ok(work) => {
                    if let Some(session) = shell.session.as_mut().filter(|s| s.card == card) {
                        session.title = work.title.clone().into();
                    }
                    shell.notice = format!("Renamed to “{}”", work.title).into();
                    shell.show_home(window, cx);
                    shell.refresh(Some(card), window, cx);
                }
                Err(e) => {
                    shell.import.status = SharedString::default();
                    shell.fail(
                        "The new title could not be saved. Try again.".into(),
                        Retry::SaveTitle,
                        format!("{e:#}"),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// Choose a `.torrent` file with the system file picker.
    fn pick_torrent_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open torrent".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.resolve_input(path.to_string_lossy().into_owned(), window, cx)
            });
        })
        .detach();
    }

    fn import_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.deferred {
            return;
        }
        if matches!(event.keystroke.key.as_str(), "escape" | "backspace") {
            self.close_import(window, cx);
        }
    }

    pub(crate) fn link_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.import.link.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.import.link.key(event, cx) {
            Outcome::Submit => {
                let input = self.import.link.text.clone();
                self.resolve_input(input, window, cx);
            }
            Outcome::Cancel => self.import.focus.focus(window, cx),
            Outcome::Changed => self.import.status = SharedString::default(),
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    pub(crate) fn title_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.import.title.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.import.title.key(event, cx) {
            Outcome::Submit => match self.import.target {
                Target::New => self.confirm_import(window, cx),
                Target::Correct { .. } => self.save_title(window, cx),
            },
            Outcome::Cancel => self.import.focus.focus(window, cx),
            Outcome::Changed => self.import.title_edited = true,
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    fn title_field(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.import
            .title
            .render("title-field", "Title", "Title", window)
            .on_key_down(cx.listener(Self::title_key))
            .on_click(cx.listener(|this, _, window, cx| {
                this.import.title.focus.focus(window, cx);
                cx.notify();
            }))
    }

    fn source_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let replacing = matches!(self.import.target, Target::Correct { .. });
        let link = self
            .import
            .link
            .render(
                "magnet-field",
                "Magnet link",
                "magnet:?xt=urn:btih:…",
                window,
            )
            .on_key_down(cx.listener(Self::link_key))
            .on_click(cx.listener(|this, _, window, cx| {
                this.import.link.focus.focus(window, cx);
                cx.notify();
            }));
        let resolving = matches!(self.import.stage, Stage::Resolving);
        let mut found = div().flex().flex_col().gap_4();
        if let Stage::Resolved {
            metainfo,
            videos,
            chosen,
        } = &self.import.stage
        {
            let mut files = choices().flex_col().items_start();
            for &index in videos {
                let file = &metainfo.files[index];
                files = files.child(
                    chip(
                        format!("file-{index}"),
                        format!("{}   ·   {}", file.path, megabytes(file.size)),
                        Role::RadioButton,
                        index == *chosen,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_file(index, cx))),
                );
            }
            let subtitles = sidecars(&metainfo.files, *chosen);
            let described = if subtitles.is_empty() {
                "No subtitle files come with it. Embedded tracks still play.".to_owned()
            } else {
                let languages: Vec<&str> = subtitles
                    .iter()
                    .map(|s| {
                        s.language
                            .as_deref()
                            .map_or("unknown", torflix_core::settings::language_name)
                    })
                    .collect();
                format!(
                    "{} subtitle {} load beside it: {}.",
                    subtitles.len(),
                    if subtitles.len() == 1 {
                        "file"
                    } else {
                        "files"
                    },
                    languages.join(", ")
                )
            };
            found = found
                .child(setting("Video file", files))
                .child(note("sidecar-note", described));
            if !replacing {
                found = found.child(setting("Title", self.title_field(window, cx))).child(note(
                    "title-note",
                    if self.import.title_edited {
                        "Your title. You can change it later with E on Home."
                    } else {
                        "Suggested from the release name. Edit it, or correct it later with E on Home."
                    },
                ));
            }
            found = found.child(
                button_style(true)
                    .id("confirm-import")
                    .role(Role::Button)
                    .aria_label(if replacing {
                        "Use this source"
                    } else {
                        "Add to library"
                    })
                    .flex_none()
                    .on_click(cx.listener(|this, _, w, cx| this.confirm_import(w, cx)))
                    .child(if replacing {
                        "Use this source"
                    } else {
                        "Add to library"
                    }),
            );
        }
        section(if replacing {
            "Replace the source"
        } else {
            "Torrent"
        })
        .child(note(
            "source-note",
            if replacing {
                "Choose another torrent for this title. Its history and watched state stay."
            } else {
                "Paste a magnet link and press Enter, or choose a .torrent file."
            },
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(link)
                .child(
                    button_style(false)
                        .id("resolve")
                        .role(Role::Button)
                        .aria_label("Open this link and list its videos")
                        .on_click(cx.listener(|this, _, w, cx| {
                            let input = this.import.link.text.clone();
                            this.resolve_input(input, w, cx)
                        }))
                        .child("Open link"),
                )
                .child(
                    button_style(false)
                        .id("choose-torrent")
                        .role(Role::Button)
                        .aria_label("Choose a .torrent file")
                        .on_click(cx.listener(|this, _, w, cx| this.pick_torrent_file(w, cx)))
                        .child("Choose a .torrent file"),
                )
                .when(resolving, |row| {
                    row.child(
                        button_style(false)
                            .id("cancel-resolve")
                            .role(Role::Button)
                            .aria_label("Stop looking")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stop_resolving("Stopped");
                                cx.notify();
                            }))
                            .child("Stop"),
                    )
                }),
        )
        .child(
            div()
                .id("import-status")
                .role(Role::Status)
                .aria_label(self.import.status.clone())
                .text_sm()
                .text_color(rgb(0xff956b))
                .child(if resolving {
                    crate::ui::motion::waiting("import-ring", self.import.status.clone(), 0xffffff)
                } else {
                    div().child(self.import.status.clone())
                }),
        )
        .child(found)
    }

    pub(crate) fn disclosure_section(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let allowed = self.device.torrents_allowed;
        let limits = |mbps: u32| {
            if mbps == 0 {
                "unlimited".to_owned()
            } else {
                format!("{mbps} Mbit/s")
            }
        };
        section("Peers")
            .child(note(
                "peer-note",
                format!(
                    "Torrent playback connects to other people's computers. They and the trackers \
                     see this computer's IP address and what it plays, and it uploads the pieces it \
                     has to them while the title plays. Transfers stop when playback stops and when \
                     Torflix quits. Downloads are {} and uploads {}; Settings changes both.",
                    limits(self.device.download_limit_mbps),
                    limits(self.device.upload_limit_mbps)
                ),
            ))
            // As wide as its words, and not a bar across the page.
            .child(
                div().flex().child(
                    chip(
                        "allow-torrents".into(),
                        "I understand. Allow torrent transfers".into(),
                        Role::CheckBox,
                        allowed,
                    )
                    .flex_none()
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.change_device(|d| d.torrents_allowed = !d.torrents_allowed, w, cx)
                    })),
                ),
            )
    }

    pub(crate) fn import_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let heading: SharedString = match &self.import.target {
            Target::New => "Add a torrent".into(),
            Target::Correct { title, .. } => format!("Correct “{title}”").into(),
        };
        let mut body = div().flex().flex_col().gap_6();
        if let Target::Correct { torrent, .. } = self.import.target {
            let field = self.title_field(window, cx);
            body = body.child(
                section("Title")
                    .child(note(
                        "rename-note",
                        "Every profile sees the corrected title.",
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(field)
                            .child(
                                button_style(true)
                                    .id("save-title")
                                    .role(Role::Button)
                                    .aria_label("Save title")
                                    .on_click(cx.listener(|this, _, w, cx| this.save_title(w, cx)))
                                    .child("Save title"),
                            ),
                    ),
            );
            body = body.child(self.match_section(window, cx));
            if !torrent {
                let Target::Correct { work, .. } = self.import.target else {
                    unreachable!("a correction")
                };
                body = body.child(
                    section("File")
                        .child(note(
                            "locate-note",
                            "Moved or renamed the file? Point the title at it again. Its \
                             history and watched state stay.",
                        ))
                        .child(
                            div().flex().child(
                                button_style(false)
                                    .id("locate-file")
                                    .role(Role::Button)
                                    .aria_label("Locate the file: choose where it is now")
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.locate_work(work, w, cx)
                                    }))
                                    .child("Locate the file…"),
                            ),
                        ),
                );
                body = body.child(
                    div()
                        .id("import-status")
                        .role(Role::Status)
                        .aria_label(self.import.status.clone())
                        .text_sm()
                        .text_color(rgb(0xff956b))
                        .child(self.import.status.clone()),
                );
                return self.import_frame(heading, body, window, cx);
            }
        }
        let source = self.source_section(window, cx);
        let disclosure = self.disclosure_section(cx);
        body = body.child(source).child(disclosure);
        self.import_frame(heading, body, window, cx)
    }

    fn import_frame(
        &mut self,
        heading: SharedString,
        body: gpui::Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("import")
            .key_context("Import")
            // Tab goes through the page's fields and buttons.
            .on_action(cx.listener(|_, _: &crate::ui::home::TabNext, window, cx| {
                window.focus_next(cx);
                cx.notify();
            }))
            .on_action(
                cx.listener(|_, _: &crate::ui::home::TabPrevious, window, cx| {
                    window.focus_prev(cx);
                    cx.notify();
                }),
            )
            .role(Role::Main)
            .aria_label(heading.clone())
            .track_focus(&self.import.focus)
            .on_key_down(cx.listener(Self::import_key))
            .size_full()
            .flex()
            .flex_col()
            .child(self.nav_bar(window, cx))
            .child(self.page_header("import", heading.clone(), SharedString::default(), cx))
            .child(
                div()
                    .id("import-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.import.scroll)
                    .p_6()
                    .text_color(rgb(0xf6f5ff))
                    .child(
                        body.child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child("Escape goes back."),
                        ),
                    ),
            )
            .into_any_element()
    }
}
