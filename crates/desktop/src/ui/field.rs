//! A single-line text field for names, keys, addresses and searches. It
//! edits as an OS text box does: the caret moves by character or word,
//! Shift extends a selection, and cut, copy and paste go through the
//! clipboard. A secret field shows dots and never copies or cuts. No IME
//! composition yet.

use gpui::{
    App, ClipboardItem, ElementId, FocusHandle, KeyDownEvent, Role, SharedString, Window, div,
    prelude::*, px, rgb, rgba,
};

use crate::ui::card::{ACCENT, MUTED};

fn caret() -> gpui::Div {
    div().flex_none().w(px(2.)).h(px(18.)).bg(rgb(ACCENT))
}

pub enum Outcome {
    Submit,
    Cancel,
    Changed,
    Ignored,
}

pub struct Field {
    pub text: String,
    pub focus: FocusHandle,
    /// Shown as dots: provider keys and passwords.
    pub secret: bool,
    max: usize,
    /// The caret, in bytes, and the other end of the selection, if any.
    /// Both belong to the text as it was when last edited here: text set
    /// from outside puts the caret at its end.
    caret: usize,
    anchor: Option<usize>,
    edited: String,
}

impl Field {
    pub fn new(focus: FocusHandle, max: usize, secret: bool) -> Self {
        Self {
            text: String::new(),
            // Tab reaches every field.
            focus: focus.tab_stop(true),
            secret,
            max,
            caret: 0,
            anchor: None,
            edited: String::new(),
        }
    }

    /// The caret and the selection's other end, for the text as it is now.
    fn ends(&self) -> (usize, Option<usize>) {
        if self.edited != self.text {
            (self.text.len(), None)
        } else {
            (self.caret, self.anchor.filter(|a| *a != self.caret))
        }
    }

    /// The selected range, in bytes, if any.
    fn selection(&self) -> Option<std::ops::Range<usize>> {
        let (caret, anchor) = self.ends();
        anchor.map(|a| a.min(caret)..a.max(caret))
    }

    fn settle(&mut self, caret: usize, anchor: Option<usize>) {
        self.caret = caret;
        self.anchor = anchor.filter(|a| *a != caret);
        self.edited = self.text.clone();
    }

    /// Replace the selection, or insert at the caret.
    fn insert(&mut self, typed: &str) -> bool {
        let (caret, _) = self.ends();
        let range = self.selection().unwrap_or(caret..caret);
        let kept = self.text.chars().count() - self.text[range.clone()].chars().count();
        let room = self.max.saturating_sub(kept);
        let typed: String = typed
            .chars()
            .filter(|c| !c.is_control())
            .take(room)
            .collect();
        if typed.is_empty() && range.is_empty() {
            return false;
        }
        self.text.replace_range(range.clone(), &typed);
        self.settle(range.start + typed.len(), None);
        true
    }

    fn remove(&mut self, range: std::ops::Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        self.text.replace_range(range.clone(), "");
        self.settle(range.start, None);
        true
    }

    fn before(&self, at: usize, word: bool) -> usize {
        let head = &self.text[..at];
        if !word {
            return head.char_indices().last().map_or(0, |(i, _)| i);
        }
        let trimmed = head.trim_end_matches(|c: char| !c.is_alphanumeric());
        trimmed
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_alphanumeric())
            .map_or(0, |(i, c)| i + c.len_utf8())
    }

    fn after(&self, at: usize, word: bool) -> usize {
        let tail = &self.text[at..];
        if !word {
            return tail.chars().next().map_or(at, |c| at + c.len_utf8());
        }
        let skipped = tail.len()
            - tail
                .trim_start_matches(|c: char| !c.is_alphanumeric())
                .len();
        let rest = &tail[skipped..];
        let word = rest
            .char_indices()
            .find(|(_, c)| !c.is_alphanumeric())
            .map_or(rest.len(), |(i, _)| i);
        at + skipped + word
    }

    /// Move the caret to `to`, extending the selection when `extend`.
    fn go(&mut self, to: usize, extend: bool) -> Outcome {
        let (caret, anchor) = self.ends();
        let anchor = if extend { anchor.or(Some(caret)) } else { None };
        self.settle(to, anchor);
        Outcome::Changed
    }

    pub fn key(&mut self, event: &KeyDownEvent, cx: &mut App) -> Outcome {
        let keystroke = &event.keystroke;
        let command = keystroke.modifiers.control || keystroke.modifiers.platform;
        // Word moves: Ctrl on Windows, Option on macOS.
        let word = keystroke.modifiers.control || keystroke.modifiers.alt;
        let shift = keystroke.modifiers.shift;
        let (caret, _) = self.ends();
        let selected = self.selection();
        match keystroke.key.as_str() {
            "enter" => Outcome::Submit,
            "escape" => Outcome::Cancel,
            "left" => match (&selected, shift) {
                (Some(range), false) if !word => self.go(range.start, false),
                _ => self.go(self.before(caret, word), shift),
            },
            "right" => match (&selected, shift) {
                (Some(range), false) if !word => self.go(range.end, false),
                _ => self.go(self.after(caret, word), shift),
            },
            // Cmd+arrows on macOS go to the ends, as Home and End do.
            "home" => self.go(0, shift),
            "end" => self.go(self.text.len(), shift),
            "up" | "down" if keystroke.modifiers.platform => {
                let to = if keystroke.key == "up" {
                    0
                } else {
                    self.text.len()
                };
                self.go(to, shift)
            }
            "backspace" => {
                let range = selected.unwrap_or_else(|| {
                    if keystroke.modifiers.platform {
                        0..caret
                    } else {
                        self.before(caret, word)..caret
                    }
                });
                if self.remove(range) {
                    Outcome::Changed
                } else {
                    Outcome::Ignored
                }
            }
            "delete" => {
                let range = selected.unwrap_or_else(|| caret..self.after(caret, word));
                if self.remove(range) {
                    Outcome::Changed
                } else {
                    Outcome::Ignored
                }
            }
            "a" if command => self.go_all(),
            "c" if command => {
                if let Some(range) = selected.filter(|_| !self.secret) {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.text[range].to_owned()));
                }
                Outcome::Ignored
            }
            "x" if command => match selected.filter(|_| !self.secret) {
                Some(range) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.text[range.clone()].to_owned(),
                    ));
                    self.remove(range);
                    Outcome::Changed
                }
                None => Outcome::Ignored,
            },
            "v" if command => {
                let pasted = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                let line = pasted.lines().next().unwrap_or_default().trim().to_owned();
                if self.insert(&line) {
                    Outcome::Changed
                } else {
                    Outcome::Ignored
                }
            }
            _ if command || keystroke.modifiers.alt => Outcome::Ignored,
            _ => match keystroke.key_char.clone() {
                Some(typed) if self.insert(&typed) => Outcome::Changed,
                _ => Outcome::Ignored,
            },
        }
    }

    fn go_all(&mut self) -> Outcome {
        self.select_all();
        Outcome::Changed
    }

    /// Select the whole text, so typing replaces it: for a field filled in
    /// for the viewer to correct.
    pub fn select_all(&mut self) {
        self.settle(self.text.len(), Some(0));
    }

    pub fn render(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        placeholder: &str,
        window: &Window,
    ) -> gpui::Stateful<gpui::Div> {
        let focused = self.focus.is_focused(window);
        // What is shown, and where the caret and selection fall in it.
        let shown: String = if self.secret {
            "•".repeat(self.text.chars().count())
        } else {
            self.text.clone()
        };
        let at = |byte: usize| -> usize {
            if self.secret {
                self.text[..byte].chars().count() * '•'.len_utf8()
            } else {
                byte
            }
        };
        let (caret_at, _) = self.ends();
        let caret_at = at(caret_at);
        let selected = self.selection().map(|r| at(r.start)..at(r.end));
        let empty = shown.is_empty();
        let piece = |text: &str| div().flex_none().whitespace_nowrap().child(text.to_owned());
        // Text too long for the box gives way on the side away from the
        // caret, which stays in sight.
        let before = |text: &str| {
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .justify_end()
                .child(piece(text))
        };
        let after = |text: &str| {
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .child(piece(text))
        };
        let mut line = div().flex().items_center().min_w_0().overflow_hidden();
        if empty {
            line = line
                .when(focused, |line| line.child(caret()))
                .child(div().text_color(rgb(MUTED)).child(placeholder.to_owned()));
        } else if let Some(range) = selected.filter(|_| focused) {
            line = line
                .child(before(&shown[..range.start]))
                .when(caret_at == range.start, |line| line.child(caret()))
                .child(
                    div()
                        .flex_initial()
                        .min_w_0()
                        .overflow_hidden()
                        .bg(rgba(0xff602d66))
                        .child(piece(&shown[range.clone()])),
                )
                .when(caret_at == range.end, |line| line.child(caret()))
                .child(after(&shown[range.end..]));
        } else if focused {
            line = line
                .child(before(&shown[..caret_at]))
                .child(caret())
                .child(after(&shown[caret_at..]));
        } else {
            line = line.child(div().truncate().child(shown.clone()));
        }
        div()
            .id(id)
            .track_focus(&self.focus)
            .role(Role::TextInput)
            .aria_label(SharedString::from(label.to_owned()))
            .aria_placeholder(SharedString::from(placeholder.to_owned()))
            .when(!self.secret, |field| {
                field.aria_value(SharedString::from(self.text.clone()))
            })
            .min_w(px(280.))
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(if focused { ACCENT } else { 0x3a3950 }))
            .bg(rgb(0x1b1a2a))
            .cursor_text()
            .flex()
            .items_center()
            .overflow_hidden()
            .child(line)
    }
}
