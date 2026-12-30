//! The space around a window with its shadow and the edges that resize it.

use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use super::ui::CursorIcon;
use crate::{Canvas, Point, Rect, Size};

/// The shadow is this wide, a number that gives whole pixels at every quarter step of the scale.
const SHADOW_WIDTH: u32 = 24;
const SHADOW_OPACITY: f32 = 0.35;
/// How far the shadow lies below the window.
const SHADOW_DROP: f32 = 3.0;
const CORNER_RADIUS: f32 = 15.0;
/// How far outside the window its edges can be grabbed.
const GRAB_WIDTH: f32 = 10.0;
/// How far from a corner an edge resizes in both directions.
const CORNER_REACH: f32 = 16.0;
const BYTES_PER_PIXEL: usize = 4;

/// The space around the content of a window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub content: Size,
    is_floating: bool,
}

impl Frame {
    /// Windows held at the edge of the screen have no space around them.
    pub fn new(content: Size, is_floating: bool) -> Self {
        Self { content, is_floating }
    }

    pub fn margin(&self) -> u32 {
        if self.is_floating { SHADOW_WIDTH } else { 0 }
    }

    pub fn corner_radius(&self) -> f32 {
        if self.is_floating { CORNER_RADIUS } else { 0.0 }
    }

    pub fn outer_size(&self) -> Size {
        let margins = self.margin() as f32 * 2.0;
        Size::new(self.content.width + margins, self.content.height + margins)
    }

    /// Turns a position on the surface into one in the content.
    pub fn content_point(&self, (x, y): (f64, f64)) -> Point {
        let margin = self.margin() as f32;
        Point::new(x as f32 - margin, y as f32 - margin)
    }

    /// Returns the area that reacts to the pointer, relative to the content.
    pub fn grab_area(&self) -> Rect {
        let reach = if self.is_floating { GRAB_WIDTH } else { 0.0 };
        let Size { width, height } = self.content;
        Rect::new(-reach, -reach, width + reach * 2.0, height + reach * 2.0)
    }

    /// Returns the edge at a position outside the content.
    pub fn edge_at(&self, point: Point) -> Option<ResizeEdge> {
        let is_content = Rect::from_size(self.content).contains(point);
        if is_content || !self.grab_area().contains(point) {
            return None;
        }
        let side = |position: f32, length: f32, reach: f32| match position {
            _ if position < reach => -1,
            _ if position >= length - reach => 1,
            _ => 0,
        };
        let is_outside_row = !(0.0..self.content.height).contains(&point.y);
        let is_outside_column = !(0.0..self.content.width).contains(&point.x);
        let reach = |is_corner_possible: bool| if is_corner_possible { CORNER_REACH } else { 0.0 };
        let column = side(point.x, self.content.width, reach(is_outside_row));
        let row = side(point.y, self.content.height, reach(is_outside_column));
        match (column, row) {
            (-1, -1) => Some(ResizeEdge::TopLeft),
            (0, -1) => Some(ResizeEdge::Top),
            (1, -1) => Some(ResizeEdge::TopRight),
            (-1, 0) => Some(ResizeEdge::Left),
            (1, 0) => Some(ResizeEdge::Right),
            (-1, 1) => Some(ResizeEdge::BottomLeft),
            (0, 1) => Some(ResizeEdge::Bottom),
            (1, 1) => Some(ResizeEdge::BottomRight),
            _ => None,
        }
    }

    /// Returns the width of the space around the content in real pixels.
    pub fn margin_px(&self, scale: f32) -> usize {
        (self.margin() as f32 * scale).round() as usize
    }

    /// Writes the content with its shadow as blue, green, red and alpha bytes.
    pub fn compose(&self, content: &Canvas, cache: &mut ShadowCache, out: &mut [u8]) {
        let margin_px = self.margin_px(content.scale());
        let (width_px, height_px) = (content.width_px() as usize, content.height_px() as usize);
        let row_bytes = (width_px + margin_px * 2) * BYTES_PER_PIXEL;
        let (shadow, around) = cache.around(self, content);
        for (row, out_row) in out.chunks_exact_mut(row_bytes).enumerate() {
            let around_row = &around[row * row_bytes..][..row_bytes];
            let content_row = row.checked_sub(margin_px).filter(|row| *row < height_px);
            let Some(content_row) = content_row else {
                out_row.copy_from_slice(around_row);
                continue;
            };
            let start = content_row * width_px * BYTES_PER_PIXEL;
            let pixels = &content.pixels()[start..start + width_px * BYTES_PER_PIXEL];
            let left_end = margin_px * BYTES_PER_PIXEL;
            let right_start = left_end + width_px * BYTES_PER_PIXEL;
            out_row[..left_end].copy_from_slice(&around_row[..left_end]);
            out_row[right_start..].copy_from_slice(&around_row[right_start..]);
            let middle = out_row[left_end..right_start].as_chunks_mut::<BYTES_PER_PIXEL>().0;
            let pixels = pixels.as_chunks::<BYTES_PER_PIXEL>().0;
            for (out, [red, green, blue, alpha]) in middle.iter_mut().zip(pixels) {
                *out = [*blue, *green, *red, *alpha];
            }
            let corner_px = (self.corner_radius() * content.scale()).ceil() as usize;
            if (corner_px..height_px.saturating_sub(corner_px)).contains(&content_row) {
                continue;
            }
            let corner_columns = (0..corner_px).chain(width_px.saturating_sub(corner_px)..width_px);
            for column in corner_columns {
                let out = &mut middle[column];
                let below = f32::from(shadow.alpha(margin_px + column, row));
                let free = 1.0 - round_coverage((column, content_row), (width_px, height_px), corner_px as f32);
                out[3] = out[3].saturating_add((below * free) as u8);
            }
        }
    }
}

/// Returns how much of a pixel lies inside a rectangle with round corners, from 0 to 1.
fn round_coverage((column, row): (usize, usize), (width_px, height_px): (usize, usize), radius_px: f32) -> f32 {
    const PIXEL_MIDDLE: f32 = 0.5;
    let into_corner = |position: usize, length_px: usize| {
        let from_start = position as f32 + PIXEL_MIDDLE;
        let from_edge = from_start.min(length_px as f32 - from_start);
        (radius_px - from_edge).max(0.0)
    };
    let distance = into_corner(column, width_px).hypot(into_corner(row, height_px));
    (radius_px - distance + PIXEL_MIDDLE).clamp(0.0, 1.0)
}

/// Keeps the shadow, which only changes when the window gets another size.
#[derive(Default)]
pub struct ShadowCache {
    drawn: Option<(Shadow, Vec<u8>)>,
}

impl ShadowCache {
    /// Returns the shadow and the pixels around the content, which are empty where the content is.
    fn around(&mut self, frame: &Frame, content: &Canvas) -> (Shadow, &[u8]) {
        let shadow = Shadow::new(frame, content);
        if self.drawn.as_ref().is_none_or(|(drawn, _)| *drawn != shadow) {
            let margin_px = frame.margin_px(content.scale());
            let (width_px, height_px) = (content.width_px() as usize, content.height_px() as usize);
            let row_bytes = (width_px + margin_px * 2) * BYTES_PER_PIXEL;
            let mut pixels = vec![0; row_bytes * (height_px + margin_px * 2)];
            for (row, out_row) in pixels.chunks_exact_mut(row_bytes.max(1)).enumerate() {
                if (margin_px..margin_px + height_px).contains(&row) {
                    let (left, rest) = out_row.split_at_mut(margin_px * BYTES_PER_PIXEL);
                    shadow.fill(left, 0, row);
                    shadow.fill(&mut rest[width_px * BYTES_PER_PIXEL..], margin_px + width_px, row);
                } else {
                    shadow.fill(out_row, 0, row);
                }
            }
            self.drawn = Some((shadow, pixels));
        }
        let pixels = self.drawn.as_ref().map_or(&[][..], |(_, pixels)| pixels);
        (shadow, pixels)
    }
}

/// The dark area that makes a window stand out from what is behind it.
#[derive(Clone, Copy, PartialEq)]
struct Shadow {
    middle_px: Point,
    /// From the middle to where the round corners begin.
    straight_px: Size,
    radius_px: f32,
    width_px: f32,
}

impl Shadow {
    fn new(frame: &Frame, content: &Canvas) -> Self {
        let scale = content.scale();
        let margin_px = frame.margin_px(scale) as f32;
        let half = Size::new(content.width_px() as f32 / 2.0, content.height_px() as f32 / 2.0);
        let radius_px = frame.corner_radius() * scale;
        Self {
            middle_px: Point::new(margin_px + half.width, margin_px + half.height + SHADOW_DROP * scale),
            straight_px: Size::new(half.width - radius_px, half.height - radius_px),
            radius_px,
            width_px: (margin_px - SHADOW_DROP * scale).max(1.0),
        }
    }

    fn alpha(&self, column: usize, row: usize) -> u8 {
        const PIXEL_MIDDLE: f32 = 0.5;
        let beyond = |position: usize, middle: f32, straight: f32| {
            ((position as f32 + PIXEL_MIDDLE - middle).abs() - straight).max(0.0)
        };
        let x = beyond(column, self.middle_px.x, self.straight_px.width);
        let y = beyond(row, self.middle_px.y, self.straight_px.height);
        let distance = (x.hypot(y) - self.radius_px).max(0.0);
        let strength = (1.0 - distance / self.width_px).max(0.0);
        (strength * strength * SHADOW_OPACITY * f32::from(u8::MAX)) as u8
    }

    fn fill(&self, pixels: &mut [u8], first_column: usize, row: usize) {
        for (column, pixel) in pixels.as_chunks_mut::<BYTES_PER_PIXEL>().0.iter_mut().enumerate() {
            *pixel = [0, 0, 0, self.alpha(first_column + column, row)];
        }
    }
}

pub fn edge_cursor(edge: ResizeEdge) -> CursorIcon {
    match edge {
        ResizeEdge::Top => CursorIcon::NResize,
        ResizeEdge::Bottom => CursorIcon::SResize,
        ResizeEdge::Left => CursorIcon::WResize,
        ResizeEdge::Right => CursorIcon::EResize,
        ResizeEdge::TopLeft => CursorIcon::NwResize,
        ResizeEdge::TopRight => CursorIcon::NeResize,
        ResizeEdge::BottomLeft => CursorIcon::SwResize,
        ResizeEdge::BottomRight => CursorIcon::SeResize,
        _ => CursorIcon::Default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Color;

    const CONTENT: Size = Size::new(200.0, 100.0);

    #[test]
    fn edges_and_corners_are_found_outside_the_content() {
        let frame = Frame::new(CONTENT, true);
        let edge = |x, y| frame.edge_at(Point::new(x, y));
        assert_eq!(edge(100.0, 50.0), None);
        assert_eq!(edge(100.0, -3.0), Some(ResizeEdge::Top));
        assert_eq!(edge(5.0, -3.0), Some(ResizeEdge::TopLeft));
        assert_eq!(edge(-3.0, 95.0), Some(ResizeEdge::BottomLeft));
        assert_eq!(edge(203.0, 50.0), Some(ResizeEdge::Right));
        assert_eq!(edge(230.0, 50.0), None);
        assert_eq!(Frame::new(CONTENT, false).edge_at(Point::new(-1.0, 50.0)), None);
    }

    #[test]
    fn the_shadow_fades_and_colors_change_places() {
        let frame = Frame::new(CONTENT, true);
        let mut content = Canvas::new(CONTENT, 1.0);
        content.fill(Rect::from_size(CONTENT), Color::from_rgb(0x01_02_03));
        content.clip_corners(frame.corner_radius());
        let outer = frame.outer_size();
        let mut out = vec![9; (outer.width * outer.height) as usize * BYTES_PER_PIXEL];
        frame.compose(&content, &mut ShadowCache::default(), &mut out);
        let pixel = |x: usize, y: usize| {
            let start = (y * outer.width as usize + x) * BYTES_PER_PIXEL;
            [out[start], out[start + 1], out[start + 2], out[start + 3]]
        };
        assert_eq!(pixel(124, 74), [3, 2, 1, 255]);
        assert_eq!(pixel(0, 0), [0, 0, 0, 0]);
        let below = |y: usize| pixel(124, y)[3];
        assert!(below(125) > below(135) && below(135) > below(146));
        assert!(pixel(25, 25)[3] > 0, "the shadow shows behind the round corner");
    }

    #[test]
    fn a_maximized_window_is_only_content() {
        let frame = Frame::new(CONTENT, false);
        assert_eq!(frame.outer_size(), CONTENT);
        assert_eq!(frame.content_point((5.0, 6.0)), Point::new(5.0, 6.0));
    }
}
