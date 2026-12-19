//! A single-line text field for names, keys, addresses and searches. It
//! edits as an OS text box does: the caret moves by character or word,
//! Shift extends a selection, and cut, copy and paste go through the
//! clipboard. The pointer places the caret, Shift+click and dragging
//! select, a double click selects a word and a triple click everything. A
//! secret field shows dots and never copies or cuts. Ctrl+Z (Cmd+Z)
//! undoes an edit and Ctrl+Y or Ctrl+Shift+Z (Cmd+Shift+Z) redoes it;
//! typing a word is one edit. No IME composition yet.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, ClipboardItem, ElementId, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, Role, SharedString, StyledText, TextLayout, Window, div,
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
    /// Shown, but its value stays out of the accessibility tree: a
    /// pairing code.
    private: bool,
    max: usize,
    /// Shared with the pointer handlers of the field as drawn.
    cursor: Rc<RefCell<Cursor>>,
    history: History,
}

/// What Undo and Redo go back and forth through: the text and caret
/// before each edit, for the text as this field last left it.
#[derive(Default)]
struct History {
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    /// The text after the last edit here. Text set from outside starts
    /// a new history.
    after: String,
    /// The last edit typed a letter: the next one joins it.
    typing: bool,
}

/// The caret, in bytes, and the other end of the selection, if any. Both
/// belong to the text as it was when last edited here: text set from
/// outside puts the caret at its end.
#[derive(Default)]
struct Cursor {
    caret: usize,
    anchor: Option<usize>,
    edited: String,
}

/// Where a word starts, at or before `at`.
fn word_start(text: &str, at: usize) -> usize {
    let trimmed = text[..at].trim_end_matches(|c: char| !c.is_alphanumeric());
    trimmed
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_alphanumeric())
        .map_or(0, |(i, c)| i + c.len_utf8())
}

/// Where a word ends, at or after `at`.
fn word_end(text: &str, at: usize) -> usize {
    let tail = &text[at..];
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

/// The text's byte offset under `position`, from the drawn pieces: each is
/// a run of the shown text starting at a shown byte offset.
fn shown_at(pieces: &[(usize, TextLayout)], end: usize, position: Point<Pixels>) -> usize {
    for (offset, layout) in pieces {
        let bounds = layout.bounds();
        if position.x < bounds.right() {
            let x = position.x.max(bounds.left());
            let inside = gpui::point(x, bounds.center().y);
            return offset
                + match layout.index_for_position(inside) {
                    Ok(i) | Err(i) => i,
                };
        }
    }
    end
}

impl Field {
    pub fn new(focus: FocusHandle, max: usize, secret: bool) -> Self {
        Self {
            text: String::new(),
            // Tab reaches every field.
            focus: focus.tab_stop(true),
            secret,
            private: false,
            max,
            cursor: Rc::default(),
            history: History::default(),
        }
    }

    /// Keep the value out of the accessibility tree, which says only how
    /// long it is.
    pub fn private(mut self) -> Self {
        self.private = true;
        self
    }

    /// The caret and the selection's other end, for the text as it is now.
    fn ends(&self) -> (usize, Option<usize>) {
        let cursor = self.cursor.borrow();
        if cursor.edited != self.text {
            (self.text.len(), None)
        } else {
            (cursor.caret, cursor.anchor.filter(|a| *a != cursor.caret))
        }
    }

    /// The selected range, in bytes, if any.
    fn selection(&self) -> Option<std::ops::Range<usize>> {
        let (caret, anchor) = self.ends();
        anchor.map(|a| a.min(caret)..a.max(caret))
    }

    fn settle(&mut self, caret: usize, anchor: Option<usize>) {
        *self.cursor.borrow_mut() = Cursor {
            caret,
            anchor: anchor.filter(|a| *a != caret),
            edited: self.text.clone(),
        };
    }

    /// Note the text before an edit, for Undo. Letters typed in a row
    /// are one edit.
    fn remember(&mut self, typing: bool, joinable: bool) {
        if self.history.after != self.text {
            self.history = History::default();
        }
        let joins = typing && joinable && self.history.typing && !self.history.undo.is_empty();
        if !joins {
            let (caret, _) = self.ends();
            self.history.undo.push((self.text.clone(), caret));
            if self.history.undo.len() > 100 {
                self.history.undo.remove(0);
            }
        }
        self.history.redo.clear();
        self.history.typing = typing;
    }

    /// The edit just made, for Undo.
    fn edited(&mut self) {
        self.history.after = self.text.clone();
    }

    /// Undo (`back`) or redo the last edit.
    fn travel(&mut self, back: bool) -> Outcome {
        if self.history.after != self.text {
            self.history = History::default();
        }
        let (now, _) = self.ends();
        let (from, to) = if back {
            (&mut self.history.undo, &mut self.history.redo)
        } else {
            (&mut self.history.redo, &mut self.history.undo)
        };
        let Some((text, caret)) = from.pop() else {
            return Outcome::Ignored;
        };
        to.push((std::mem::replace(&mut self.text, text), now));
        self.history.typing = false;
        self.settle(caret.min(self.text.len()), None);
        self.edited();
        Outcome::Changed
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
        // Letters typed in a row are one edit; one typed over a
        // selection starts it.
        let letter = typed.chars().all(|c| c.is_alphanumeric());
        self.remember(letter, range.is_empty());
        self.text.replace_range(range.clone(), &typed);
        self.settle(range.start + typed.len(), None);
        self.edited();
        true
    }

    fn remove(&mut self, range: std::ops::Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        self.remember(false, false);
        self.text.replace_range(range.clone(), "");
        self.settle(range.start, None);
        self.edited();
        true
    }

    fn before(&self, at: usize, word: bool) -> usize {
        if word {
            return word_start(&self.text, at);
        }
        let head = &self.text[..at];
        head.char_indices().last().map_or(0, |(i, _)| i)
    }

    fn after(&self, at: usize, word: bool) -> usize {
        if word {
            return word_end(&self.text, at);
        }
        let tail = &self.text[at..];
        tail.chars().next().map_or(at, |c| at + c.len_utf8())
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
            // Cmd+arrows on macOS go to the ends, as Home and End do.
            "left" if keystroke.modifiers.platform => self.go(0, shift),
            "right" if keystroke.modifiers.platform => self.go(self.text.len(), shift),
            "left" => match (&selected, shift) {
                (Some(range), false) if !word => self.go(range.start, false),
                _ => self.go(self.before(caret, word), shift),
            },
            "right" => match (&selected, shift) {
                (Some(range), false) if !word => self.go(range.end, false),
                _ => self.go(self.after(caret, word), shift),
            },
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
            "z" if command => self.travel(!shift),
            "y" if keystroke.modifiers.control => self.travel(false),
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
        // Each run of text drawn, with where it starts in the shown text,
        // for the pointer to find the caret position under it.
        let mut pieces: Vec<(usize, TextLayout)> = Vec::new();
        let mut piece = |offset: usize, text: &str| {
            let text = StyledText::new(text.to_owned());
            pieces.push((offset, text.layout().clone()));
            div().flex_none().whitespace_nowrap().child(text)
        };
        // Text too long for the box gives way on the side away from the
        // caret, which stays in sight.
        let before = |piece: gpui::Div| {
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .justify_end()
                .child(piece)
        };
        let after = |piece: gpui::Div| {
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .child(piece)
        };
        let mut line = div().flex().items_center().min_w_0().overflow_hidden();
        if empty {
            line = line
                .when(focused, |line| line.child(caret()))
                .child(div().text_color(rgb(MUTED)).child(placeholder.to_owned()));
        } else if let Some(range) = selected.filter(|_| focused) {
            let head = before(piece(0, &shown[..range.start]));
            let chosen = piece(range.start, &shown[range.clone()]);
            let tail = after(piece(range.end, &shown[range.end..]));
            line = line
                .child(head)
                .when(caret_at == range.start, |line| line.child(caret()))
                .child(
                    div()
                        .flex_initial()
                        .min_w_0()
                        .overflow_hidden()
                        .bg(rgba(0xff602d66))
                        .child(chosen),
                )
                .when(caret_at == range.end, |line| line.child(caret()))
                .child(tail);
        } else if focused {
            let head = before(piece(0, &shown[..caret_at]));
            let tail = after(piece(caret_at, &shown[caret_at..]));
            line = line.child(head).child(caret()).child(tail);
        } else {
            let whole = StyledText::new(shown.clone());
            pieces.push((0, whole.layout().clone()));
            line = line.child(div().truncate().child(whole));
        }
        // From a byte in the shown text to one in the text: a secret shows
        // one dot per character.
        let secret = self.secret;
        let text = self.text.clone();
        let end = shown.len();
        let to_text = move |at: usize| -> usize {
            if !secret {
                return at;
            }
            let chars = at / '•'.len_utf8();
            text.char_indices()
                .nth(chars)
                .map_or(text.len(), |(i, _)| i)
        };
        let pieces = Rc::new(pieces);
        let press = {
            let (pieces, cursor, focus) = (pieces.clone(), self.cursor.clone(), self.focus.clone());
            let text = self.text.clone();
            let to_text = to_text.clone();
            move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                let at = to_text(shown_at(&pieces, end, event.position));
                let mut cursor = cursor.borrow_mut();
                let kept = (cursor.edited == text).then_some(cursor.caret);
                let (caret, anchor) = match event.click_count {
                    2 => (word_end(&text, at), Some(word_start(&text, at))),
                    n if n >= 3 => (text.len(), Some(0)),
                    _ if event.modifiers.shift => (at, cursor.anchor.or(kept)),
                    _ => (at, None),
                };
                *cursor = Cursor {
                    caret,
                    anchor: anchor.filter(|a| *a != caret),
                    edited: text.clone(),
                };
                drop(cursor);
                focus.focus(window, cx);
                window.refresh();
            }
        };
        let drag = {
            let (cursor, focus) = (self.cursor.clone(), self.focus.clone());
            let text = self.text.clone();
            move |event: &MouseMoveEvent, window: &mut Window, _: &mut App| {
                if event.pressed_button != Some(MouseButton::Left) || !focus.is_focused(window) {
                    return;
                }
                let at = to_text(shown_at(&pieces, end, event.position));
                let mut cursor = cursor.borrow_mut();
                if cursor.edited != text || cursor.caret == at {
                    return;
                }
                let anchor = cursor.anchor.unwrap_or(cursor.caret);
                cursor.caret = at;
                cursor.anchor = Some(anchor).filter(|a| *a != at);
                window.refresh();
            }
        };
        let selector = format!("field-{label}");
        div()
            .id(id)
            .debug_selector(move || selector)
            .track_focus(&self.focus)
            .role(Role::TextInput)
            .aria_label(SharedString::from(label.to_owned()))
            .aria_placeholder(SharedString::from(placeholder.to_owned()))
            .when(!self.secret && !self.private, |field| {
                field.aria_value(SharedString::from(self.text.clone()))
            })
            .when(self.private && !self.text.is_empty(), |field| {
                let count = self.text.chars().count();
                field.aria_value(SharedString::from(format!("{count} characters entered")))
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
            .on_mouse_down(MouseButton::Left, press)
            .on_mouse_move(drag)
            .child(line)
    }
}
