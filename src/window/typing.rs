//! Text from input methods, which need several key presses for one character.

use smithay_client_toolkit::{
    dispatch2::Dispatch2,
    reexports::{
        client::{Connection, QueueHandle, globals::GlobalList, protocol::wl_seat::WlSeat},
        protocols::wp::text_input::zv3::client::{
            zwp_text_input_manager_v3::ZwpTextInputManagerV3,
            zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
        },
    },
};

use super::{
    backend::{Backend, Silent},
    input::{Event, KeyPress, Keysym, Modifiers},
    ui::Id,
};
use crate::Rect;

/// The part of a window that takes text now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypingPlace {
    pub id: Id,
    pub caret: Rect,
}

/// Text from the input method that counts once the desktop says that it is complete.
#[derive(Debug, Default)]
struct Pending {
    unfinished: Option<String>,
    finished: Option<String>,
}

#[derive(Debug)]
pub(super) struct Typing {
    /// Nothing when the desktop has no input methods.
    manager: Option<ZwpTextInputManagerV3>,
    text_input: Option<ZwpTextInputV3>,
    /// Whether an input method is there for this window now.
    is_offered: bool,
    /// The last place the desktop heard of, counted from the edge of the shadow.
    told: Option<TypingPlace>,
    pending: Pending,
}

/// Marks the object that brings text from the input method.
pub(super) struct TextReport;

impl Dispatch2<ZwpTextInputV3, Backend> for TextReport {
    fn event(
        &self,
        backend: &mut Backend,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &Connection,
        _: &QueueHandle<Backend>,
    ) {
        backend.follow_input_method(event);
    }
}

/// Returns finished text as if one key had typed it, so every part of a window takes it.
fn typed(text: String) -> Event {
    Event::Key(KeyPress {
        key: Keysym::NoSymbol,
        text: Some(text),
        modifiers: Modifiers::NONE,
    })
}

impl Typing {
    pub fn new(globals: &GlobalList, queue: &QueueHandle<Backend>) -> Self {
        Self {
            manager: globals.bind(queue, 1..=1, Silent).ok(),
            text_input: None,
            is_offered: false,
            told: None,
            pending: Pending::default(),
        }
    }

    pub fn follow_seat(&mut self, seat: &WlSeat, queue: &QueueHandle<Backend>) {
        if let Some(manager) = self.manager.as_ref().filter(|_| self.text_input.is_none()) {
            self.text_input = Some(manager.get_text_input(seat, queue, TextReport));
        }
    }

    pub fn leave_seat(&mut self) {
        if let Some(text_input) = self.text_input.take() {
            text_input.destroy();
        }
        self.is_offered = false;
        self.told = None;
    }

    /// Takes in an event and returns the text that is complete with it, unfinished and finished.
    fn take(&mut self, event: zwp_text_input_v3::Event) -> Option<Pending> {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => self.is_offered = true,
            zwp_text_input_v3::Event::Leave { .. } => {
                self.is_offered = false;
                self.told = None;
                self.pending = Pending::default();
                return Some(Pending::default());
            }
            zwp_text_input_v3::Event::PreeditString { text, .. } => self.pending.unfinished = text,
            zwp_text_input_v3::Event::CommitString { text } => self.pending.finished = text,
            zwp_text_input_v3::Event::Done { .. } => return Some(std::mem::take(&mut self.pending)),
            _ => {}
        }
        None
    }

    /// Tells the desktop where text is typed and returns whether that is another place than before.
    pub fn tell(&mut self, place: Option<TypingPlace>, margin: f32) -> bool {
        let place = place.map(|place| TypingPlace {
            caret: place.caret.translated(margin, margin),
            ..place
        });
        let Some(text_input) = self
            .text_input
            .as_ref()
            .filter(|_| self.is_offered && self.told != place)
        else {
            return false;
        };
        let is_other_place = self.told.map(|told| told.id) != place.map(|place| place.id);
        match place {
            Some(place) => {
                if is_other_place {
                    text_input.enable();
                    text_input.set_content_type(ContentHint::None, ContentPurpose::Normal);
                }
                let caret = place.caret;
                text_input.set_cursor_rectangle(
                    caret.x as i32,
                    caret.y as i32,
                    caret.width.ceil() as i32,
                    caret.height as i32,
                );
            }
            None => text_input.disable(),
        }
        text_input.commit();
        self.told = place;
        is_other_place
    }
}

impl Backend {
    fn follow_input_method(&mut self, event: zwp_text_input_v3::Event) {
        // The place for text is told with the next drawing.
        self.needs_drawing = true;
        let Some(complete) = self.typing.take(event) else {
            return;
        };
        self.input.unfinished_text = complete.unfinished.unwrap_or_default();
        if let Some(text) = complete.finished.filter(|text| !text.is_empty()) {
            self.push(typed(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_counts_only_once_it_is_complete() {
        let mut typing = Typing {
            manager: None,
            text_input: None,
            is_offered: true,
            told: None,
            pending: Pending::default(),
        };
        let unfinished = zwp_text_input_v3::Event::PreeditString {
            text: Some("ni".to_owned()),
            cursor_begin: 0,
            cursor_end: 0,
        };
        assert!(typing.take(unfinished).is_none());
        let done = || zwp_text_input_v3::Event::Done { serial: 1 };
        let complete = typing.take(done()).expect("the text is complete");
        assert_eq!((complete.unfinished.as_deref(), complete.finished), (Some("ni"), None));
        let finished = zwp_text_input_v3::Event::CommitString {
            text: Some("你".to_owned()),
        };
        assert!(typing.take(finished).is_none());
        let complete = typing.take(done()).expect("the text is complete");
        assert_eq!((complete.unfinished, complete.finished.as_deref()), (None, Some("你")));
    }

    #[test]
    fn finished_text_is_typed_like_a_key() {
        let Event::Key(press) = typed("你好".to_owned()) else {
            panic!("finished text must be a key press");
        };
        assert_eq!(press.typed(), Some("你好"));
    }
}
