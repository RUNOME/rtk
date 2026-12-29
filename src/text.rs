//! Measuring and drawing text.

use cosmic_text::{
    Attrs, Buffer, Color as GlyphColor, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping,
    SwashCache, Weight as FontWeight, Wrap,
};

use crate::{Canvas, Color, Rect, Size};

const LINE_HEIGHT_RATIO: f32 = 1.3;
/// Fonts to use, best first.
const INTERFACE_FONTS: &[&str] = &["Adwaita Sans", "Inter", "Cantarell", "Noto Sans"];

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
}

impl TextStyle {
    pub fn new(size: f32, color: Color) -> Self {
        Self {
            size,
            weight: Weight::Regular,
            color,
            align: Align::Start,
        }
    }

    pub fn weight(self, weight: Weight) -> Self {
        Self { weight, ..self }
    }

    pub fn align(self, align: Align) -> Self {
        Self { align, ..self }
    }
}

/// Holds the installed fonts and the glyphs drawn so far.
pub struct TextEngine {
    fonts: FontSystem,
    glyphs: SwashCache,
    family: Option<&'static str>,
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
        let family = INTERFACE_FONTS.iter().find(is_installed).copied();
        Self {
            fonts,
            glyphs: SwashCache::new(),
            family,
        }
    }

    /// Lays out one line, cut with an ellipsis when it is wider than allowed.
    fn line(&mut self, text: &str, style: TextStyle, scale: f32, max_width: Option<f32>) -> Buffer {
        let size_px = style.size * scale;
        let mut buffer = Buffer::new_empty(Metrics::new(size_px, size_px * LINE_HEIGHT_RATIO));
        buffer.set_wrap(Wrap::None);
        buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
        buffer.set_size(max_width.map(|width| (width * scale).ceil()), None);
        let attributes = Attrs::new()
            .family(self.family.map_or(Family::SansSerif, Family::Name))
            .weight(style.weight.font_weight());
        buffer.set_text(text, &attributes, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
    }

    /// Returns the space one line of text needs.
    pub fn measure(&mut self, text: &str, style: TextStyle) -> Size {
        let buffer = self.line(text, style, 1.0, None);
        Size::new(line_width(&buffer).ceil(), style.size * LINE_HEIGHT_RATIO)
    }

    /// Draws one line in the vertical middle of a rectangle.
    pub fn draw(&mut self, canvas: &mut Canvas, text: &str, rect: Rect, style: TextStyle) {
        let scale = canvas.scale();
        let mut buffer = self.line(text, style, scale, Some(rect.width));
        let free_px = (rect.width * scale - line_width(&buffer)).max(0.0);
        let shift_px = match style.align {
            Align::Start => 0.0,
            Align::Center => free_px / 2.0,
            Align::End => free_px,
        };
        let line_height_px = style.size * scale * LINE_HEIGHT_RATIO;
        let left_px = (rect.x * scale + shift_px).round() as i32;
        let top_px = (rect.y * scale + (rect.height * scale - line_height_px) / 2.0).round() as i32;
        let color = GlyphColor::rgba(style.color.red, style.color.green, style.color.blue, style.color.alpha);
        let Self { fonts, glyphs, .. } = self;
        buffer.draw(fonts, glyphs, color, |x, y, width, height, color| {
            let color = Color {
                red: color.r(),
                green: color.g(),
                blue: color.b(),
                alpha: color.a(),
            };
            for row in 0..height as i32 {
                for column in 0..width as i32 {
                    canvas.blend_pixel(left_px + x + column, top_px + y + row, color);
                }
            }
        });
    }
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
