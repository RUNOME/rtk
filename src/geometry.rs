//! Points, sizes and rectangles in logical pixels.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

impl Size {
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    pub const fn from_size(size: Size) -> Self {
        Self::new(0.0, 0.0, size.width, size.height)
    }

    /// Returns a rectangle of the given size with the given middle.
    pub fn centered_at(center: Point, size: Size) -> Self {
        Self::new(
            center.x - size.width / 2.0,
            center.y - size.height / 2.0,
            size.width,
            size.height,
        )
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn origin(&self) -> Point {
        Point::new(self.x, self.y)
    }

    pub fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }

    pub fn center(&self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn contains(&self, point: Point) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }

    /// Moves every side inward, stopping when nothing is left.
    pub fn inset(&self, amount: f32) -> Self {
        Self::new(
            self.x + amount,
            self.y + amount,
            (self.width - amount * 2.0).max(0.0),
            (self.height - amount * 2.0).max(0.0),
        )
    }

    /// Returns what two rectangles share, which can be empty.
    pub fn intersection(&self, other: &Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let width = self.right().min(other.right()) - x;
        let height = self.bottom().min(other.bottom()) - y;
        Self::new(x, y, width.max(0.0), height.max(0.0))
    }

    /// Cuts a strip off the top and returns it with the rest.
    pub fn split_top(&self, height: f32) -> (Self, Self) {
        let height = height.min(self.height);
        let strip = Self::new(self.x, self.y, self.width, height);
        let rest = Self::new(self.x, self.y + height, self.width, self.height - height);
        (strip, rest)
    }

    /// Cuts a strip off the left side and returns it with the rest.
    pub fn split_left(&self, width: f32) -> (Self, Self) {
        let width = width.min(self.width);
        let strip = Self::new(self.x, self.y, width, self.height);
        let rest = Self::new(self.x + width, self.y, self.width - width, self.height);
        (strip, rest)
    }

    pub fn translated(&self, x: f32, y: f32) -> Self {
        Self::new(self.x + x, self.y + y, self.width, self.height)
    }

    /// Resizes the rectangle around its middle.
    pub fn scaled_about_center(&self, factor: f32) -> Self {
        Self::centered_at(self.center(), Size::new(self.width * factor, self.height * factor))
    }

    /// Returns the rectangle part of the way from this one to another.
    pub fn interpolate(&self, end: &Rect, progress: f32) -> Self {
        let mix = |from: f32, to: f32| from + (to - from) * progress;
        Self::new(
            mix(self.x, end.x),
            mix(self.y, end.y),
            mix(self.width, end.width),
            mix(self.height, end.height),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_on_the_right_and_bottom_are_outside() {
        let rect = Rect::new(10.0, 10.0, 20.0, 20.0);
        assert!(rect.contains(Point::new(10.0, 10.0)));
        assert!(!rect.contains(Point::new(30.0, 20.0)));
    }

    #[test]
    fn rectangles_that_do_not_touch_share_nothing() {
        let left = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert_eq!(
            left.intersection(&Rect::new(5.0, 6.0, 10.0, 10.0)),
            Rect::new(5.0, 6.0, 5.0, 4.0)
        );
        assert_eq!(
            left.intersection(&Rect::new(20.0, 0.0, 5.0, 5.0)).size(),
            Size::new(0.0, 5.0)
        );
    }

    #[test]
    fn a_strip_is_never_larger_than_the_rectangle() {
        let (strip, rest) = Rect::new(0.0, 5.0, 10.0, 10.0).split_top(30.0);
        assert_eq!((strip.height, rest.height), (10.0, 0.0));
        let (strip, rest) = Rect::new(5.0, 0.0, 10.0, 10.0).split_left(4.0);
        assert_eq!((strip.width, rest.x, rest.width), (4.0, 9.0, 6.0));
    }

    #[test]
    fn inset_never_gives_a_negative_size() {
        let rect = Rect::new(0.0, 0.0, 10.0, 4.0).inset(3.0);
        assert_eq!(rect.size(), Size::new(4.0, 0.0));
    }

    #[test]
    fn interpolation_reaches_both_ends() {
        let start = Rect::new(0.0, 0.0, 100.0, 50.0);
        let end = Rect::new(20.0, 40.0, 10.0, 10.0);
        assert_eq!(start.interpolate(&end, 0.0), start);
        assert_eq!(start.interpolate(&end, 1.0), end);
    }
}
