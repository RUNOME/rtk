//! Scrolling that goes on after the fingers left and slows down by itself.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use crate::Point;

/// Only the last movements count for the speed at the end.
const SPEED_WINDOW: Duration = Duration::from_millis(100);
/// The shortest time a speed is measured over.
const MIN_MEASURED_TIME: Duration = Duration::from_millis(8);
/// The share of its speed that scrolling loses in a second when it starts.
const FRICTION_PER_SECOND: f32 = 4.0;
const MIN_START_SPEED_PX: f32 = 120.0;
const MIN_SPEED_PX: f32 = 24.0;
/// A window that was not drawn for longer goes on from where it was.
const MAX_STEP: Duration = Duration::from_millis(50);

/// Measures how fast the fingers move, in pixels per second.
#[derive(Debug, Default)]
pub(super) struct SpeedMeter {
    recent: VecDeque<(Instant, Point)>,
}

impl SpeedMeter {
    pub fn note(&mut self, step: Point, now: Instant) {
        self.forget_old(now);
        self.recent.push_back((now, step));
    }

    fn forget_old(&mut self, now: Instant) {
        let is_old = |time: &Instant| now.saturating_duration_since(*time) > SPEED_WINDOW;
        while self.recent.front().is_some_and(|(time, _)| is_old(time)) {
            self.recent.pop_front();
        }
    }

    /// Starts scrolling with the speed at the end, unless the fingers rested or hardly moved.
    pub fn fling(&mut self, now: Instant) -> Option<Fling> {
        self.forget_old(now);
        let (began, _) = *self.recent.front()?;
        let seconds = now
            .saturating_duration_since(began)
            .max(MIN_MEASURED_TIME)
            .as_secs_f32();
        let steps = self.recent.drain(..);
        let way = steps.fold(Point::default(), |way, (_, step)| {
            Point::new(way.x + step.x, way.y + step.y)
        });
        let speed = Point::new(way.x / seconds, way.y / seconds);
        (speed.x.hypot(speed.y) >= MIN_START_SPEED_PX).then_some(Fling { speed, last: now })
    }

    pub fn clear(&mut self) {
        self.recent.clear();
    }
}

#[derive(Debug)]
pub(super) struct Fling {
    speed: Point,
    last: Instant,
}

impl Fling {
    /// Returns how far to scroll since the last step, or nothing when the scrolling came to rest.
    pub fn step(&mut self, now: Instant) -> Option<Point> {
        if self.speed.x.hypot(self.speed.y) < MIN_SPEED_PX {
            return None;
        }
        let time = now.saturating_duration_since(self.last).min(MAX_STEP).as_secs_f32();
        self.last = now;
        let left = (-FRICTION_PER_SECOND * time).exp();
        let factor = (1.0 - left) / FRICTION_PER_SECOND;
        let step = Point::new(self.speed.x * factor, self.speed.y * factor);
        self.speed = Point::new(self.speed.x * left, self.speed.y * left);
        Some(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(10);

    fn moved(meter: &mut SpeedMeter, start: Instant, step: f32) -> Instant {
        let mut now = start;
        for _ in 0..10 {
            now += FRAME;
            meter.note(Point::new(0.0, step), now);
        }
        now
    }

    #[test]
    fn scrolling_goes_on_and_comes_to_rest() {
        let mut meter = SpeedMeter::default();
        let mut now = moved(&mut meter, Instant::now(), 10.0);
        let mut fling = meter.fling(now).expect("the fingers were fast");
        let (mut way, mut frames) = (0.0, 0);
        loop {
            now += FRAME;
            let Some(step) = fling.step(now) else { break };
            way += step.y;
            frames += 1;
        }
        assert!((200.0..300.0).contains(&way), "{way}");
        assert!((50..200).contains(&frames), "{frames}");
    }

    #[test]
    fn slow_or_resting_fingers_stop_at_once() {
        let mut meter = SpeedMeter::default();
        let now = moved(&mut meter, Instant::now(), 0.5);
        assert!(meter.fling(now).is_none());
        let now = moved(&mut meter, now, 10.0);
        assert!(meter.fling(now + SPEED_WINDOW * 2).is_none());
    }
}
