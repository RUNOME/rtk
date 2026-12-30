//! What the user did since the window was drawn last.

use std::{collections::VecDeque, time::Instant};

pub use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::reader::ReaderRequest;

use super::{
    copied::{Copied, CopiedFiles},
    dragging::Hanging,
    screens::Screen,
};
use crate::Point;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub is_ctrl: bool,
    pub is_alt: bool,
    pub is_shift: bool,
    pub is_super: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        is_ctrl: false,
        is_alt: false,
        is_shift: false,
        is_super: false,
    };
    pub const CTRL: Self = Self {
        is_ctrl: true,
        ..Self::NONE
    };
    pub const ALT: Self = Self {
        is_alt: true,
        ..Self::NONE
    };
    pub const SHIFT: Self = Self {
        is_shift: true,
        ..Self::NONE
    };
    pub const CTRL_SHIFT: Self = Self {
        is_ctrl: true,
        is_shift: true,
        ..Self::NONE
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyPress {
    pub key: Keysym,
    /// The text the key writes, if any.
    pub text: Option<String>,
    pub modifiers: Modifiers,
}

impl KeyPress {
    /// Returns the text to insert, leaving out shortcuts and control characters.
    pub fn typed(&self) -> Option<&str> {
        let is_shortcut = self.modifiers.is_ctrl || self.modifiers.is_alt || self.modifiers.is_super;
        let text = self.text.as_deref().filter(|_| !is_shortcut)?;
        (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text)
    }

    /// Returns whether this is a shortcut, for which capital and small letters are the same.
    pub fn is(&self, modifiers: Modifiers, key: Keysym) -> bool {
        let small = |key: Keysym| key.key_char().map(|letter| letter.to_ascii_lowercase());
        let is_same_letter = small(key).is_some_and(|letter| small(self.key) == Some(letter));
        self.modifiers == modifiers && (self.key == key || is_same_letter)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Press {
        button: PointerButton,
        at: Point,
        /// 2 for the second press of a double click.
        clicks: u32,
    },
    Release {
        button: PointerButton,
        at: Point,
    },
    /// How far the content moves, in logical pixels.
    Scroll {
        x: f32,
        y: f32,
    },
    Key(KeyPress),
    Pasted(String),
    PastedFiles(CopiedFiles),
    /// The user let go of something that was dragged here.
    Dropped {
        at: Point,
        content: Copied,
    },
    /// What the user did through a screen reader.
    Reader(ReaderRequest),
}

/// Everything the user did since the last drawing.
#[derive(Clone, Debug)]
pub struct Input {
    /// Nothing while the pointer is outside the window.
    pub pointer: Option<Point>,
    /// Whether a finger moves the content, so that nothing under it lights up.
    pub is_finger_scrolling: bool,
    pub hanging: Option<Hanging>,
    pub modifiers: Modifiers,
    pub has_focus: bool,
    pub has_reader: bool,
    /// What the user has typed with an input method so far, which is not part of any text yet.
    pub unfinished_text: String,
    /// The screens of the computer, in the order they were connected.
    pub screens: Vec<Screen>,
    pub now: Instant,
    /// Events that nothing has reacted to yet.
    pub events: Vec<Event>,
}

impl Input {
    pub fn new(now: Instant) -> Self {
        Self {
            pointer: None,
            is_finger_scrolling: false,
            hanging: None,
            modifiers: Modifiers::default(),
            has_focus: false,
            has_reader: false,
            unfinished_text: String::new(),
            screens: Vec::new(),
            now,
            events: Vec::new(),
        }
    }

    /// Takes out the first event that matches.
    pub(super) fn take<T>(&mut self, mut matches: impl FnMut(&Event) -> Option<T>) -> Option<T> {
        let (index, found) = self
            .events
            .iter()
            .enumerate()
            .find_map(|(index, event)| Some((index, matches(event)?)))?;
        self.events.remove(index);
        Some(found)
    }
}

/// Takes out the next events up to one that may move the keyboard to another control.
///
/// What was typed after that belongs to the new control, which is known only after drawing again.
pub(super) fn next_step(waiting: &mut VecDeque<Event>) -> Vec<Event> {
    let may_move_keyboard = |event: &Event| match event {
        Event::Key(press) => press.typed().is_none(),
        Event::Press { .. } | Event::Release { .. } | Event::Reader(_) => true,
        _ => false,
    };
    let end = waiting.iter().position(may_move_keyboard);
    let count = end.map_or(waiting.len(), |index| index + 1);
    waiting.drain(..count).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Keysym, text: &str, modifiers: Modifiers) -> KeyPress {
        KeyPress {
            key,
            text: Some(text.to_owned()),
            modifiers,
        }
    }

    #[test]
    fn letters_after_a_change_of_the_keyboard_wait() {
        let keys = [
            (Keysym::a, "a"),
            (Keysym::Tab, "\t"),
            (Keysym::b, "b"),
            (Keysym::c, "c"),
        ];
        let mut waiting: VecDeque<_> = keys
            .map(|(key, text)| Event::Key(press(key, text, Modifiers::NONE)))
            .into();
        let mut step = || next_step(&mut waiting).len();
        assert_eq!([step(), step(), step()], [2, 2, 0]);
    }

    #[test]
    fn shortcuts_do_not_type() {
        assert_eq!(press(Keysym::a, "a", Modifiers::NONE).typed(), Some("a"));
        assert_eq!(press(Keysym::A, "A", Modifiers::SHIFT).typed(), Some("A"));
        assert_eq!(press(Keysym::a, "\u{1}", Modifiers::CTRL).typed(), None);
        assert_eq!(press(Keysym::Return, "\r", Modifiers::NONE).typed(), None);
    }

    #[test]
    fn shift_does_not_change_which_letter_a_shortcut_has() {
        let copy = press(Keysym::C, "\u{3}", Modifiers::CTRL_SHIFT);
        assert!(copy.is(Modifiers::CTRL_SHIFT, Keysym::c));
        assert!(!copy.is(Modifiers::CTRL, Keysym::c));
        assert!(!copy.is(Modifiers::CTRL_SHIFT, Keysym::v));
        assert!(press(Keysym::Tab, "\t", Modifiers::NONE).is(Modifiers::NONE, Keysym::Tab));
    }
}
