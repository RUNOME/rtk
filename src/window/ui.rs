//! Draws a window and finds out what was clicked in the same go.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

pub use smithay_client_toolkit::seat::pointer::CursorIcon;

use super::{
    copied::{Copied, CopiedFiles},
    dragging::{Dragged, DropKind},
    input::{Event, Input, KeyPress, Keysym, Modifiers, PointerButton},
    typing::TypingPlace,
};
use crate::{
    Canvas, Color, IconLoader, Point, Rect, TextEngine, TextStyle,
    reader::{Part, PartKind, ReaderRequest},
};

/// The line that marks text an input method has not finished.
const UNFINISHED_LINE_HEIGHT: f32 = 1.0;
/// How long something is held over an area until that counts as resting there.
const DROP_REST: Duration = Duration::from_millis(500);

/// Recognizes a control from one drawing to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id(u64);

impl Id {
    pub fn new(name: impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        name.hash(&mut hasher);
        Self(hasher.finish())
    }
}

/// What a program asks of its window.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// The window follows the pointer until the button is released.
    Move,
    /// The desktop shows its own menu for the window.
    ShowMenu(Point),
    Minimize,
    ToggleMaximize,
    ToggleFullscreen,
    /// Shows the window over the others with a token that another program got for it.
    ComeToFront(String),
    Close,
    Copy(String),
    /// The text arrives later as an event.
    Paste,
    /// Lets the middle button paste a text that was only marked.
    OfferMarked(String),
    /// Asks for the text that was marked last, in this or another window.
    PasteMarked,
    CopyFiles(CopiedFiles),
    /// The files arrive later as an event.
    PasteFiles,
    /// The desktop gives the window its own shortcuts too, or gets them back.
    TakeShortcuts(bool),
    /// The pointer takes something along until the button is released.
    Drag(Dragged),
}

/// How the desktop shows the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowState {
    pub is_active: bool,
    pub is_maximized: bool,
    pub is_fullscreen: bool,
    pub is_tiled: bool,
}

impl WindowState {
    /// Returns whether nothing holds the window at the edge of the screen.
    pub fn is_floating(self) -> bool {
        !self.is_maximized && !self.is_fullscreen && !self.is_tiled
    }
}

/// What is kept between two drawings.
#[derive(Debug, Default)]
pub struct Memory {
    held: Option<(Id, PointerButton)>,
    /// Where the held button went down.
    held_at: Point,
    focused: Option<Id>,
    /// Whether the focus is marked, which it is once the keyboard moved it.
    is_focus_shown: bool,
    /// Whether the keyboard went to a control that may be scrolled out of sight.
    seeks_focus: bool,
    /// Where that control is.
    focus_place: Option<Rect>,
    /// The controls the Tab key visits, in order.
    stops: Vec<Id>,
    /// Where the control is that was used last.
    used_at: Option<Rect>,
    /// The area that something is held over, and since when.
    resting: Option<(Rect, Instant)>,
}

impl Memory {
    /// Forgets the held button, whose release the window does not hear of.
    pub(super) fn let_go(&mut self) {
        self.held = None;
    }
}

/// What a program wants after one drawing.
#[derive(Debug, Default)]
pub struct Outcome {
    pub requests: Vec<Request>,
    pub cursor: CursorIcon,
    pub redraw_after: Option<Duration>,
    /// Whether something changed that this drawing does not show yet.
    pub is_outdated: bool,
    /// What the part of the window under the dragged thing can take.
    pub accepted: Option<DropKind>,
    /// Where text is typed now, or nothing where no input method may see the keys.
    pub typing: Option<TypingPlace>,
    /// The parts of the window that scroll.
    pub scroll_areas: Vec<Rect>,
    /// What a screen reader learns of the window, which is empty while none runs.
    pub parts: Vec<Part>,
    /// The part a screen reader reads now.
    pub read_part: Option<u64>,
}

/// What the pointer does with one control.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Response {
    pub is_hovered: bool,
    pub is_held: bool,
    /// Whether the control was used, by pointer or keyboard.
    pub is_clicked: bool,
    pub is_double_clicked: bool,
    /// Where the right button was pressed.
    pub menu_at: Option<Point>,
    /// Where the middle button was pressed.
    pub middle_at: Option<Point>,
    /// Whether the left button came up again after it was pressed here.
    pub is_released: bool,
    /// Where the left button went down, with the number of clicks in a row.
    pub pressed: Option<(Point, u32)>,
    /// Whether the pointer moved away with the left button held down.
    pub is_dragged: bool,
    pub is_focused: bool,
}

/// What happens to a part of a window that takes dragged things.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DropResponse {
    /// Whether something that fits hangs over it.
    pub is_over: bool,
    /// Where the pointer is while something hangs over it or is dropped.
    pub at: Option<Point>,
    /// Whether it has been held still over the area for a while, which opens a folder.
    pub has_rested: bool,
    pub dropped: Option<Copied>,
}

/// One drawing of a window.
pub struct Ui<'a> {
    pub canvas: &'a mut Canvas,
    pub text: &'a mut TextEngine,
    pub icons: &'a mut IconLoader,
    pub input: &'a mut Input,
    pub window: WindowState,
    /// The whole window.
    pub area: Rect,
    memory: &'a mut Memory,
    outcome: Outcome,
    /// The name of the next part that is described, which some controls do not know themselves.
    next_name: Option<String>,
    /// Whether a menu or a question lies over what is drawn now.
    is_covered: bool,
    /// Whether a control under the pointer was found already.
    is_pointer_taken: bool,
    /// The part of the window that shows what is drawn now.
    visible: Rect,
    /// What will be drawn over this part, which keeps the pointer from what is drawn now.
    shield: Option<Rect>,
}

/// The parts that stay the same for every drawing of a window.
pub struct Tools<'a> {
    pub text: &'a mut TextEngine,
    pub icons: &'a mut IconLoader,
    pub memory: &'a mut Memory,
}

impl<'a> Ui<'a> {
    pub fn new(
        canvas: &'a mut Canvas,
        tools: Tools<'a>,
        input: &'a mut Input,
        window: WindowState,
        area: Rect,
    ) -> Self {
        tools.memory.stops.clear();
        Self {
            canvas,
            text: tools.text,
            icons: tools.icons,
            input,
            window,
            area,
            memory: tools.memory,
            outcome: Outcome::default(),
            next_name: None,
            is_covered: false,
            is_pointer_taken: false,
            shield: None,
            visible: area,
        }
    }

    /// Describes a part of the window to people who cannot see it.
    pub fn describe(&mut self, id: Id, place: Rect, kind: PartKind, name: &str) {
        self.describe_more(id, place, kind, name, "");
    }

    /// Describes a part of the window with something less important than its name.
    pub fn describe_more(&mut self, id: Id, place: Rect, kind: PartKind, name: &str, detail: &str) {
        let next_name = self.next_name.take();
        if !self.has_reader() {
            return;
        }
        self.outcome.parts.push(Part {
            id: id.0,
            kind,
            name: next_name.unwrap_or_else(|| name.to_owned()),
            detail: detail.to_owned(),
            place,
        });
    }

    /// Names the next control, for controls without a text of their own.
    pub fn name_next(&mut self, name: &str) {
        if self.has_reader() {
            self.next_name = Some(name.to_owned());
        }
    }

    /// Describes a text that is only read.
    pub fn describe_text(&mut self, place: Rect, kind: PartKind, text: &str) {
        if self.input.has_reader && !text.is_empty() {
            let count = self.outcome.parts.len();
            // The number keeps equal texts in different places apart.
            self.describe(Id::new((text, count)), place, kind, text);
        }
    }

    /// Returns whether a screen reader runs, without which costly descriptions are left out.
    pub fn has_reader(&self) -> bool {
        self.input.has_reader && !self.is_covered
    }

    /// Lets a screen reader read a part that has no keyboard focus of its own, such as a row chosen with arrow keys.
    pub fn read(&mut self, id: Id) {
        if self.has_reader() {
            self.outcome.read_part = Some(id.0);
        }
    }

    /// Returns the value a screen reader asked for, from 0 to 1.
    pub fn take_wanted_value(&mut self, id: Id) -> Option<f32> {
        self.take(|event| match event {
            Event::Reader(ReaderRequest::SetValue(wanted, value)) if *wanted == id.0 => Some(*value),
            _ => None,
        })
    }

    /// Reacts to keys no control used and returns what the program asked for.
    pub fn finish(mut self) -> Outcome {
        while let Some(id) = self.input.take(|event| match event {
            Event::Reader(ReaderRequest::Focus(id)) => Some(*id),
            _ => None,
        }) {
            self.memory.focused = Some(Id(id));
            self.memory.is_focus_shown = true;
            self.memory.seeks_focus = true;
            self.refresh();
        }
        while let Some(is_backward) = self.input.take(|event| match event {
            Event::Key(press) if press.is(Modifiers::NONE, Keysym::Tab) => Some(false),
            Event::Key(press) if press.is(Modifiers::SHIFT, Keysym::ISO_Left_Tab) => Some(true),
            _ => None,
        }) {
            self.move_focus(is_backward);
        }
        let is_released = |event: &Event| matches!(event, Event::Release { .. });
        if self.input.events.iter().any(is_released) {
            self.memory.held = None;
        }
        self.outcome.read_part = self.outcome.read_part.or(self.memory.focused.map(|id| id.0));
        self.outcome
    }

    fn move_focus(&mut self, is_backward: bool) {
        let stops = &self.memory.stops;
        if stops.is_empty() {
            return;
        }
        let current = stops.iter().position(|stop| Some(*stop) == self.memory.focused);
        let next = match (current, is_backward) {
            (None, false) => 0,
            (None, true) => stops.len() - 1,
            (Some(index), false) => (index + 1) % stops.len(),
            (Some(index), true) => (index + stops.len() - 1) % stops.len(),
        };
        self.memory.focused = Some(stops[next]);
        self.memory.is_focus_shown = true;
        self.memory.seeks_focus = true;
        self.refresh();
    }

    pub fn request(&mut self, request: Request) {
        self.outcome.requests.push(request);
    }

    /// Draws once more, because something changed after it was drawn.
    pub fn refresh(&mut self) {
        self.outcome.is_outdated = true;
    }

    /// Draws again after some time, or earlier when something happens.
    pub fn redraw_after(&mut self, time: Duration) {
        let sooner = self.outcome.redraw_after.map_or(time, |other| other.min(time));
        self.outcome.redraw_after = Some(sooner);
    }

    pub fn set_cursor(&mut self, cursor: CursorIcon) {
        self.outcome.cursor = cursor;
    }

    pub fn focus(&mut self, id: Id) {
        self.memory.focused = Some(id);
    }

    pub fn has_focus(&self, id: Id) -> bool {
        self.memory.focused == Some(id) && !self.is_covered
    }

    /// Returns whether to mark the focused control for people who use the keyboard.
    pub fn is_focus_shown(&self) -> bool {
        self.memory.is_focus_shown && self.input.has_focus
    }

    /// Draws something that cannot be used while a menu or a question lies over it.
    pub fn covered<T>(&mut self, is_covered: bool, draw: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.is_covered;
        self.is_covered |= is_covered;
        let result = draw(self);
        self.is_covered = before;
        result
    }

    /// Draws something that cannot be reached with the pointer where something else will lie over it.
    pub fn below<T>(&mut self, shield: Option<Rect>, draw: impl FnOnce(&mut Self) -> T) -> T {
        let before = std::mem::replace(&mut self.shield, shield);
        let result = draw(self);
        self.shield = before;
        result
    }

    fn is_shielded(&self, point: Point) -> bool {
        self.shield.is_some_and(|shield| shield.contains(point))
    }

    /// Draws something of which only the given area can be seen and used.
    pub fn clipped<T>(&mut self, area: Rect, draw: impl FnOnce(&mut Self) -> T) -> T {
        let part = self.canvas.part(area);
        let whole = std::mem::replace(self.canvas, part);
        let before = self.visible;
        self.visible = area.intersection(&before);
        let result = draw(self);
        self.visible = before;
        let part = std::mem::replace(self.canvas, whole);
        self.canvas.draw_part(&part);
        result
    }

    /// Returns whether any part of an area can be seen now.
    pub fn is_visible(&self, area: Rect) -> bool {
        let shown = area.intersection(&self.visible);
        shown.width > 0.0 && shown.height > 0.0
    }

    /// Returns the pointer if it is over an area nothing else covers.
    pub fn pointer_in(&self, rect: Rect) -> Option<Point> {
        let is_inside =
            |point: &Point| rect.contains(*point) && self.visible.contains(*point) && !self.is_shielded(*point);
        self.input.pointer.filter(is_inside).filter(|_| !self.is_covered)
    }

    /// Lets the pointer use an area without the Tab key stopping there.
    pub fn sense(&mut self, id: Id, rect: Rect) -> Response {
        let mut response = Response::default();
        let is_other_held = self.memory.held.is_some_and(|(held, _)| held != id);
        if self.pointer_in(rect).is_some() && !self.is_pointer_taken && !is_other_held {
            self.is_pointer_taken = true;
            response.is_hovered = !self.input.is_finger_scrolling;
        }
        if !self.is_covered {
            self.follow_buttons(id, rect, &mut response);
            self.follow_reader(id, rect, &mut response);
        }
        response.is_held = self.memory.held == Some((id, PointerButton::Left));
        response.is_dragged = response.is_held && self.is_pointer_away();
        response.is_focused = self.has_focus(id);
        response
    }

    /// Returns whether the pointer is too far from where the button went down for a click.
    fn is_pointer_away(&self) -> bool {
        const DRAG_DISTANCE: f32 = 8.0;
        let start = self.memory.held_at;
        let pointer = self.input.pointer;
        pointer.is_some_and(|at| (at.x - start.x).hypot(at.y - start.y) > DRAG_DISTANCE)
    }

    /// Lets the user drop things on an area, where the first of several areas gets them.
    pub fn drop_area(&mut self, rect: Rect, kinds: &[DropKind]) -> DropResponse {
        let mut response = DropResponse::default();
        if self.is_covered {
            return response;
        }
        let area = rect.intersection(&self.visible);
        if let Some(hanging) = self.input.hanging.filter(|hanging| area.contains(hanging.at))
            && self.outcome.accepted.is_none()
        {
            self.outcome.accepted = kinds.iter().copied().find(|kind| hanging.has(*kind));
            response.is_over = self.outcome.accepted.is_some();
            response.at = response.is_over.then_some(hanging.at);
        }
        response.has_rested = response.is_over && self.has_rested_over(rect);
        let dropped = self.input.take(|event| match event {
            Event::Dropped { at, content } if area.contains(*at) && kinds.iter().any(|kind| kind.fits(content)) => {
                Some((*at, content.clone()))
            }
            _ => None,
        });
        if let Some((at, content)) = dropped {
            response.at = Some(at);
            response.dropped = Some(content);
        }
        response
    }

    /// Returns whether something was held over an area for long enough, and starts to wait again.
    fn has_rested_over(&mut self, rect: Rect) -> bool {
        let now = self.input.now;
        let rests_since = match self.memory.resting {
            Some((area, since)) if area == rect => since,
            _ => now,
        };
        let has_rested = now - rests_since >= DROP_REST;
        let since = if has_rested { now } else { rests_since };
        self.memory.resting = Some((rect, since));
        self.redraw_after(DROP_REST.saturating_sub(now - since));
        has_rested
    }

    fn follow_buttons(&mut self, id: Id, rect: Rect, response: &mut Response) {
        let area = rect.intersection(&self.visible);
        let shield = self.shield;
        let is_shielded = |at: Point| shield.is_some_and(|shield| shield.contains(at));
        while let Some((button, at, clicks)) = self.input.take(|event| match event {
            Event::Press { button, at, clicks } if area.contains(*at) && !is_shielded(*at) => {
                Some((*button, *at, *clicks))
            }
            _ => None,
        }) {
            self.memory.held = Some((id, button));
            self.memory.held_at = at;
            self.memory.is_focus_shown = false;
            match button {
                PointerButton::Left => response.pressed = Some((at, clicks)),
                PointerButton::Right => response.menu_at = Some(at),
                PointerButton::Middle => response.middle_at = Some(at),
            }
            response.is_double_clicked |= button == PointerButton::Left && clicks == 2;
        }
        if self.memory.held != Some((id, PointerButton::Left)) {
            return;
        }
        if let Some(at) = self.input.take(|event| match event {
            Event::Release { button, at } if *button == PointerButton::Left => Some(*at),
            _ => None,
        }) {
            self.memory.held = None;
            response.is_released = true;
            response.is_clicked |= area.contains(at);
        }
    }

    /// Lets a screen reader use a control like a click in its middle.
    fn follow_reader(&mut self, id: Id, rect: Rect, response: &mut Response) {
        let is_used = |event: &Event| matches!(event, Event::Reader(ReaderRequest::Use(wanted)) if *wanted == id.0);
        if self.take(|event| is_used(event).then_some(())).is_some() {
            response.is_clicked = true;
            response.pressed = Some((rect.center(), 1));
        }
    }

    /// Lets pointer and keyboard use a control.
    pub fn control(&mut self, id: Id, rect: Rect) -> Response {
        if !self.is_covered {
            self.memory.stops.push(id);
        }
        let mut response = self.sense(id, rect);
        if response.pressed.is_some() {
            self.focus(id);
            response.is_focused = true;
        }
        if response.is_focused {
            if std::mem::take(&mut self.memory.seeks_focus) {
                self.memory.focus_place = Some(rect);
            }
            let is_used = [Keysym::Return, Keysym::KP_Enter, Keysym::space]
                .into_iter()
                .any(|key| self.shortcut(Modifiers::NONE, key));
            response.is_clicked |= is_used;
        }
        if response.is_clicked {
            self.memory.used_at = Some(rect);
            self.refresh();
        }
        response
    }

    /// Returns where the control is that the keyboard went to, if it is in this part of the window.
    pub fn take_focus_place(&mut self, part: Rect) -> Option<Rect> {
        let place = self.memory.focus_place;
        self.memory.focus_place.take_if(|place| part.contains(place.center()))?;
        place
    }

    /// Returns where the control is that the user used last, below which a list can open.
    pub fn used_place(&self) -> Option<Rect> {
        self.memory.used_at
    }

    /// Returns whether a menu or a question lies over what is drawn now.
    pub fn is_covered(&self) -> bool {
        self.is_covered
    }

    /// Takes out the first event that matches, which stays for the question that covers this part, if any.
    pub fn take<T>(&mut self, matches: impl FnMut(&Event) -> Option<T>) -> Option<T> {
        if self.is_covered {
            return None;
        }
        self.input.take(matches)
    }

    /// Returns whether a shortcut was pressed, and keeps it from other controls.
    pub fn shortcut(&mut self, modifiers: Modifiers, key: Keysym) -> bool {
        self.take(|event| match event {
            Event::Key(press) => press.is(modifiers, key).then_some(()),
            _ => None,
        })
        .is_some()
    }

    /// Returns the place of the tab that Alt and a digit ask for, where the first one is 0.
    pub fn tab_shortcut(&mut self) -> Option<usize> {
        const DIGITS: [Keysym; 9] = [
            Keysym::_1,
            Keysym::_2,
            Keysym::_3,
            Keysym::_4,
            Keysym::_5,
            Keysym::_6,
            Keysym::_7,
            Keysym::_8,
            Keysym::_9,
        ];
        DIGITS
            .into_iter()
            .position(|digit| self.shortcut(Modifiers::ALT, digit))
    }

    /// Takes letters that no field for text wants, but not a space at the start, which uses controls.
    pub fn take_typed_text(&mut self) -> Option<String> {
        let mut text = String::new();
        while let Some(letters) = self.take(|event| match event {
            Event::Key(press) => {
                let letters = press.typed().filter(|letters| !text.is_empty() || *letters != " ");
                letters.map(str::to_owned)
            }
            _ => None,
        }) {
            text.push_str(&letters);
        }
        (!text.is_empty()).then_some(text)
    }

    /// Takes the next key or pasted text for a control that has the focus.
    pub fn take_text_event(&mut self) -> Option<TextEvent> {
        self.take(|event| match event {
            Event::Key(press) => Some(TextEvent::Key(press.clone())),
            Event::Pasted(text) => Some(TextEvent::Pasted(text.clone())),
            _ => None,
        })
    }

    /// Offers the part of the window with the keyboard to input methods and shows their unfinished text there.
    pub fn type_at(&mut self, id: Id, caret: Rect, style: TextStyle, background: Color) {
        if !self.input.has_focus || !self.has_focus(id) {
            return;
        }
        self.outcome.typing = Some(TypingPlace { id, caret });
        let text = &self.input.unfinished_text;
        if text.is_empty() {
            return;
        }
        let width = self.text.measure(text, style).width.ceil();
        let left = caret.x.min(self.area.x + self.area.width - width).max(self.area.x);
        let place = Rect::new(left, caret.y, width, caret.height);
        self.canvas.fill(place, background);
        self.text.draw(self.canvas, text, place, style);
        let line_top = place.y + place.height - UNFINISHED_LINE_HEIGHT;
        let line = Rect::new(left, line_top, width, UNFINISHED_LINE_HEIGHT);
        self.canvas.fill(line, style.color);
    }

    /// Takes the scrolling over an area.
    pub fn take_scroll(&mut self, rect: Rect) -> Option<Point> {
        if !self.is_covered {
            self.outcome.scroll_areas.push(rect.intersection(&self.visible));
        }
        self.pointer_in(rect)?;
        let mut total: Option<Point> = None;
        while let Some(step) = self.input.take(|event| match event {
            Event::Scroll { x, y } => Some(Point::new(*x, *y)),
            _ => None,
        }) {
            let before = total.unwrap_or_default();
            total = Some(Point::new(before.x + step.x, before.y + step.y));
        }
        total
    }

    /// Takes a press anywhere, which closes a menu when no part of the menu used it.
    pub fn take_press(&mut self) -> bool {
        self.input
            .take(|event| matches!(event, Event::Press { .. }).then_some(()))
            .is_some()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextEvent {
    Key(KeyPress),
    Pasted(String),
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::Size;

    const AREA: Rect = Rect::new(0.0, 0.0, 100.0, 100.0);
    const TOP: Rect = Rect::new(0.0, 0.0, 100.0, 20.0);
    const INSIDE_TOP: Point = Point::new(10.0, 10.0);
    const BELOW_TOP: Point = Point::new(10.0, 50.0);

    struct Bench {
        text: TextEngine,
        icons: IconLoader,
        memory: Memory,
    }

    impl Bench {
        fn new() -> Self {
            Self {
                text: TextEngine::new(),
                icons: IconLoader::new(),
                memory: Memory::default(),
            }
        }

        fn draw<T>(&mut self, events: &[Event], draw: impl FnOnce(&mut Ui) -> T) -> T {
            let mut canvas = Canvas::new(Size::new(AREA.width, AREA.height), 1.0);
            let mut input = Input::new(Instant::now());
            input.events = events.to_vec();
            input.pointer = events.iter().rev().find_map(|event| match event {
                Event::Press { at, .. } | Event::Release { at, .. } => Some(*at),
                _ => None,
            });
            let tools = Tools {
                text: &mut self.text,
                icons: &mut self.icons,
                memory: &mut self.memory,
            };
            let mut ui = Ui::new(&mut canvas, tools, &mut input, WindowState::default(), AREA);
            let result = draw(&mut ui);
            ui.finish();
            result
        }
    }

    fn press(at: Point) -> Event {
        let button = PointerButton::Left;
        Event::Press { button, at, clicks: 1 }
    }

    fn release(at: Point) -> Event {
        let button = PointerButton::Left;
        Event::Release { button, at }
    }

    fn key(key: Keysym) -> Event {
        Event::Key(KeyPress {
            key,
            text: None,
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn a_click_needs_press_and_release_on_the_same_control() {
        let mut bench = Bench::new();
        let id = Id::new("button");
        assert!(bench.draw(&[press(INSIDE_TOP)], |ui| ui.control(id, TOP)).is_held);
        assert!(bench.draw(&[release(INSIDE_TOP)], |ui| ui.control(id, TOP)).is_clicked);
        assert!(bench.draw(&[press(INSIDE_TOP)], |ui| ui.control(id, TOP)).is_held);
        let missed = bench.draw(&[release(BELOW_TOP)], |ui| ui.control(id, TOP));
        assert!(!missed.is_clicked && !missed.is_held);
        assert!(!bench.draw(&[release(INSIDE_TOP)], |ui| ui.control(id, TOP)).is_clicked);
        let fast = bench.draw(&[press(INSIDE_TOP), release(INSIDE_TOP)], |ui| ui.control(id, TOP));
        assert!(fast.is_clicked && !fast.is_held);
    }

    #[test]
    fn the_first_of_two_controls_gets_the_click() {
        let mut bench = Bench::new();
        let click = [press(INSIDE_TOP), release(INSIDE_TOP)];
        let (first, second) = bench.draw(&click, |ui| {
            (ui.control(Id::new("first"), TOP), ui.control(Id::new("second"), AREA))
        });
        assert!(first.is_clicked && first.is_hovered);
        assert!(!second.is_clicked && !second.is_hovered);
    }

    #[test]
    fn covered_and_cut_off_controls_do_not_react() {
        let mut bench = Bench::new();
        let click = [press(BELOW_TOP), release(BELOW_TOP)];
        let covered = bench.draw(&click, |ui| ui.covered(true, |ui| ui.control(Id::new("a"), AREA)));
        let cut_off = bench.draw(&click, |ui| ui.clipped(TOP, |ui| ui.control(Id::new("b"), AREA)));
        assert_eq!((covered.is_clicked, covered.is_hovered), (false, false));
        assert_eq!((cut_off.is_clicked, cut_off.is_hovered), (false, false));
    }

    #[test]
    fn a_covered_part_leaves_the_release_to_the_question_over_it() {
        let mut bench = Bench::new();
        let answer = Id::new("answer");
        let is_release = |event: &Event| matches!(event, Event::Release { .. }).then_some(());
        let mut draw = |event: Event| {
            bench.draw(&[event], |ui| {
                ui.covered(true, |ui| ui.take(is_release));
                ui.control(answer, TOP).is_clicked
            })
        };
        assert!(!draw(press(INSIDE_TOP)));
        assert!(draw(release(INSIDE_TOP)));
    }

    #[test]
    fn a_screen_reader_uses_controls_and_learns_only_what_is_not_covered() {
        let mut bench = Bench::new();
        let (used, covered) = (Id::new("used"), Id::new("covered"));
        let mut draw = |has_reader: bool| {
            let events = [used, covered].map(|id| Event::Reader(ReaderRequest::Use(id.0)));
            bench.draw(&events, |ui| {
                ui.input.has_reader = has_reader;
                ui.describe(used, TOP, PartKind::Button, "Used");
                let is_covered_used = ui.covered(true, |ui| {
                    ui.describe(covered, TOP, PartKind::Button, "Covered");
                    ui.control(covered, TOP).is_clicked
                });
                let parts: Vec<String> = ui.outcome.parts.iter().map(|part| part.name.clone()).collect();
                (ui.control(used, TOP).is_clicked, is_covered_used, parts)
            })
        };
        assert_eq!(draw(true), (true, false, vec!["Used".to_owned()]));
        assert_eq!(draw(false).2, Vec::<String>::new());
    }

    #[test]
    fn only_the_part_with_the_keyboard_offers_itself_to_input_methods() {
        let mut bench = Bench::new();
        let (used, other) = (Id::new("used"), Id::new("other"));
        let style = TextStyle::new(14.0, Color::WHITE);
        let mut typing_with_focus = |has_focus: bool| {
            bench.draw(&[], |ui| {
                ui.input.has_focus = has_focus;
                ui.focus(used);
                for id in [used, other] {
                    ui.type_at(id, TOP, style, Color::BLACK);
                }
                ui.outcome.typing.map(|place| place.id)
            })
        };
        assert_eq!(typing_with_focus(true), Some(used));
        assert_eq!(typing_with_focus(false), None);
    }

    #[test]
    fn a_drop_goes_to_the_first_area_that_takes_it() {
        let mut bench = Bench::new();
        let drop = |at: Point| Event::Dropped {
            at,
            content: Copied::Text("text".to_owned()),
        };
        let mut areas = |at: Point| {
            bench.draw(&[drop(at)], |ui| {
                let files = ui.drop_area(TOP, &[DropKind::Files]).dropped;
                let top = ui.drop_area(TOP, &[DropKind::Text]).dropped;
                let covered = ui.covered(true, |ui| ui.drop_area(AREA, &[DropKind::Text]).dropped);
                let whole = ui.drop_area(AREA, &[DropKind::Text]).dropped;
                [files, top, covered, whole].map(|dropped| dropped.is_some())
            })
        };
        assert_eq!(areas(INSIDE_TOP), [false, true, false, false]);
        assert_eq!(areas(BELOW_TOP), [false, false, false, true]);
    }

    #[test]
    fn something_held_over_an_area_rests_there_after_a_while() {
        let mut bench = Bench::new();
        let start = Instant::now();
        let mut rests = |after: Duration, area: Rect| {
            bench.draw(&[], |ui| {
                ui.input.now = start + after;
                ui.has_rested_over(area)
            })
        };
        assert!(!rests(Duration::ZERO, TOP));
        assert!(!rests(DROP_REST / 2, TOP));
        assert!(rests(DROP_REST, TOP));
        assert!(!rests(DROP_REST * 2 - Duration::from_millis(1), TOP));
        assert!(!rests(DROP_REST * 3, AREA));
        assert!(!rests(DROP_REST * 3, TOP));
    }

    #[test]
    fn the_keyboard_reaches_and_uses_every_control() {
        let mut bench = Bench::new();
        let ids = ["one", "two"].map(Id::new);
        let mut draw = |events: &[Event]| bench.draw(events, |ui| ids.map(|id| ui.control(id, TOP).is_clicked));
        assert_eq!(draw(&[key(Keysym::Tab), key(Keysym::Tab)]), [false, false]);
        assert_eq!(draw(&[key(Keysym::space)]), [false, true]);
        assert_eq!(draw(&[key(Keysym::Tab)]), [false, false]);
        assert_eq!(draw(&[key(Keysym::Return)]), [true, false]);
    }

    #[test]
    fn letters_outside_of_fields_are_taken_together() {
        let typed = |text: &str| {
            Event::Key(KeyPress {
                key: Keysym::a,
                text: Some(text.to_owned()),
                modifiers: Modifiers::NONE,
            })
        };
        let mut bench = Bench::new();
        let mut taken = |events: &[Event]| bench.draw(events, |ui| ui.take_typed_text());
        assert_eq!(taken(&[typed("a"), typed(" "), typed("b")]).as_deref(), Some("a b"));
        assert_eq!(taken(&[typed(" ")]), None);
        assert_eq!(taken(&[key(Keysym::Left)]), None);
    }

    #[test]
    fn the_place_of_a_control_is_told_once_after_the_keyboard_went_there() {
        let mut bench = Bench::new();
        let mut draw = |events: &[Event]| {
            bench.draw(events, |ui| {
                ui.control(Id::new("one"), TOP);
                ui.take_focus_place(AREA)
            })
        };
        assert_eq!(draw(&[key(Keysym::Tab)]), None);
        assert_eq!(draw(&[]), Some(TOP));
        assert_eq!(draw(&[]), None);
    }
}
