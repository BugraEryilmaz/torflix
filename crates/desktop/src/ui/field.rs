//! A single-line text field for names, keys, addresses and searches. It
//! edits as an OS text box does: the caret moves by character or word,
//! Shift extends a selection, and cut, copy and paste go through the
//! clipboard. The pointer places the caret, Shift+click and dragging
//! select, a double click selects a word and a triple click everything. A
//! secret field shows dots, and neither it nor a private one (a pairing
//! code typed in) ever copies or cuts. Ctrl+Z (Cmd+Z)
//! undoes an edit and Ctrl+Y or Ctrl+Shift+Z (Cmd+Shift+Z) redoes it;
//! typing a word is one edit. The caret and Backspace move over what a
//! reader sees as one character: an accented letter or an emoji with its
//! skin tone. Dead keys and input methods compose through the platform:
//! the text being composed shows underlined in place, and what it commits
//! is one edit (see `ui/ime.rs`).

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, DispatchPhase, ElementId, FocusHandle, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, SharedString, StyledText,
    TextLayout, UTF16Selection, Window, canvas, div, prelude::*, px, rgb, rgba,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::ui::card::{ACCENT, MUTED};

/// The caret, which notes where it was drawn for the input method's window.
fn caret(at: &Rc<Cell<Option<Bounds<Pixels>>>>) -> gpui::Div {
    let at = at.clone();
    div()
        .flex_none()
        .relative()
        .w(px(2.))
        .h(px(18.))
        .bg(rgb(ACCENT))
        .child(
            canvas(move |bounds, _, _| at.set(Some(bounds)), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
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
    /// The text an input method is composing, in bytes: shown underlined,
    /// replaced by what it commits.
    marked: Option<Range<usize>>,
    /// The text, caret and selection before that composition.
    before: Option<(String, (usize, Option<usize>))>,
    /// A dead key was left to the platform: the key after it is too, so
    /// the two make one letter.
    dead: bool,
    /// Where the field was last drawn, for the input method's window.
    pub(crate) bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The runs of text last drawn, each with where it starts in what is
    /// shown: input methods ask what stands where.
    drawn: Rc<RefCell<Vec<(usize, TextLayout)>>>,
    /// Where its caret was last drawn: candidates are listed there.
    pub(crate) caret_drawn: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Where the button went down in this field, while it is held: a drag
    /// selects from there.
    dragging: Rc<Cell<Option<usize>>>,
}

/// What Undo and Redo go back and forth through: the text and caret
/// before each edit, for the text as this field last left it.
#[derive(Default)]
struct History {
    undo: Vec<(String, (usize, Option<usize>))>,
    redo: Vec<(String, (usize, Option<usize>))>,
    /// The text after the last edit here. Text set from outside starts
    /// a new history.
    after: String,
    /// The last edit typed a letter: the next one joins it, unless the
    /// caret was moved between them.
    typing: bool,
    /// Where that edit left the caret.
    at: usize,
    /// An input method is composing: the text before it is noted, and its
    /// commit joins that note, so one Undo gives back what it replaced.
    composed: bool,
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

/// A byte offset in `text` as UTF-16 units, as input methods count.
fn to16(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].encode_utf16().count()
}

/// The byte offset of UTF-16 unit `unit` in `text`, at a character's start.
fn from16(text: &str, unit: usize) -> usize {
    let mut count = 0;
    for (i, c) in text.char_indices() {
        if count >= unit {
            return i;
        }
        count += c.len_utf16();
    }
    text.len()
}

/// `at`, or the end of the character it fell inside of: what is typed or
/// taken out can join its neighbours into one, as a joiner does two emoji.
fn whole(text: &str, at: usize) -> usize {
    text.grapheme_indices(true)
        .map(|(start, _)| start)
        .find(|start| *start >= at)
        .unwrap_or(text.len())
}

/// Where a word starts, before `at`: words as Unicode bounds them, so an
/// accent typed as its own code point stays with its letter.
fn word_start(text: &str, at: usize) -> usize {
    text.unicode_word_indices()
        .map(|(i, _)| i)
        .take_while(|i| *i < at)
        .last()
        .unwrap_or(0)
}

/// Where a word ends, after `at`.
fn word_end(text: &str, at: usize) -> usize {
    text.unicode_word_indices()
        .map(|(i, word)| i + word.len())
        .find(|end| *end > at)
        .unwrap_or(text.len())
}

/// The word at `at`, for a double click: the one it is in or touches, else
/// the gap between two.
fn word_at(text: &str, at: usize) -> (usize, usize) {
    let words = || {
        text.unicode_word_indices()
            .map(|(i, word)| (i, i + word.len()))
    };
    words()
        .find(|(start, end)| *start <= at && at < *end)
        .or_else(|| words().find(|(_, end)| *end == at))
        .unwrap_or_else(|| {
            let before = words().map(|(_, end)| end).rfind(|end| *end < at);
            let after = words().map(|(start, _)| start).find(|start| *start > at);
            (before.unwrap_or(0), after.unwrap_or(text.len()))
        })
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
            marked: None,
            before: None,
            dead: false,
            bounds: Rc::default(),
            drawn: Rc::default(),
            caret_drawn: Rc::default(),
            dragging: Rc::default(),
        }
    }

    /// Byte `at` of the text as a byte of what is shown: a secret shows a
    /// dot for each character.
    fn shown_byte(&self, at: usize) -> usize {
        match self.secret {
            true => self.text[..at].chars().count() * '•'.len_utf8(),
            false => at,
        }
    }

    /// Where `range16` of the text was drawn, as much of it as is in sight.
    /// None when it was not drawn yet.
    pub fn ime_bounds(&self, range16: Range<usize>) -> Option<Bounds<Pixels>> {
        let field = self.bounds.get()?;
        let drawn = self.drawn.borrow();
        let place = |unit: usize| {
            let at = self.shown_byte(from16(&self.text, unit));
            drawn.iter().rev().find_map(|(from, layout)| {
                let inside = at.checked_sub(*from).filter(|i| *i <= layout.len())?;
                layout.position_for_index(inside)
            })
        };
        let (start, end) = (place(range16.start)?, place(range16.end)?);
        let height = drawn.first()?.1.line_height();
        let clip = |x: Pixels| x.max(field.left()).min(field.right());
        let (left, right) = (clip(start.x), clip(end.x));
        Some(Bounds::new(
            gpui::point(left, start.y),
            gpui::size((right - left).max(px(2.)), height),
        ))
    }

    /// The character under `position`, in UTF-16 units. None off the field.
    pub fn ime_index(&self, position: Point<Pixels>) -> Option<usize> {
        self.bounds.get().filter(|b| b.contains(&position))?;
        let drawn = self.drawn.borrow();
        let end = self.shown_byte(self.text.len());
        let shown = shown_at(&drawn, end, position);
        let at = match self.secret {
            true => self
                .text
                .char_indices()
                .nth(shown / '•'.len_utf8())
                .map_or(self.text.len(), |(i, _)| i),
            false => shown.min(self.text.len()),
        };
        Some(to16(&self.text, at))
    }

    /// A key the platform turns into text itself, which the field leaves
    /// alone: a dead key (´ then e makes é) and the key after it, a key
    /// AltGr or Option changes, and any key while an input method composes.
    /// Its text arrives through the input handler instead.
    pub fn defers(&mut self, event: &KeyDownEvent) -> bool {
        let keystroke = &event.keystroke;
        let shortcut = keystroke.modifiers.platform
            || (keystroke.modifiers.control && !keystroke.modifiers.alt);
        if self.marked.is_some() {
            return true;
        }
        let text = keystroke.key_char.is_some() && !shortcut;
        if std::mem::take(&mut self.dead) && text {
            return true;
        }
        // macOS: Option makes letters and dead keys (Option-E then E is
        // é), which its input method composes with the field's handler.
        if cfg!(target_os = "macos") && keystroke.modifiers.alt && text {
            return true;
        }
        if event.prefer_character_input && text {
            // A dead key has no modifier; AltGr and Option make a letter
            // at once.
            self.dead = !keystroke.modifiers.control && !keystroke.modifiers.alt;
            return true;
        }
        false
    }

    /// The text in `range16`, counted in UTF-16 as input methods count,
    /// and the range it covers.
    pub fn ime_text(&self, range16: Range<usize>) -> (String, Range<usize>) {
        let range = from16(&self.text, range16.start)..from16(&self.text, range16.end);
        let range = range.start.min(range.end)..range.end;
        (
            self.text[range.clone()].to_owned(),
            to16(&self.text, range.start)..to16(&self.text, range.end),
        )
    }

    pub fn ime_selection(&self) -> UTF16Selection {
        let (caret, anchor) = self.ends();
        let anchor = anchor.unwrap_or(caret);
        UTF16Selection {
            range: to16(&self.text, caret.min(anchor))..to16(&self.text, caret.max(anchor)),
            reversed: caret < anchor,
        }
    }

    pub fn ime_marked(&self) -> Option<Range<usize>> {
        let marked = self.marked.clone()?;
        (marked.end <= self.text.len())
            .then(|| to16(&self.text, marked.start)..to16(&self.text, marked.end))
    }

    pub fn unmark(&mut self) {
        self.marked = None;
        self.before = None;
    }

    /// The input method shows `text` as composed so far, in place of what
    /// it composed before or the selection. Not an edit until committed.
    pub fn compose(
        &mut self,
        range16: Option<Range<usize>>,
        text: &str,
        selected16: Option<Range<usize>>,
    ) {
        let range = match (&self.marked, range16) {
            (Some(marked), _) => marked.clone(),
            (None, Some(r)) => from16(&self.text, r.start)..from16(&self.text, r.end),
            (None, None) => {
                let (caret, _) = self.ends();
                self.selection().unwrap_or(caret..caret)
            }
        };
        let range = range.start.min(self.text.len())..range.end.min(self.text.len());
        // The text before the composition, selection and all, is what
        // Undo gives back once it is committed.
        if self.marked.is_none() && !self.history.composed {
            self.before = Some((self.text.clone(), self.ends()));
            self.remember(false, false);
            self.history.composed = true;
        }
        if text.is_empty() && self.give_up() {
            return;
        }
        self.text.replace_range(range.clone(), text);
        self.edited();
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        // The clause the input method marks as chosen, or its caret, which
        // may stand anywhere in what is composed.
        let chosen = selected16.map_or(text.len()..text.len(), |s| {
            let end = from16(text, s.end);
            from16(text, s.start).min(end)..end
        });
        self.settle(range.start + chosen.end, Some(range.start + chosen.start));
    }

    /// The composition was dismissed: the text and selection are what they
    /// were before it, and there is nothing to undo. False without one.
    fn give_up(&mut self) -> bool {
        let Some((text, (caret, anchor))) = self.before.take() else {
            return false;
        };
        self.marked = None;
        self.text = text;
        self.history.undo.pop();
        self.history.composed = false;
        self.edited();
        self.settle(caret, anchor);
        true
    }

    /// Before committed text arrives through the key path: what it
    /// composed goes, as if never typed, and the committed text replaces
    /// `range16` or the selection.
    pub fn commit_target(&mut self, range16: Option<Range<usize>>) {
        self.before = None;
        let range = if let Some(marked) = self.marked.take() {
            let marked = marked.start.min(self.text.len())..marked.end.min(self.text.len());
            self.text.replace_range(marked.clone(), "");
            self.edited();
            marked.start..marked.start
        } else if let Some(r) = range16 {
            from16(&self.text, r.start)..from16(&self.text, r.end)
        } else {
            return;
        };
        self.settle(range.end, Some(range.start));
    }

    /// Keep the value out of the accessibility tree, which says only how
    /// long it is, and off the clipboard.
    pub fn private(mut self) -> Self {
        self.private = true;
        self
    }

    /// Its value never leaves it: not copied, not cut.
    fn withheld(&self) -> bool {
        self.secret || self.private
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
        let stayed = self.ends() == (self.history.at, None);
        let joins = ((typing && joinable && stayed && self.history.typing)
            || self.history.composed)
            && !self.history.undo.is_empty();
        self.history.composed = false;
        if !joins {
            let ends = self.ends();
            self.history.undo.push((self.text.clone(), ends));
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
        let now = self.ends();
        let (from, to) = if back {
            (&mut self.history.undo, &mut self.history.redo)
        } else {
            (&mut self.history.redo, &mut self.history.undo)
        };
        let Some((text, (caret, anchor))) = from.pop() else {
            return Outcome::Ignored;
        };
        to.push((std::mem::replace(&mut self.text, text), now));
        self.history.typing = false;
        let end = self.text.len();
        // What an edit replaced is selected again, as it was before it.
        self.settle(caret.min(end), anchor.map(|a| a.min(end)));
        self.edited();
        Outcome::Changed
    }

    /// Replace the selection, or insert at the caret.
    fn insert(&mut self, typed: &str) -> bool {
        let (caret, _) = self.ends();
        let range = self.selection().unwrap_or(caret..caret);
        let kept = self.text.chars().count() - self.text[range.clone()].chars().count();
        let mut room = self.max.saturating_sub(kept);
        let asked = typed;
        // What fits, never half an accented letter or emoji.
        let typed: String = typed
            .graphemes(true)
            .filter(|g| !g.chars().any(char::is_control))
            .take_while(|g| {
                let n = g.chars().count();
                let fits = n <= room;
                room = room.saturating_sub(n);
                fits
            })
            .collect();
        // None of it fits, even in place of the selection: that stays.
        if typed.is_empty() && (range.is_empty() || !asked.is_empty()) {
            return false;
        }
        // Letters typed in a row are one edit; one typed over a
        // selection starts it.
        let letter = typed.chars().all(|c| c.is_alphanumeric());
        self.remember(letter, range.is_empty());
        self.text.replace_range(range.clone(), &typed);
        let at = whole(&self.text, range.start + typed.len());
        self.settle(at, None);
        self.history.at = at;
        self.edited();
        true
    }

    fn remove(&mut self, range: std::ops::Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        self.remember(false, false);
        self.text.replace_range(range.clone(), "");
        self.settle(whole(&self.text, range.start), None);
        self.edited();
        true
    }

    fn before(&self, at: usize, word: bool) -> usize {
        if word {
            return word_start(&self.text, at);
        }
        let head = &self.text[..at];
        head.grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn after(&self, at: usize, word: bool) -> usize {
        if word {
            return word_end(&self.text, at);
        }
        let tail = &self.text[at..];
        tail.graphemes(true).next().map_or(at, |g| at + g.len())
    }

    /// Move the caret to `to`, extending the selection when `extend`.
    fn go(&mut self, to: usize, extend: bool) -> Outcome {
        let (caret, anchor) = self.ends();
        let anchor = if extend { anchor.or(Some(caret)) } else { None };
        // What is typed after a move is an edit of its own.
        self.history.typing = false;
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
                if let Some(range) = selected.filter(|_| !self.withheld()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.text[range].to_owned()));
                }
                Outcome::Ignored
            }
            "x" if command => match selected.filter(|_| !self.withheld()) {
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
                // One line, as a browser's text box takes it: line breaks
                // go, spaces stay.
                let line: String = pasted
                    .chars()
                    .filter(|c| !matches!(c, '\r' | '\n'))
                    .collect();
                // Nothing to put in (an image, say) takes nothing out.
                if line.is_empty() {
                    Outcome::Ignored
                } else if self.insert(&line) {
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
        let caret = || caret(&self.caret_drawn);
        // What is shown, and where the caret and selection fall in it.
        let shown: String = if self.secret {
            "•".repeat(self.text.chars().count())
        } else {
            self.text.clone()
        };
        let at = |byte: usize| self.shown_byte(byte);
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
        let marked = self
            .marked
            .clone()
            .filter(|m| focused && !self.secret && m.end <= shown.len());
        if let Some(m) = marked {
            // What an input method is composing: underlined, with the caret
            // where the method has it and the clause it chose marked.
            let inside = |at: usize| at.clamp(m.start, m.end);
            let caret_at = inside(caret_at);
            let chosen = selected
                .clone()
                .map_or(caret_at..caret_at, |s| inside(s.start)..inside(s.end));
            let run = || div().flex().flex_none().items_center();
            let composed = |part: gpui::Div| part.border_b_1().border_color(rgb(ACCENT));
            // However long it gets, the clause it chose and the caret stay
            // in sight: what is before them gives way on the left, and what
            // comes after on the right.
            let head = run()
                .child(piece(0, &shown[..m.start]))
                .child(composed(piece(m.start, &shown[m.start..chosen.start])))
                .when(caret_at == chosen.start, |run| run.child(caret()))
                .when(!chosen.is_empty(), |run| {
                    run.child(composed(
                        div()
                            .bg(rgba(0xff602d66))
                            .child(piece(chosen.start, &shown[chosen.clone()])),
                    ))
                    .when(caret_at == chosen.end, |run| run.child(caret()))
                });
            let tail = run()
                .child(composed(piece(chosen.end, &shown[chosen.end..m.end])))
                .child(piece(m.end, &shown[m.end..]));
            line = line.child(before(head)).child(after(tail));
        } else if empty {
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
        let (drawn, laid) = (self.drawn.clone(), pieces.clone());
        let press = {
            let (pieces, cursor, focus) = (pieces.clone(), self.cursor.clone(), self.focus.clone());
            let text = self.text.clone();
            let to_text = to_text.clone();
            let dragging = self.dragging.clone();
            move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                let at = to_text(shown_at(&pieces, end, event.position));
                let mut cursor = cursor.borrow_mut();
                let kept = (cursor.edited == text).then_some(cursor.caret);
                let (caret, anchor) = match event.click_count {
                    2 => {
                        let (start, end) = word_at(&text, at);
                        (end, Some(start))
                    }
                    n if n >= 3 => (text.len(), Some(0)),
                    _ if event.modifiers.shift => (at, cursor.anchor.or(kept)),
                    _ => (at, None),
                };
                dragging.set(Some(anchor.unwrap_or(caret)));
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
            let dragging = self.dragging.clone();
            move |event: &MouseMoveEvent, window: &mut Window| {
                if event.pressed_button != Some(MouseButton::Left) {
                    // Let go where the field did not hear of it.
                    dragging.set(None);
                }
                // It stays put, also as the drag goes back over it.
                let Some(anchor) = dragging.get().filter(|_| focus.is_focused(window)) else {
                    return;
                };
                let at = to_text(shown_at(&pieces, end, event.position));
                let mut cursor = cursor.borrow_mut();
                if cursor.edited != text || cursor.caret == at {
                    return;
                }
                cursor.caret = at;
                cursor.anchor = Some(anchor).filter(|a| *a != at);
                window.refresh();
            }
        };
        let selector = format!("field-{label}");
        let bounds = self.bounds.clone();
        let dragging = self.dragging.clone();
        div()
            .id(id)
            .relative()
            .debug_selector(move || selector)
            .track_focus(&self.focus)
            .role(match self.secret {
                true => Role::PasswordInput,
                false => Role::TextInput,
            })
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
            .child(line)
            // Where it is, for the input method's candidate window.
            .child(
                canvas(
                    move |area, _, _| {
                        bounds.set(Some(area));
                        // The text before it is laid out by now.
                        drawn.replace(laid.to_vec());
                    },
                    // Heard of wherever the pointer is: a selection drawn
                    // past an end of the field takes all up to that end,
                    // and one press elsewhere never starts one here.
                    move |_, _, window, _| {
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                            if phase == DispatchPhase::Capture {
                                drag(event, window);
                            }
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                            if phase == DispatchPhase::Capture {
                                dragging.set(None);
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_click_takes_the_word_under_it_alone() {
        let text = "the long night";
        let word = |at: usize| {
            let (start, end) = word_at(text, at);
            &text[start..end]
        };
        assert_eq!(word(5), "long", "inside it");
        assert_eq!(word(4), "long", "where it starts");
        assert_eq!(word(8), "long", "where it ends");
        assert_eq!(word(0), "the");
        assert_eq!(word(text.len()), "night");
        assert_eq!(word_at("a  - b", 3), (1, 5), "the gap between two");
        assert_eq!(word_at("", 0), (0, 0));
    }

    /// A joiner typed or left between two emoji makes them one: the caret is
    /// after it, never inside.
    #[gpui::test]
    fn the_caret_never_stands_inside_a_character(cx: &mut gpui::TestAppContext) {
        let mut field = cx.update(|cx| Field::new(cx.focus_handle(), 50, false));
        let (man, joiner, girl) = ("\u{1F468}", "\u{200D}", "\u{1F467}");
        field.text = format!("{man}{girl}");
        field.settle(man.len(), None);
        assert!(field.insert(joiner));
        assert_eq!(field.text.graphemes(true).count(), 1);
        assert_eq!(field.ends().0, field.text.len());
        // What stood between them is taken out.
        field.text = format!("{man}{joiner}x{girl}");
        let x = man.len() + joiner.len();
        assert!(field.remove(x..x + 1));
        assert_eq!(field.text.graphemes(true).count(), 1);
        assert_eq!(field.ends().0, field.text.len());
        assert_eq!(whole("ab", 1), 1);
        assert_eq!(whole("", 0), 0);
    }
}
