//! A single-line text field for names and keys. It takes typed characters,
//! Backspace and paste, and reports Enter and Escape. No selection, cursor
//! movement or IME composition yet.

use gpui::{
    App, ElementId, FocusHandle, KeyDownEvent, Role, SharedString, Window, div, prelude::*, px, rgb,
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
}

impl Field {
    pub fn new(focus: FocusHandle, max: usize, secret: bool) -> Self {
        Self {
            text: String::new(),
            focus,
            secret,
            max,
        }
    }

    fn insert(&mut self, text: &str) -> bool {
        let room = self.max.saturating_sub(self.text.chars().count());
        let before = self.text.len();
        self.text
            .extend(text.chars().filter(|c| !c.is_control()).take(room));
        self.text.len() != before
    }

    pub fn key(&mut self, event: &KeyDownEvent, cx: &mut App) -> Outcome {
        let keystroke = &event.keystroke;
        let command = keystroke.modifiers.control || keystroke.modifiers.platform;
        match keystroke.key.as_str() {
            "enter" => Outcome::Submit,
            "escape" => Outcome::Cancel,
            "backspace" if command => {
                self.text.clear();
                Outcome::Changed
            }
            "backspace" => {
                self.text.pop();
                Outcome::Changed
            }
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

    pub fn render(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        placeholder: &str,
        window: &Window,
    ) -> gpui::Stateful<gpui::Div> {
        let focused = self.focus.is_focused(window);
        let shown: String = if self.secret {
            "•".repeat(self.text.chars().count().min(48))
        } else {
            self.text.clone()
        };
        let empty = shown.is_empty();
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
            // The caret sits after the text, or before the placeholder.
            .when(focused && empty, |field| field.child(caret()))
            .child(if empty {
                div().text_color(rgb(MUTED)).child(placeholder.to_owned())
            } else {
                div().truncate().child(shown)
            })
            .when(focused && !empty, |field| field.child(caret()))
    }
}
