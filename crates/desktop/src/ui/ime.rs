//! Text from the platform into the focused field: what an input method
//! composes and commits, and letters made with dead keys or AltGr. The
//! window hands it to the Shell, which passes it to the field that has
//! the keys. Committed text goes through that field's own key handler, so
//! the page reacts to it as it does to typing.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    Bounds, Context, EntityInputHandler, FocusHandle, KeyDownEvent, Keystroke, Pixels, Point,
    UTF16Selection, Window,
};

use crate::ui::field::Field;
use crate::ui::home::Shell;
use crate::ui::phone_settings::PhoneField;
use crate::ui::settings::KeyField;
use crate::ui::source_settings::Input;
use crate::ui::sync_settings::SyncField;

/// Where a field was last drawn.
pub(crate) type Drawn = Rc<Cell<Option<Bounds<Pixels>>>>;

/// Every text field, by where it lives.
#[derive(Clone, Copy)]
pub(crate) enum Site {
    Query,
    Manual,
    Link,
    Title,
    Match,
    MatchNumber,
    Known,
    Name,
    Key(KeyField),
    Source(Input),
    Sync(SyncField),
    Phone(PhoneField),
    Custom,
}

const SITES: [Site; 26] = [
    Site::Query,
    Site::Manual,
    Site::Link,
    Site::Title,
    Site::Match,
    Site::MatchNumber,
    Site::Known,
    Site::Name,
    Site::Key(KeyField::Tmdb),
    Site::Key(KeyField::Subdl),
    Site::Key(KeyField::OsUser),
    Site::Key(KeyField::OsPassword),
    Site::Source(Input::PeerTube),
    Site::Source(Input::ProgramUrl),
    Site::Source(Input::ProgramKey),
    Site::Source(Input::TorznabLabel),
    Site::Source(Input::TorznabUrl),
    Site::Source(Input::TorznabKey),
    Site::Source(Input::FeedLabel),
    Site::Source(Input::FeedUrl),
    Site::Sync(SyncField::Server),
    Site::Sync(SyncField::Invitation),
    Site::Sync(SyncField::Name),
    Site::Phone(PhoneField::Relay),
    Site::Phone(PhoneField::Token),
    Site::Custom,
];

impl Shell {
    fn site_field(&mut self, site: Site) -> Option<&mut Field> {
        Some(match site {
            Site::Query => &mut self.discover.query,
            Site::Manual => &mut self.discover.manual,
            Site::Link => &mut self.import.link,
            Site::Title => &mut self.import.title,
            Site::Match => &mut self.import.matching.query,
            Site::MatchNumber => &mut self.import.matching.number,
            Site::Known => &mut self.knowing.query,
            Site::Name => self.picker.name.as_mut()?,
            Site::Key(which) => self.settings_page.field(which),
            Site::Source(input) => self.settings_page.sources.field(input),
            Site::Sync(which) => self.settings_page.sync.field(which),
            Site::Phone(which) => self.settings_page.phones.field(which),
            Site::Custom => &mut self.settings_page.custom_field,
        })
    }

    /// The field with the keys, if any.
    fn typing(&mut self, window: &Window) -> Option<(Site, &mut Field)> {
        let site = SITES.into_iter().find(|site| {
            self.site_field(*site)
                .is_some_and(|field| field.focus.is_focused(window))
        })?;
        Some((site, self.site_field(site)?))
    }

    /// The focused field, and where it was drawn, for the window to send
    /// platform text to.
    pub(crate) fn input_target(&mut self, window: &Window) -> Option<(FocusHandle, Drawn)> {
        let (_, field) = self.typing(window)?;
        Some((field.focus.clone(), field.bounds.clone()))
    }

    fn site_key(
        &mut self,
        site: Site,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match site {
            Site::Query => self.query_key(event, window, cx),
            Site::Manual => self.manual_key(event, window, cx),
            Site::Link => self.link_key(event, window, cx),
            Site::Title => self.title_key(event, window, cx),
            Site::Match => self.match_query_key(event, window, cx),
            Site::Known => self.favorite_key(event, window, cx),
            Site::MatchNumber => self.match_number_key(event, window, cx),
            Site::Name => self.name_key(event, window, cx),
            Site::Key(which) => self.typed(which, event, window, cx),
            Site::Source(input) => self.source_input_key(input, event, window, cx),
            Site::Sync(which) => self.sync_typed(which, event, window, cx),
            Site::Phone(which) => self.phone_typed(which, event, window, cx),
            Site::Custom => self.custom_typed(event, window, cx),
        }
    }
}

impl EntityInputHandler for Shell {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (_, field) = self.typing(window)?;
        // A key or password is not read back, even by an input method.
        if field.secret {
            return None;
        }
        let (text, range) = field.ime_text(range);
        *adjusted = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (_, field) = self.typing(window)?;
        Some(field.ime_selection())
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let (focus, range) = self.composing.as_ref()?;
        focus.is_focused(window).then(|| range.clone())
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composing = None;
        if let Some((_, field)) = self.typing(window) {
            field.unmark();
        }
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = None;
        let Some((site, field)) = self.typing(window) else {
            return;
        };
        field.commit_target(range);
        // As if typed: the page reacts as it does to a key.
        let event = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Default::default(),
                key: String::new(),
                key_char: Some(text.to_owned()),
            },
            is_held: false,
            prefer_character_input: false,
        };
        self.site_key(site, &event, window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, field)) = self.typing(window) else {
            return;
        };
        field.compose(range, text, selected);
        self.composing = field.ime_marked().map(|range| (field.focus.clone(), range));
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Candidates are listed where the text asked about stands, else at
        // the caret, or under the field until it was drawn.
        let (_, field) = self.typing(window)?;
        let place = field
            .ime_bounds(range)
            .or_else(|| field.caret_drawn.get())
            .filter(|place| bounds.contains(&place.center()));
        Some(place.unwrap_or(bounds))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.typing(window)?.1.ime_index(position)
    }
}
