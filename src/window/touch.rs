//! Fingers on a touchscreen, which click, scroll, drag and open menus.

use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    reexports::{
        calloop::{
            RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        client::{
            Connection, QueueHandle,
            protocol::{wl_surface::WlSurface, wl_touch::WlTouch},
        },
    },
    seat::touch::TouchHandler,
    shell::WaylandSurface,
};
use tracing::warn;

use super::{
    backend::Backend,
    input::{Event, PointerButton},
};
use crate::{Point, Rect};

/// How far a finger moves before it means more than a click.
const REST_DISTANCE: f32 = 10.0;
/// How long a finger rests until it opens a menu.
const LONG_PRESS_TIME: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    /// The finger did nothing yet that tells what it is for.
    Resting,
    Scrolling,
    /// The finger holds something the way the left mouse button does.
    Holding,
    /// The finger already did everything it was for.
    Done,
}

pub(super) struct Finger {
    id: i32,
    start: Point,
    last: Point,
    usage: Use,
    long_press: Option<RegistrationToken>,
}

/// Returns what a finger is for that moved this far, where only areas that scroll follow it up and down.
fn use_of(start: Point, now: Point, scroll_areas: &[Rect]) -> Use {
    let (x, y) = ((now.x - start.x).abs(), (now.y - start.y).abs());
    let can_scroll = scroll_areas.iter().any(|area| area.contains(start));
    match (x.hypot(y) > REST_DISTANCE, can_scroll && y > x) {
        (false, _) => Use::Resting,
        (true, true) => Use::Scrolling,
        (true, false) => Use::Holding,
    }
}

impl Backend {
    fn put_finger(&mut self, id: i32, at: Point) {
        self.stop_fling();
        self.speed.clear();
        self.input.pointer = Some(at);
        self.input.is_finger_scrolling = false;
        self.has_finger_left = false;
        self.needs_drawing = true;
        let timer = Timer::from_duration(LONG_PRESS_TIME);
        let long_press = self.loop_handle.insert_source(timer, |_, (), backend| {
            backend.finish_long_press();
            TimeoutAction::Drop
        });
        self.finger = Some(Finger {
            id,
            start: at,
            last: at,
            usage: Use::Resting,
            long_press: long_press
                .inspect_err(|error| warn!(%error, "A resting finger opens no menu"))
                .ok(),
        });
    }

    fn finish_long_press(&mut self) {
        let Some(finger) = self.finger.as_mut().filter(|finger| finger.usage == Use::Resting) else {
            return;
        };
        finger.long_press = None;
        finger.usage = Use::Done;
        let (button, at) = (PointerButton::Right, finger.start);
        self.push(Event::Press { button, at, clicks: 1 });
        self.push(Event::Release { button, at });
    }

    fn stop_long_press(&mut self) {
        if let Some(token) = self.finger.as_mut().and_then(|finger| finger.long_press.take()) {
            self.loop_handle.remove(token);
        }
    }

    fn move_finger(&mut self, at: Point) {
        let Some(finger) = &mut self.finger else {
            return;
        };
        let step = Point::new(finger.last.x - at.x, finger.last.y - at.y);
        finger.last = at;
        if finger.usage == Use::Resting {
            finger.usage = use_of(finger.start, at, &self.scroll_areas);
            let (usage, start) = (finger.usage, finger.start);
            if usage == Use::Resting {
                return;
            }
            self.stop_long_press();
            if usage == Use::Holding {
                self.press_left(start);
            }
        }
        match self.finger.as_ref().map(|finger| finger.usage) {
            Some(Use::Scrolling) => {
                self.input.is_finger_scrolling = true;
                self.speed.note(step, Instant::now());
                self.push(Event::Scroll { x: step.x, y: step.y });
            }
            Some(Use::Holding) => {
                self.input.pointer = Some(at);
                self.needs_drawing = true;
            }
            _ => {}
        }
    }

    fn lift_finger(&mut self) {
        self.stop_long_press();
        let Some(finger) = self.finger.take() else {
            return;
        };
        let (button, at) = (PointerButton::Left, finger.last);
        match finger.usage {
            Use::Resting => {
                self.press_left(at);
                self.push(Event::Release { button, at });
            }
            Use::Holding => self.push(Event::Release { button, at }),
            Use::Scrolling => self.start_fling(),
            Use::Done => {}
        }
        self.has_finger_left = true;
        self.needs_drawing = true;
    }

    /// Forgets a finger the desktop uses for something else.
    fn lose_finger(&mut self) {
        self.stop_long_press();
        self.finger = None;
        self.memory_let_go();
        self.has_finger_left = true;
        self.needs_drawing = true;
    }

    fn is_finger(&self, id: i32) -> bool {
        self.finger.as_ref().is_some_and(|finger| finger.id == id)
    }
}

impl TouchHandler for Backend {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlTouch,
        serial: u32,
        _time: u32,
        surface: WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        if self.finger.is_some() || &surface != self.window.wl_surface() {
            return;
        }
        self.note_press(serial);
        let at = self.window_frame().content_point(position);
        if !self.resize_from(at, serial) {
            self.put_finger(id, at);
        }
    }

    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _serial: u32, _time: u32, id: i32) {
        if self.is_finger(id) {
            self.lift_finger();
        }
    }

    fn motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlTouch,
        _time: u32,
        id: i32,
        position: (f64, f64),
    ) {
        if self.is_finger(id) {
            let at = self.window_frame().content_point(position);
            self.move_finger(at);
        }
    }

    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _id: i32, _major: f64, _minor: f64) {}

    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _id: i32, _orientation: f64) {}

    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch) {
        self.lose_finger();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finger_scrolls_only_where_something_scrolls() {
        let list = [Rect::new(0.0, 50.0, 200.0, 200.0)];
        let (on_list, on_title) = (Point::new(100.0, 100.0), Point::new(100.0, 20.0));
        let down = |start: Point| Point::new(start.x + 4.0, start.y + 30.0);
        assert_eq!(use_of(on_list, down(on_list), &list), Use::Scrolling);
        assert_eq!(use_of(on_title, down(on_title), &list), Use::Holding);
        // Sliders lie in areas that scroll and are moved sideways.
        assert_eq!(use_of(on_list, Point::new(140.0, 105.0), &list), Use::Holding);
        assert_eq!(use_of(on_list, Point::new(103.0, 104.0), &list), Use::Resting);
    }
}
