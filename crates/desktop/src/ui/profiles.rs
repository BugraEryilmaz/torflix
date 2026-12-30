//! “Who's watching?”: choose, switch, add or delete a profile. Arrows move
//! between profiles, Enter chooses, and Escape returns to Home.

use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, KeyDownEvent, Role, SharedString, Window,
    div, prelude::*, px, rgb,
};
use torflix_core::ProfileId;
use torflix_core::model::PROFILE_NAME_MAX;
use torflix_sync_client::{Client, Error};

use crate::downloads;
use crate::sync::{Command, credential_name};
use crate::ui::card::{MUTED, SURFACE};
use crate::ui::downloads::After;
use crate::ui::field::{Field, Outcome};
use crate::ui::home::{Page, Shell, button_style};
use crate::ui::library::load_active;
use crate::ui::style::{CAUTION, quiet};

/// Deleting a profile, step by step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Deleting {
    #[default]
    No,
    /// The next profile chosen is the one.
    Choosing,
    /// Once this is confirmed.
    Asked(ProfileId),
}

pub struct Picker {
    pub focus: FocusHandle,
    /// A profile, or `profiles.len()` for Add profile.
    pub selected: usize,
    /// The new profile's name, while adding one.
    pub name: Option<Field>,
    pub error: SharedString,
    /// What the computer said of that error, behind Details.
    pub detail: Option<SharedString>,
    pub detail_open: bool,
    /// The new profile is being saved.
    pub saving: bool,
    pub(crate) deleting: Deleting,
    /// The question's safe answer, which takes the keys when it is asked.
    keep_focus: FocusHandle,
    /// Many profiles, or large text: the page scrolls to the chosen one.
    scroll: gpui::ScrollHandle,
    tiles: crate::ui::discover::Rows,
}

/// A tile's side, and the room between two and around them all, in rems.
const TILE: f32 = 9.375;
const GAP: f32 = 1.;
const AROUND: f32 = 1.5;

/// How many tiles stand side by side in the window.
fn columns(window: &Window) -> usize {
    let room = window.viewport_size().width / window.rem_size() - 2. * AROUND;
    (((room + GAP) / (TILE + GAP)).floor() as usize).max(1)
}

/// How many rows `count` tiles take.
fn rows(count: usize, window: &Window) -> usize {
    count.div_ceil(columns(window))
}

/// The tile above or under tile `at` of `count`, in rows of `columns`: the
/// last row stands in the middle. `at` itself where there is none.
fn beside(at: usize, count: usize, columns: usize, down: bool) -> usize {
    let row = at / columns;
    let to = match down {
        true => row + 1,
        false if row == 0 => return at,
        false => row - 1,
    };
    if to * columns >= count {
        return at;
    }
    let length = |row: usize| (count - row * columns).min(columns);
    // Twice the distance from the middle, so half a tile counts.
    let middle = (2 * (at % columns) + 1) as isize - length(row) as isize;
    let place = (middle + length(to) as isize - 1) / 2;
    to * columns + place.clamp(0, length(to) as isize - 1) as usize
}

impl Picker {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            selected: 0,
            name: None,
            error: SharedString::default(),
            detail: None,
            detail_open: false,
            saving: false,
            deleting: Deleting::No,
            keep_focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            tiles: Default::default(),
        }
    }

    fn say(&mut self, error: impl Into<SharedString>, detail: Option<String>) {
        self.error = error.into();
        self.detail = detail.map(Into::into);
        self.detail_open = false;
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        match &self.name {
            Some(field) => field.focus.focus(window, cx),
            None => self.focus.focus(window, cx),
        }
    }
}

impl Shell {
    pub fn show_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Page::Profiles);
        self.picker.say("", None);
        self.picker.deleting = Deleting::No;
        self.picker.selected = self
            .profile
            .as_ref()
            .and_then(|active| self.profiles.iter().position(|p| p.id == active.id))
            .unwrap_or(0);
        if self.profiles.is_empty() {
            self.start_adding(window, cx);
        } else {
            self.picker.name = None;
            self.picker.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn start_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.selected = self.profiles.len();
        let field = Field::new(cx.focus_handle(), PROFILE_NAME_MAX, false);
        field.focus.focus(window, cx);
        self.picker.name = Some(field);
        cx.notify();
    }

    fn stop_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.name = None;
        self.picker.say("", None);
        self.picker.selected = self.picker.selected.min(self.profiles.len());
        self.picker.focus(window, cx);
        cx.notify();
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.selected = index;
        match self.profiles.get(index) {
            Some(profile) => {
                let id = profile.id;
                match self.picker.deleting {
                    Deleting::No => self.switch_profile(id, window, cx),
                    _ => self.ask_to_delete(id, window, cx),
                }
            }
            None => self.start_adding(window, cx),
        }
    }

    /// Create the profile being named, then enter a code from another
    /// device to go on with its history.
    fn create_synced_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.create_profile_then(true, window, cx);
    }

    pub(crate) fn create_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.create_profile_then(false, window, cx);
    }

    fn create_profile_then(&mut self, sync: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.picker.name.as_ref().filter(|_| !self.picker.saving) else {
            return;
        };
        let name = match torflix_core::model::profile_name(&field.text) {
            Ok(name) => name,
            Err(error) => {
                self.picker.say(error, None);
                cx.notify();
                return;
            }
        };
        if self.session.is_some() {
            self.picker
                .say("Stop playback before adding a profile", None);
            cx.notify();
            return;
        }
        if (self.profiles.iter()).any(|p| p.name.eq_ignore_ascii_case(&name)) {
            self.picker
                .say(format!("There is a profile named {name} already"), None);
            cx.notify();
            return;
        }
        self.picker.say("", None);
        self.picker.saving = true;
        cx.notify();
        let reply = self.store.run(move |r| {
            let profile = r.create_profile(&name)?;
            load_active(r, profile, false)
        });
        cx.spawn_in(window, async move |this, cx| {
            let created = reply.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.picker.saving = false;
                match created {
                    Ok(active) => {
                        shell.picker.name = None;
                        shell.apply_active(active, None, window, cx);
                        if sync {
                            shell.enter_sync_code(window, cx);
                        }
                    }
                    Err(e) => {
                        log::warn!("Cannot create a profile: {e:#}");
                        let said = "The profile could not be saved on this computer.";
                        shell.picker.say(said, Some(format!("{e:#}")));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// The profiles, and Add profile unless one is to be deleted.
    fn tiles(&self) -> usize {
        self.profiles.len() + usize::from(self.picker.deleting == Deleting::No)
    }

    /// Ask which profile to delete, if there is a choice.
    fn start_deleting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.say("", None);
        if let [only] = self.profiles.as_slice() {
            return self.ask_to_delete(only.id, window, cx);
        }
        self.picker.deleting = Deleting::Choosing;
        self.picker.selected = self.picker.selected.min(self.profiles.len() - 1);
        self.picker.focus(window, cx);
        cx.notify();
    }

    fn ask_to_delete(&mut self, id: ProfileId, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.say("", None);
        self.picker.deleting = Deleting::Asked(id);
        self.picker.keep_focus.focus(window, cx);
        cx.notify();
    }

    fn stop_deleting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.say("", None);
        self.picker.deleting = Deleting::No;
        self.picker.focus(window, cx);
        cx.notify();
    }

    /// Delete a profile with its history, lists, settings and the downloads
    /// nobody else keeps. The devices it syncs with keep theirs.
    pub(crate) fn delete_profile(
        &mut self,
        id: ProfileId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_some() {
            self.picker
                .say("Stop playback before deleting a profile", None);
            cx.notify();
            return;
        }
        self.stop_deleting(window, cx);
        // Whoever stops the running one lets go of it.
        let stopping = self.downloads.running_for(id);
        if stopping.is_some() {
            let (delete, profile) = (true, id);
            self.stop_job(After::Remove { delete, profile }, cx);
        }
        let reply = self.store.run(move |r| {
            let link = r.sync_link(id)?;
            Ok((link, downloads::delete_profile(r, id, stopping)?))
        });
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let (link, gone) = match reply.await {
                Ok(deleted) => deleted,
                Err(e) => {
                    let _ = this.update(cx, |shell, cx| {
                        log::warn!("Cannot delete a profile: {e:#}");
                        let said = "The profile could not be deleted.";
                        shell.picker.say(said, Some(format!("{e:#}")));
                        cx.notify();
                    });
                    return;
                }
            };
            let client = this.update_in(cx, |shell, window, cx| {
                shell.profile_gone(id, window, cx);
                let link = link?;
                let name = credential_name(&link.space, link.device);
                let key = shell.credentials.get(&name);
                let _ = shell.credentials.delete(&name);
                shell.sync_command(Command::Credential(id, None));
                Some((Client::new(&link.server, Some(key?)), link.device))
            });
            let client = client.ok().flatten();
            let left = executor.spawn(async move {
                let mut left = Vec::new();
                let stay = gone.iter().filter(|download| {
                    let deleted = downloads::delete_files(download);
                    let deleted = deleted.inspect_err(|e| log::warn!("{e}"));
                    deleted.is_err()
                });
                if stay.count() > 0 {
                    left.push("Some of its downloaded files could not be deleted.");
                }
                if let Some((client, device)) = client
                    && let Err(e) = client.and_then(|client| client.revoke(device))
                    && !matches!(e, Error::Revoked)
                {
                    log::warn!("The sync server still lists this computer: {e}");
                    left.push(
                        "The sync server could not be told: remove this computer under Devices \
                         on another of your devices.",
                    );
                }
                left
            });
            let left = left.await;
            let _ = this.update(cx, |shell, cx| {
                if !left.is_empty() {
                    shell.report(format!("The profile is deleted. {}", left.join(" ")), cx);
                }
            });
        })
        .detach();
    }

    /// The store has this profile no more.
    fn profile_gone(&mut self, id: ProfileId, window: &mut Window, cx: &mut Context<Self>) {
        self.profiles.retain(|p| p.id != id);
        if self.active_profile() == Some(id) {
            self.profile = None;
            self.settings = Default::default();
            if let Some(background) = &self.background {
                background.set_profile(None);
            }
            // No page of its is left to go back to.
            self.show_profiles(window, cx);
        }
        self.picker.selected = self.picker.selected.min(self.profiles.len());
        self.background(crate::background::Command::Reconcile);
        self.reload_downloads(cx);
        cx.notify();
    }

    fn picker_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.deferred {
            return;
        }
        let count = self.tiles();
        match event.keystroke.key.as_str() {
            "left" => self.picker.selected = self.picker.selected.saturating_sub(1),
            "right" => self.picker.selected = (self.picker.selected + 1).min(count - 1),
            "up" | "down" if rows(count, window) > 1 => {
                let down = event.keystroke.key == "down";
                self.picker.selected = beside(self.picker.selected, count, columns(window), down);
            }
            "home" => self.picker.selected = 0,
            "end" => self.picker.selected = count - 1,
            // A focused button presses itself.
            "enter" | "space" if !self.picker.focus.is_focused(window) => return,
            "enter" | "space" => self.choose(self.picker.selected, window, cx),
            "escape" if self.picker.deleting != Deleting::No => self.stop_deleting(window, cx),
            "delete" | "backspace" if self.picker.name.is_none() && !self.profiles.is_empty() => {
                match self.profiles.get(self.picker.selected) {
                    Some(profile) => self.ask_to_delete(profile.id, window, cx),
                    None => return,
                }
            }
            "escape" if self.profile.is_some() => self.go_back(window, cx),
            _ => return,
        }
        let picker = &self.picker;
        picker.tiles.show(&picker.scroll, picker.selected);
        cx.notify();
    }

    pub(crate) fn name_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = &mut self.picker.name else {
            return;
        };
        if field.defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match field.key(event, cx) {
            Outcome::Submit => self.create_profile(window, cx),
            Outcome::Cancel if self.profiles.is_empty() => {}
            Outcome::Cancel => self.stop_adding(window, cx),
            Outcome::Changed => {
                self.picker.say("", None);
                cx.notify();
            }
            Outcome::Ignored => {}
        }
    }

    /// The way to delete a profile, under the profiles, and what it asks.
    fn delete_section(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.profiles.is_empty() || self.picker.name.is_some() {
            return None;
        }
        let keep = button_style(false)
            .id("profile-keep")
            .debug_selector(|| "profile-keep".into())
            .role(Role::Button)
            .aria_label("Keep every profile")
            .on_click(cx.listener(|this, _, window, cx| this.stop_deleting(window, cx)));
        let asked = match self.picker.deleting {
            Deleting::No => {
                let start = quiet("profile-delete", "Delete a profile")
                    .debug_selector(|| "profile-delete".into())
                    .text_sm()
                    .on_click(cx.listener(|this, _, window, cx| this.start_deleting(window, cx)));
                return Some(self.with_error(start.into_any_element()));
            }
            Deleting::Choosing => return Some(keep.child("Cancel").into_any_element()),
            Deleting::Asked(id) => self.profiles.iter().find(|p| p.id == id)?,
        };
        let (id, name) = (asked.id, asked.name.clone());
        let question = format!(
            "Delete {name}? Its history, lists, ratings and settings go, and the downloads no \
             other profile keeps. This cannot be undone. Other devices it syncs with keep theirs."
        );
        let yes = format!("Delete {name}");
        let answers = div()
            .flex()
            .gap_2()
            .child(
                button_style(false)
                    .id("profile-delete-yes")
                    .debug_selector(|| "profile-delete-yes".into())
                    .role(Role::Button)
                    .aria_label(SharedString::from(yes.clone()))
                    .text_color(rgb(CAUTION))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.delete_profile(id, window, cx)),
                    )
                    .child(yes),
            )
            .child(keep.track_focus(&self.picker.keep_focus).child("Keep it"));
        let asked = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(
                div()
                    .id("profile-delete-question")
                    .role(Role::Alert)
                    .aria_label(SharedString::from(question.clone()))
                    .max_w(px(520.))
                    .text_sm()
                    .text_center()
                    .child(question),
            )
            .child(answers);
        Some(self.with_error(asked.into_any_element()))
    }

    /// `part` with what went wrong under it.
    fn with_error(&self, part: AnyElement) -> AnyElement {
        let error = self.picker.error.clone();
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .child(part)
            .when(!error.is_empty(), |column| {
                column.child(
                    div()
                        .id("profile-delete-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .text_sm()
                        .text_color(rgb(CAUTION))
                        .child(error),
                )
            })
            .into_any_element()
    }

    pub(crate) fn profiles_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.picker.focus.is_focused(window);
        let count = self.tiles();
        let active = self.profile.as_ref().map(|p| p.id);
        let tile = |id: usize, selected: bool| {
            div()
                .id(("profile", id))
                .debug_selector(move || format!("profile-tile-{id}"))
                .role(Role::ListBoxOption)
                .aria_selected(selected)
                // The list keeps the keys; the chosen tile is what a screen
                // reader names, as on Home's shelves.
                .when(selected, |tile| tile.aria_active_descendant())
                .aria_position_in_set(id + 1)
                .aria_size_of_set(count)
                // In rems: larger text keeps the name in view.
                .size(gpui::rems(TILE))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .p_3()
                .rounded_lg()
                .cursor_pointer()
                .bg(rgb(SURFACE))
                .border_2()
                .border_color(rgb(if selected && focused {
                    crate::ui::style::FOCUS
                } else if selected {
                    0x6b6a80
                } else {
                    SURFACE
                }))
                .hover(|s| s.bg(rgb(0x2a2940)))
        };
        let room = window.rem_size() * TILE - px(28.);
        let mut tiles = Vec::with_capacity(count);
        for (i, profile) in self.profiles.iter().enumerate() {
            let selected = self.picker.selected == i;
            let current = active == Some(profile.id);
            let initial: String = profile.name.chars().take(1).collect();
            let label = if current {
                format!("{}, current profile", profile.name)
            } else {
                profile.name.clone()
            };
            let name = SharedString::from(profile.name.clone());
            let size = window.rem_size();
            let short = crate::ui::card::fit(name.clone(), size, FontWeight::NORMAL, room, window);
            // One cut short is whole on the tile with the keys or the
            // pointer: two can begin alike.
            let whole = (short != name).then_some(name);
            tiles.push(
                tile(i, selected)
                    .group(SharedString::from(format!("profile-{i}")))
                    .relative()
                    .overflow_hidden()
                    .aria_label(SharedString::from(label))
                    .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx)))
                    .child(
                        div()
                            .flex_none()
                            .size(gpui::rems(4.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(0x3d2a5c + (i as u32 % 5) * 0x0a1405))
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .child(initial.to_uppercase()),
                    )
                    .child(div().max_w_full().truncate().child(short))
                    .when(current, |t| {
                        t.child(div().text_xs().text_color(rgb(MUTED)).child("Current"))
                    })
                    .when_some(whole, |t, name| {
                        t.child(
                            div()
                                .debug_selector(move || format!("profile-full-{i}"))
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .p_2()
                                .text_center()
                                .bg(rgb(SURFACE))
                                .opacity(if selected { 1. } else { 0. })
                                .group_hover(SharedString::from(format!("profile-{i}")), |s| {
                                    s.opacity(1.)
                                })
                                .child(div().w_full().line_clamp(5).child(name)),
                        )
                    }),
            );
        }
        let adding = self.profiles.len();
        if count > adding {
            tiles.push(
                tile(adding, self.picker.selected == adding)
                    .aria_label("Add profile")
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.choose(adding, window, cx)),
                    )
                    .child(div().text_3xl().text_color(rgb(MUTED)).child("+"))
                    .child("Add profile"),
            );
        }
        let delete = self.delete_section(cx);
        let form = self.picker.name.as_ref().map(|field| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            field
                                .render("profile-name", "New profile name", "Name", window)
                                .on_key_down(cx.listener(Self::name_key)),
                        )
                        .child(
                            button_style(true)
                                .id("create-profile")
                                .role(Role::Button)
                                .debug_selector(|| "create-profile".into())
                                .aria_label(match self.picker.detail.is_some() {
                                    true => "Try again to create the profile",
                                    false => "Create profile",
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.create_profile(window, cx)
                                }))
                                .child(match self.picker.detail.is_some() {
                                    true => "Try again",
                                    false => "Create",
                                }),
                        )
                        .child(
                            button_style(false)
                                .id("create-synced-profile")
                                .role(Role::Button)
                                .debug_selector(|| "create-synced-profile".into())
                                .aria_label("Create profile and enter a sync code")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.create_synced_profile(window, cx)
                                }))
                                .child("I have a sync code"),
                        )
                        .when(!self.profiles.is_empty(), |row| {
                            row.child(
                                button_style(false)
                                    .id("cancel-profile")
                                    .role(Role::Button)
                                    .aria_label("Cancel adding a profile")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.stop_adding(window, cx)
                                    }))
                                    .child("Cancel"),
                            )
                        }),
                )
                .when(self.picker.saving, |form| {
                    form.child(
                        crate::ui::motion::waiting(
                            "profile-ring",
                            "Creating the profile…",
                            0xffffff,
                        )
                        .id("profile-saving")
                        .debug_selector(|| "profile-saving".into())
                        .role(Role::Status)
                        .aria_label("Creating the profile")
                        .text_sm(),
                    )
                })
                .when(!self.picker.error.is_empty(), |form| {
                    let open = self.picker.detail_open;
                    form.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("profile-error")
                                    .role(Role::Alert)
                                    .aria_label(self.picker.error.clone())
                                    .text_sm()
                                    .text_color(rgb(0xff956b))
                                    .child(self.picker.error.clone()),
                            )
                            .when(self.picker.detail.is_some(), |row| {
                                row.child(
                                    crate::ui::style::quiet(
                                        "profile-details",
                                        if open { "Hide details" } else { "Details" },
                                    )
                                    .debug_selector(|| "profile-details".into())
                                    .text_sm()
                                    .aria_expanded(open)
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.picker.detail_open = !this.picker.detail_open;
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
                    .children(self.picker.detail.clone().filter(|_| open).map(|detail| {
                        div()
                            .id("profile-error-detail")
                            .role(Role::Paragraph)
                            .aria_label(detail.clone())
                            .max_w(px(520.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(detail)
                    }))
                })
        });
        let in_rows = rows(count, window) > 1;
        let heading = match self.picker.deleting {
            Deleting::Choosing => "Which profile do you want to delete?",
            _ => "Who's watching?",
        };
        let hint = if self.picker.deleting != Deleting::No {
            "Esc keeps every profile"
        } else if self.profiles.is_empty() {
            "Profiles keep separate history and playback settings. Name the first one."
        } else if self.profile.is_some() {
            match in_rows {
                true => "Arrows choose · Enter open · Esc back to Home",
                false => "← → choose · Enter open · Esc back to Home",
            }
        } else if in_rows {
            "Arrows choose · Enter open"
        } else {
            "← → choose · Enter open"
        };
        div()
            .id("profiles")
            .key_context("Profiles")
            // Tab goes through the name field and its buttons.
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
            .aria_label("Profiles")
            .track_focus(&self.picker.focus)
            .on_key_down(cx.listener(Self::picker_key))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.picker.scroll)
            .child(
                div()
                    .min_h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_6()
                    .p_6()
                    .child(
                        div()
                            .id("profiles-heading")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label(heading)
                            .text_3xl()
                            .font_weight(FontWeight::BOLD)
                            .child(heading),
                    )
                    .child(
                        div()
                            .on_children_prepainted(self.picker.tiles.record())
                            .id("profile-list")
                            .role(Role::ListBox)
                            .aria_label("Profiles")
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .gap_4()
                            .children(tiles),
                    )
                    .children(form)
                    .children(delete)
                    .child(div().text_sm().text_color(rgb(MUTED)).child(hint)),
            )
            .into_any_element()
    }
}
