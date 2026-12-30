//! Windows for programs, on Wayland.

mod backend;
mod clipboard;
mod copied;
mod dragging;
mod fling;
mod frame;
mod input;
mod screens;
mod touch;
mod typing;
mod ui;

use smithay_client_toolkit::reexports::calloop::ping::Ping;

pub use backend::{WindowError, run};
pub use copied::{Copied, CopiedFiles};
pub use dragging::{Dragged, DropKind, Hanging};
pub use input::{Event, Input, KeyPress, Keysym, Modifiers, PointerButton};
pub use screens::{Screen, ScreenMode};
pub use typing::TypingPlace;
pub use ui::{CursorIcon, DropResponse, Id, Memory, Outcome, Request, Response, TextEvent, Tools, Ui, WindowState};

use crate::{Color, Size};

/// The program behind a window.
pub trait App {
    fn title(&self) -> String;

    /// Returns what lies behind everything the program draws.
    fn background(&self) -> Color;

    /// Draws the window and reacts to what the user did.
    fn show(&mut self, ui: &mut Ui);

    /// Takes in what happened in the background and returns whether the program goes on.
    fn is_running(&mut self) -> bool {
        true
    }

    /// Returns whether the window closes now, which a program can delay to ask a question.
    fn may_close(&mut self) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowOptions {
    /// The name of the program's desktop file without its ending.
    pub app_id: &'static str,
    pub size: Size,
    pub min_size: Size,
}

/// Tells a window from another thread that there is something new to show.
#[derive(Clone, Debug)]
pub struct Waker(Ping);

impl Waker {
    pub fn wake(&self) {
        self.0.ping();
    }
}
