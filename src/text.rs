//! Measuring and drawing text.

use cosmic_text::{
    Attrs, Buffer, Color as GlyphColor, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping,
    SwashCache, Weight as FontWeight, Wrap,
};

use unicode_width::UnicodeWidthStr;

use crate::{Canvas, Color, Point, Rect, Size};

pub(crate) const LINE_HEIGHT_RATIO: f32 = 1.3;
/// Fonts to use, best first.
const INTERFACE_FONTS: &[&str] = &["Adwaita Sans", "Inter", "Cantarell", "Noto Sans"];
const MONOSPACE_FONTS: &[&str] = &["Adwaita Mono", "JetBrains Mono", "Source Code Pro", "DejaVu Sans Mono"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontKind {
    #[default]
    Interface,
    /// Every letter has the same width.
    Monospace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Weight {
    #[default]
    Regular,
    Bold,
    Heavy,
}

impl Weight {
    fn font_weight(self) -> FontWeight {
        match self {
            Weight::Regular => FontWeight::NORMAL,
            Weight::Bold => FontWeight::BOLD,
            Weight::Heavy => FontWeight::EXTRA_BOLD,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub weight: Weight,
    pub color: Color,
    pub align: Align,
    pub font: FontKind,
}

impl TextStyle {
    pub fn new(size: f32, color: Color) -> Self {
        Self {
            size,
            weight: Weight::Regular,
            color,
            align: Align::Start,
            font: FontKind::default(),
        }
    }

    pub fn weight(self, weight: Weight) -> Self {
        Self { weight, ..self }
    }

    pub fn monospace(self) -> Self {
        let font = FontKind::Monospace;
        Self { font, ..self }
    }

    pub fn align(self, align: Align) -> Self {
        Self { align, ..self }
    }
}

/// Holds the installed fonts and the glyphs drawn so far.
pub struct TextEngine {
    pub(crate) fonts: FontSystem,
    pub(crate) glyphs: SwashCache,
    interface: Family<'static>,
    monospace: Family<'static>,
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    /// Loads the installed fonts, which takes a moment.
    pub fn new() -> Self {
        let fonts = FontSystem::new();
        let is_installed = |name: &&&str| {
            fonts
                .db()
                .faces()
                .any(|face| face.families.iter().any(|(family, _)| family == **name))
        };
        let best = |names: &[&'static str]| names.iter().find(is_installed).copied().map(Family::Name);
        let interface = best(INTERFACE_FONTS).unwrap_or(Family::SansSerif);
        let monospace = best(MONOSPACE_FONTS).unwrap_or(Family::Monospace);
        Self {
            fonts,
            glyphs: SwashCache::new(),
            interface,
            monospace,
        }
    }

    pub(crate) fn family(&self, font: FontKind) -> Family<'static> {
        match font {
            FontKind::Interface => self.interface,
            FontKind::Monospace => self.monospace,
        }
    }

    /// Lays out one line, cut with an ellipsis when it is wider than allowed.
    fn line(&mut self, text: &str, style: TextStyle, scale: f32, max_width: Option<f32>) -> Buffer {
        let end = Ellipsize::End(EllipsizeHeightLimit::Lines(1));
        self.lay_out(text, style, scale, max_width, (Wrap::None, end))
    }

    fn lay_out(
        &mut self,
        text: &str,
        style: TextStyle,
        scale: f32,
        max_width: Option<f32>,
        (wrap, ellipsize): (Wrap, Ellipsize),
    ) -> Buffer {
        let size_px = style.size * scale;
        let mut buffer = Buffer::new_empty(Metrics::new(size_px, size_px * LINE_HEIGHT_RATIO));
        buffer.set_wrap(wrap);
        buffer.set_ellipsize(ellipsize);
        buffer.set_size(max_width.map(|width| (width * scale).ceil()), None);
        let attributes = Attrs::new()
            .family(self.family(style.font))
            .weight(style.weight.font_weight());
        buffer.set_text(text, &attributes, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
    }

    /// Splits a paragraph into lines, where the last allowed line holds all the text that is left.
    pub fn wrap(&mut self, text: &str, style: TextStyle, width: f32, max_lines: usize) -> Vec<String> {
        let buffer = self.lay_out(text, style, 1.0, Some(width), (Wrap::WordOrGlyph, Ellipsize::None));
        let mut lines: Vec<String> = Vec::new();
        for run in buffer.layout_runs() {
            let start = run.glyphs.iter().map(|glyph| glyph.start).min().unwrap_or_default();
            let end = run.glyphs.iter().map(|glyph| glyph.end).max().unwrap_or_default();
            let part = run.text[start..end].trim();
            let is_full = lines.len() >= max_lines;
            match lines.last_mut() {
                Some(last) if is_full => {
                    last.push(' ');
                    last.push_str(part);
                }
                _ => lines.push(part.to_owned()),
            }
        }
        lines
    }

    /// Returns where a caret can stand in one line, as the byte in the text and the distance from the start.
    pub fn caret_stops(&mut self, text: &str, style: TextStyle) -> Vec<(usize, f32)> {
        let buffer = self.lay_out(text, style, 1.0, None, (Wrap::None, Ellipsize::None));
        let mut stops = vec![(0, 0.0)];
        for glyph in buffer.layout_runs().flat_map(|run| run.glyphs.iter()) {
            stops.push((glyph.end, glyph.x + glyph.w));
        }
        stops.sort_by_key(|(byte, _)| *byte);
        stops.dedup_by_key(|(byte, _)| *byte);
        stops
    }

    /// Draws text in columns of a fixed width from the top left corner of its first cell.
    pub fn draw_cells(&mut self, canvas: &mut Canvas, text: &str, at: Point, cell: Size, style: TextStyle) {
        let scale = canvas.scale();
        let size_px = style.size * scale;
        let mut buffer = Buffer::new_empty(Metrics::new(size_px, cell.height * scale));
        buffer.set_wrap(Wrap::None);
        let attributes = Attrs::new().family(self.monospace).weight(style.weight.font_weight());
        buffer.set_text(text, &attributes, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let origin_px = ((at.x * scale).round() as i32, (at.y * scale).round() as i32);
        // Each letter stands at the start of its cell, however wide the font makes it.
        for run in buffer.layout_runs() {
            for glyph in run.glyphs {
                let mut glyph = glyph.clone();
                glyph.x = run.text[..glyph.start].width() as f32 * cell.width * scale;
                let place = glyph.physical((0.0, run.line_y), 1.0);
                let color = solid(style.color);
                let Self { fonts, glyphs, .. } = self;
                glyphs.with_pixels(fonts, place.cache_key, color, |x, y, color| {
                    let (x, y) = (origin_px.0 + place.x + x, origin_px.1 + place.y + y);
                    canvas.blend_pixel(x, y, faded(color, style.color.alpha));
                });
            }
        }
    }

    /// Returns the space one line of text needs.
    pub fn measure(&mut self, text: &str, style: TextStyle) -> Size {
        let buffer = self.line(text, style, 1.0, None);
        Size::new(line_width(&buffer).ceil(), style.size * LINE_HEIGHT_RATIO)
    }

    /// Returns the height of a paragraph that is cut after the given number of lines.
    pub fn paragraph_height(&mut self, text: &str, style: TextStyle, width: f32, max_lines: usize) -> f32 {
        let lines = self.wrap(text, style, width, max_lines).len();
        (lines as f32 * style.size * LINE_HEIGHT_RATIO).ceil()
    }

    /// Draws a paragraph from the top of a rectangle, cut after the given number of lines.
    pub fn draw_paragraph(&mut self, canvas: &mut Canvas, text: &str, rect: Rect, style: TextStyle, max_lines: usize) {
        let line_height = style.size * LINE_HEIGHT_RATIO;
        for (index, line) in self.wrap(text, style, rect.width, max_lines).iter().enumerate() {
            let y = rect.y + index as f32 * line_height;
            self.draw(canvas, line, Rect::new(rect.x, y, rect.width, line_height), style);
        }
    }

    /// Draws one line in the vertical middle of a rectangle.
    pub fn draw(&mut self, canvas: &mut Canvas, text: &str, rect: Rect, style: TextStyle) {
        let scale = canvas.scale();
        let buffer = self.line(text, style, scale, Some(rect.width));
        let free_px = (rect.width * scale - line_width(&buffer)).max(0.0);
        let shift_px = match style.align {
            Align::Start => 0.0,
            Align::Center => free_px / 2.0,
            Align::End => free_px,
        };
        let line_height_px = style.size * scale * LINE_HEIGHT_RATIO;
        let left_px = (rect.x * scale + shift_px).round() as i32;
        let top_px = (rect.y * scale + (rect.height * scale - line_height_px) / 2.0).round() as i32;
        self.paint(canvas, buffer, (left_px, top_px), style.color);
    }

    fn paint(&mut self, canvas: &mut Canvas, mut buffer: Buffer, origin_px: (i32, i32), color: Color) {
        let (left_px, top_px) = origin_px;
        let opacity = color.alpha;
        let color = solid(color);
        let Self { fonts, glyphs, .. } = self;
        buffer.draw(fonts, glyphs, color, |x, y, width, height, color| {
            let color = faded(color, opacity);
            for row in 0..height as i32 {
                for column in 0..width as i32 {
                    canvas.blend_pixel(left_px + x + column, top_px + y + row, color);
                }
            }
        });
    }
}

/// The glyph painter ignores opacity, so it gets the color without it.
pub(crate) fn solid(color: Color) -> GlyphColor {
    GlyphColor::rgb(color.red, color.green, color.blue)
}

pub(crate) fn faded(color: GlyphColor, opacity: u8) -> Color {
    let alpha = u16::from(color.a()) * u16::from(opacity) / u16::from(u8::MAX);
    Color::from_channels(color.r(), color.g(), color.b(), alpha as u8)
}

fn line_width(buffer: &Buffer) -> f32 {
    buffer.layout_runs().map(|run| run.line_w).fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longer_text_is_wider() {
        let mut engine = TextEngine::new();
        let style = TextStyle::new(14.0, Color::WHITE);
        assert!(engine.measure("Settings", style).width > engine.measure("Set", style).width);
    }

    #[test]
    fn paragraphs_wrap_until_the_last_allowed_line() {
        const WIDTH: f32 = 100.0;
        let mut engine = TextEngine::new();
        let style = TextStyle::new(10.0, Color::WHITE);
        let long = "Several words that do not fit in one line and not in two lines either";
        let height = |engine: &mut TextEngine, text: &str, lines| engine.paragraph_height(text, style, WIDTH, lines);
        let line = height(&mut engine, "Short", 3);
        let lines = engine.wrap(long, style, WIDTH, 2);
        assert_eq!(lines.join(" "), long);
        assert_eq!(lines.len(), 2);
        assert_eq!(height(&mut engine, long, 3), line * 3.0);
        assert_eq!(height(&mut engine, "One\nTwo", 3), line * 2.0);
    }

    #[test]
    fn a_caret_stops_after_every_letter() {
        let mut engine = TextEngine::new();
        let style = TextStyle::new(14.0, Color::WHITE);
        let stops = engine.caret_stops("né x", style);
        assert_eq!(stops.iter().map(|(byte, _)| *byte).collect::<Vec<_>>(), [0, 1, 3, 4, 5]);
        assert!(stops.windows(2).all(|pair| pair[0].1 < pair[1].1));
        assert_eq!(engine.caret_stops("", style), [(0, 0.0)]);
    }

    #[test]
    fn letters_in_cells_do_not_drift() {
        const CELL: Size = Size::new(20.0, 20.0);
        let mut engine = TextEngine::new();
        let mut canvas = Canvas::new(Size::new(400.0, 20.0), 1.0);
        let style = TextStyle::new(14.0, Color::WHITE);
        engine.draw_cells(&mut canvas, "                 I", Point::default(), CELL, style);
        let row_bytes = canvas.width_px() as usize * 4;
        let first = canvas
            .pixels()
            .chunks(row_bytes)
            .filter_map(|row| row.iter().position(|byte| *byte > 0))
            .min();
        let column = first.expect("the letter is on the canvas") as f32 / 4.0 / CELL.width;
        assert_eq!(column.floor(), 17.0);
    }

    #[test]
    fn faded_text_is_not_solid() {
        const HALF: f32 = 0.5;
        let mut engine = TextEngine::new();
        let mut strongest = |opacity: f32| {
            let mut canvas = Canvas::new(Size::new(40.0, 40.0), 1.0);
            let style = TextStyle::new(30.0, Color::WHITE.with_opacity(opacity)).weight(Weight::Heavy);
            engine.draw(&mut canvas, "I", Rect::new(0.0, 0.0, 40.0, 40.0), style);
            canvas.pixels().iter().copied().max()
        };
        assert_eq!(strongest(1.0), Some(u8::MAX));
        assert!((126..=129).contains(&strongest(HALF).unwrap_or_default()));
    }

    #[test]
    fn text_stays_inside_its_rectangle() {
        let mut engine = TextEngine::new();
        let mut canvas = Canvas::new(Size::new(200.0, 30.0), 1.0);
        let rect = Rect::new(0.0, 0.0, 60.0, 30.0);
        let style = TextStyle::new(14.0, Color::WHITE);
        engine.draw(&mut canvas, "A very long window title", rect, style);
        let row_bytes = canvas.width_px() as usize * 4;
        let is_empty_after = |limit: usize| {
            canvas
                .pixels()
                .chunks(row_bytes)
                .all(|row| row[limit * 4..].iter().all(|byte| *byte == 0))
        };
        assert!(!is_empty_after(0));
        assert!(is_empty_after(64));
    }
}
