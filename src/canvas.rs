//! A picture in memory that shapes, text and icons are drawn on.

use resvg::tiny_skia::{
    self, FillRule, FilterQuality, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, PremultipliedColorU8, Stroke,
    Transform,
};

use crate::{Color, Point, Rect, Size};

const BYTES_PER_PIXEL: usize = 4;

/// Control point distance that makes a cubic curve follow a quarter circle.
const QUARTER_CIRCLE_CONTROL: f32 = 0.552_284_8;

/// Positions are logical pixels, which the canvas turns into real ones.
#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    pixmap: Pixmap,
    scale: f32,
    /// Turns positions into pixels so that the size given fills the last pixel too.
    fit: Transform,
    /// The pixel of the whole picture that is the top left one here.
    origin_px: (i32, i32),
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.red, color.green, color.blue, color.alpha);
    paint.anti_alias = true;
    paint
}

fn rounded_path(rect: Rect, radius: f32) -> Option<Path> {
    let radius = radius.clamp(0.0, rect.width.min(rect.height) / 2.0);
    let bend = radius * (1.0 - QUARTER_CIRCLE_CONTROL);
    let (left, top, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());
    let mut path = PathBuilder::new();
    path.move_to(left + radius, top);
    path.line_to(right - radius, top);
    path.cubic_to(right - bend, top, right, top + bend, right, top + radius);
    path.line_to(right, bottom - radius);
    path.cubic_to(right, bottom - bend, right - bend, bottom, right - radius, bottom);
    path.line_to(left + radius, bottom);
    path.cubic_to(left + bend, bottom, left, bottom - bend, left, bottom - radius);
    path.line_to(left, top + radius);
    path.cubic_to(left, top + bend, left + bend, top, left + radius, top);
    path.close();
    path.finish()
}

/// Lays a premultiplied color over another one.
fn blend(over: PremultipliedColorU8, under: PremultipliedColorU8) -> Option<PremultipliedColorU8> {
    let rest = u16::from(u8::MAX - over.alpha());
    let mix = |top: u8, bottom: u8| top.saturating_add((u16::from(bottom) * rest / u16::from(u8::MAX)) as u8);
    let alpha = mix(over.alpha(), under.alpha());
    PremultipliedColorU8::from_rgba(
        mix(over.red(), under.red()).min(alpha),
        mix(over.green(), under.green()).min(alpha),
        mix(over.blue(), under.blue()).min(alpha),
        alpha,
    )
}

/// Keeps only a share of a pixel, where 255 is all of it.
fn thinned(pixel: PremultipliedColorU8, share: u8) -> PremultipliedColorU8 {
    let keep = |channel: u8| (u16::from(channel) * u16::from(share) / u16::from(u8::MAX)) as u8;
    let (red, green, blue) = (keep(pixel.red()), keep(pixel.green()), keep(pixel.blue()));
    PremultipliedColorU8::from_rgba(red, green, blue, keep(pixel.alpha())).unwrap_or(PremultipliedColorU8::TRANSPARENT)
}

impl Canvas {
    /// Creates an empty canvas, at least one pixel in size.
    pub fn new(size: Size, scale: f32) -> Self {
        // Pictures are shown at whole points, so this is the number of pixels they cover on the screen.
        let pixels = |length: f32| ((length.round() * scale).round() as u32).max(1);
        let pixmap = Pixmap::new(pixels(size.width), pixels(size.height)).expect("a canvas has a valid size");
        let ratio = |pixels: u32, length: f32| if length > 0.0 { pixels as f32 / length } else { scale };
        let fit = Transform::from_scale(ratio(pixmap.width(), size.width), ratio(pixmap.height(), size.height));
        Self {
            pixmap,
            scale,
            fit,
            origin_px: (0, 0),
        }
    }

    /// Creates an empty canvas for one area of this one, which cuts off everything outside the area.
    pub fn part(&self, area: Rect) -> Self {
        let pixel = |length: f32| (length * self.scale).round() as i32;
        let (left, top) = (pixel(area.x), pixel(area.y));
        let length = |start: i32, end: f32| u32::try_from(pixel(end) - start).unwrap_or_default().max(1);
        let pixmap = Pixmap::new(length(left, area.right()), length(top, area.bottom()));
        let origin_px = (left, top);
        Self {
            pixmap: pixmap.expect("a canvas has a valid size"),
            scale: self.scale,
            fit: Transform::from_translate(-origin_px.0 as f32, -origin_px.1 as f32).pre_scale(self.scale, self.scale),
            origin_px,
        }
    }

    /// Lays a part over the area it was made for.
    pub fn draw_part(&mut self, part: &Self) {
        let left = part.origin_px.0 - self.origin_px.0;
        let top = part.origin_px.1 - self.origin_px.1;
        let paint = PixmapPaint::default();
        self.pixmap
            .draw_pixmap(left, top, part.pixmap.as_ref(), &paint, Transform::identity(), None);
    }

    /// Draws something of which only a rounded area stays.
    pub fn draw_rounded(&mut self, area: Rect, radius: f32, draw: impl FnOnce(&mut Self)) {
        let mut part = self.part(area);
        draw(&mut part);
        part.clip_corners(radius);
        self.draw_part(&part);
    }

    /// Makes an empty canvas for something that is shown next to this one.
    pub fn sibling(&self, size: Size) -> Self {
        Self::new(size, self.scale)
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn width_px(&self) -> u32 {
        self.pixmap.width()
    }

    pub fn height_px(&self) -> u32 {
        self.pixmap.height()
    }

    /// Returns the pixels as premultiplied red, green, blue and alpha bytes.
    pub fn pixels(&self) -> &[u8] {
        self.pixmap.data()
    }

    /// Returns the first and the last row that differ from another picture of the same size.
    pub fn changed_rows(&self, before: &Self) -> Option<(usize, usize)> {
        let row_bytes = self.pixmap.width() as usize * BYTES_PER_PIXEL;
        let mut rows = self
            .pixels()
            .chunks_exact(row_bytes)
            .zip(before.pixels().chunks_exact(row_bytes));
        let is_changed = |(now, before): (&[u8], &[u8])| now != before;
        let first = rows.position(is_changed)?;
        let after = rows.rposition(is_changed).map_or(0, |row| row + 1);
        Some((first, first + after))
    }

    fn transform(&self) -> Transform {
        self.fit
    }

    pub fn fill_rounded(&mut self, rect: Rect, radius: f32, color: Color) {
        if let Some(path) = rounded_path(rect, radius) {
            let transform = self.transform();
            self.pixmap
                .fill_path(&path, &paint(color), FillRule::Winding, transform, None);
        }
    }

    pub fn fill(&mut self, rect: Rect, color: Color) {
        let Some(area) = tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.width, rect.height) else {
            return;
        };
        let transform = self.transform();
        self.pixmap.fill_rect(area, &paint(color), transform, None);
    }

    pub fn fill_circle(&mut self, center: Point, radius: f32, color: Color) {
        let diameter = radius * 2.0;
        self.fill_rounded(Rect::centered_at(center, Size::new(diameter, diameter)), radius, color);
    }

    /// Draws a line just inside the edge of a rounded rectangle.
    pub fn stroke_rounded(&mut self, rect: Rect, radius: f32, width: f32, color: Color) {
        let half = width / 2.0;
        if let Some(path) = rounded_path(rect.inset(half), radius - half) {
            let stroke = Stroke {
                width,
                ..Stroke::default()
            };
            let transform = self.transform();
            self.pixmap.stroke_path(&path, &paint(color), &stroke, transform, None);
        }
    }

    /// Draws a circle with a thin edge that is filled on the left side.
    pub fn fill_half_circle(&mut self, rect: Rect, color: Color) {
        const EDGE_WIDTH_SHARE: f32 = 0.125;
        let radius = rect.width / 2.0;
        self.stroke_rounded(rect, radius, rect.width * EDGE_WIDTH_SHARE, color);
        let bend = radius * QUARTER_CIRCLE_CONTROL;
        let center = rect.center();
        let mut path = PathBuilder::new();
        path.move_to(center.x, rect.y);
        path.cubic_to(center.x - bend, rect.y, rect.x, center.y - bend, rect.x, center.y);
        path.cubic_to(
            rect.x,
            center.y + bend,
            center.x - bend,
            rect.bottom(),
            center.x,
            rect.bottom(),
        );
        path.close();
        if let Some(path) = path.finish() {
            let transform = self.transform();
            self.pixmap
                .fill_path(&path, &paint(color), FillRule::Winding, transform, None);
        }
    }

    /// Draws connected lines with round ends.
    pub fn stroke_lines(&mut self, points: &[Point], width: f32, color: Color) {
        let Some((first, rest)) = points.split_first() else {
            return;
        };
        let mut path = PathBuilder::new();
        path.move_to(first.x, first.y);
        for point in rest {
            path.line_to(point.x, point.y);
        }
        let stroke = Stroke {
            width,
            line_cap: resvg::tiny_skia::LineCap::Round,
            line_join: resvg::tiny_skia::LineJoin::Round,
            ..Stroke::default()
        };
        if let Some(path) = path.finish() {
            let transform = self.transform();
            self.pixmap.stroke_path(&path, &paint(color), &stroke, transform, None);
        }
    }

    /// Fills the shape between corners.
    pub fn fill_shape(&mut self, corners: &[Point], color: Color) {
        let mut path = PathBuilder::new();
        for (index, corner) in corners.iter().enumerate() {
            if index == 0 {
                path.move_to(corner.x, corner.y);
            } else {
                path.line_to(corner.x, corner.y);
            }
        }
        path.close();
        if let Some(path) = path.finish() {
            let transform = self.transform();
            self.pixmap
                .fill_path(&path, &paint(color), FillRule::Winding, transform, None);
        }
    }

    /// Draws a picture stretched over a rectangle.
    pub fn draw_picture(&mut self, picture: &Pixmap, rect: Rect) {
        let transform = Transform::from_row(
            rect.width * self.fit.sx / picture.width() as f32,
            0.0,
            0.0,
            rect.height * self.fit.sy / picture.height() as f32,
            rect.x * self.fit.sx + self.fit.tx,
            rect.y * self.fit.sy + self.fit.ty,
        );
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        self.pixmap.draw_pixmap(0, 0, picture.as_ref(), &paint, transform, None);
    }

    /// Removes everything outside rounded corners.
    pub fn clip_corners(&mut self, radius: f32) {
        let whole = Rect::new(
            -self.fit.tx / self.fit.sx,
            -self.fit.ty / self.fit.sy,
            self.pixmap.width() as f32 / self.fit.sx,
            self.pixmap.height() as f32 / self.fit.sy,
        );
        let Some(path) = rounded_path(whole, radius).filter(|_| radius > 0.0) else {
            return;
        };
        let (width_px, height_px) = (self.pixmap.width(), self.pixmap.height());
        let corner_px = ((radius * self.fit.sx.max(self.fit.sy)).ceil() as u32)
            .min(width_px.div_ceil(2))
            .min(height_px.div_ceil(2));
        // Only the corners change, so the rest of a large window is not touched.
        for left in [0, width_px - corner_px] {
            for top in [0, height_px - corner_px] {
                self.clip_part(&path, (left, top), corner_px);
            }
        }
    }

    /// Removes what is outside a path in one square of the canvas.
    fn clip_part(&mut self, path: &Path, (left, top): (u32, u32), side_px: u32) {
        let Some(mut mask) = Mask::new(side_px, side_px) else {
            return;
        };
        let place = self.transform().post_translate(-(left as f32), -(top as f32));
        mask.fill_path(path, FillRule::Winding, true, place);
        let width_px = self.pixmap.width();
        let pixels = self.pixmap.pixels_mut();
        for (row, shares) in (top..).zip(mask.data().chunks_exact(side_px as usize)) {
            let start = (row * width_px + left) as usize;
            for (pixel, share) in pixels[start..].iter_mut().zip(shares) {
                *pixel = thinned(*pixel, *share);
            }
        }
    }

    /// Blends one real pixel, ignoring positions outside the canvas.
    pub(crate) fn blend_pixel(&mut self, x: i32, y: i32, color: Color) {
        // Most pixels around a letter are empty.
        if color.alpha == 0 {
            return;
        }
        let (left, top) = self.origin_px;
        let (Ok(x), Ok(y)) = (u32::try_from(x - left), u32::try_from(y - top)) else {
            return;
        };
        if x >= self.pixmap.width() || y >= self.pixmap.height() {
            return;
        }
        let index = (y * self.pixmap.width() + x) as usize;
        let over = color.premultiplied();
        let pixel = &mut self.pixmap.pixels_mut()[index];
        if let Some(mixed) = blend(over, *pixel) {
            *pixel = mixed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(canvas: &Canvas, x: u32, y: u32) -> u8 {
        canvas.pixmap.pixel(x, y).expect("the pixel is on the canvas").alpha()
    }

    #[test]
    fn a_part_of_a_part_lands_in_the_same_place() {
        const INNER: Rect = Rect::new(20.0, 30.0, 10.0, 10.0);
        let direct = {
            let mut canvas = Canvas::new(Size::new(60.0, 60.0), 1.0);
            canvas.fill(INNER, Color::WHITE);
            canvas
        };
        let mut canvas = Canvas::new(Size::new(60.0, 60.0), 1.0);
        let mut outer = canvas.part(Rect::new(10.0, 15.0, 40.0, 40.0));
        let mut inner = outer.part(INNER);
        inner.fill(Rect::new(0.0, 0.0, 60.0, 60.0), Color::WHITE);
        outer.draw_part(&inner);
        canvas.draw_part(&outer);
        assert!(canvas.pixels() == direct.pixels());
    }

    #[test]
    fn scale_changes_the_number_of_pixels() {
        let canvas = Canvas::new(Size::new(10.0, 5.0), 1.5);
        assert_eq!((canvas.width_px(), canvas.height_px()), (15, 8));
    }

    #[test]
    fn a_filled_canvas_has_no_faded_edge_at_any_scale() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for length in [1.0, 7.0, 33.0] {
                let mut canvas = Canvas::new(Size::new(length, length), scale);
                canvas.fill(Rect::new(0.0, 0.0, length, length), Color::WHITE);
                let is_solid = canvas.pixmap.pixels().iter().all(|pixel| pixel.alpha() == u8::MAX);
                assert!(is_solid, "{length} points at scale {scale}");
            }
        }
    }

    #[test]
    fn rounded_corners_stay_empty() {
        let mut canvas = Canvas::new(Size::new(40.0, 40.0), 1.0);
        canvas.fill_rounded(Rect::new(0.0, 0.0, 40.0, 40.0), 20.0, Color::WHITE);
        assert_eq!(alpha_at(&canvas, 0, 0), 0);
        assert_eq!(alpha_at(&canvas, 20, 20), u8::MAX);
    }

    #[test]
    fn clipping_leaves_a_round_corner_and_everything_else() {
        let mut canvas = Canvas::new(Size::new(60.0, 40.0), 1.0);
        canvas.fill(Rect::new(0.0, 0.0, 60.0, 40.0), Color::WHITE);
        canvas.clip_corners(10.0);
        for (x, y) in [(0, 0), (59, 0), (0, 39), (59, 39)] {
            assert_eq!(alpha_at(&canvas, x, y), 0);
        }
        for (x, y) in [(10, 0), (0, 10), (5, 5), (59, 29), (30, 20)] {
            assert_eq!(alpha_at(&canvas, x, y), u8::MAX);
        }
    }

    #[test]
    fn changed_rows_are_found() {
        let before = Canvas::new(Size::new(20.0, 20.0), 1.0);
        let mut now = before.clone();
        assert_eq!(now.changed_rows(&before), None);
        now.fill(Rect::new(3.0, 4.0, 2.0, 1.0), Color::WHITE);
        assert_eq!(now.changed_rows(&before), Some((4, 4)));
        now.fill(Rect::new(3.0, 19.0, 2.0, 1.0), Color::WHITE);
        assert_eq!(now.changed_rows(&before), Some((4, 19)));
    }

    #[test]
    fn a_half_circle_is_filled_on_the_left() {
        let mut canvas = Canvas::new(Size::new(16.0, 16.0), 1.0);
        canvas.fill_half_circle(Rect::new(0.0, 0.0, 16.0, 16.0), Color::WHITE);
        assert_eq!(alpha_at(&canvas, 5, 8), u8::MAX);
        assert_eq!(alpha_at(&canvas, 10, 8), 0);
    }

    #[test]
    fn a_part_keeps_positions_and_cuts_off_the_rest() {
        let mut canvas = Canvas::new(Size::new(40.0, 40.0), 1.5);
        let mut part = canvas.part(Rect::new(10.0, 10.0, 20.0, 20.0));
        part.fill(Rect::new(0.0, 0.0, 20.0, 40.0), Color::WHITE);
        part.blend_pixel(40, 40, Color::WHITE);
        canvas.draw_part(&part);
        let filled = |x, y| alpha_at(&canvas, x, y) == u8::MAX;
        assert!(filled(15, 15) && filled(29, 44) && filled(40, 40));
        assert!(!filled(14, 15) && !filled(15, 14) && !filled(30, 20) && !filled(20, 45));
    }

    #[test]
    fn pixels_outside_the_canvas_are_ignored() {
        let mut canvas = Canvas::new(Size::new(2.0, 2.0), 1.0);
        canvas.blend_pixel(-1, 0, Color::WHITE);
        canvas.blend_pixel(0, 2, Color::WHITE);
        assert!(canvas.pixels().iter().all(|byte| *byte == 0));
    }
}
