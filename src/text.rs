//! Measuring and drawing text.

use std::{collections::HashMap, rc::Rc};

use cosmic_text::{
    Attrs, Buffer, Color as GlyphColor, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping,
    Style as FontSlant, SwashCache, Weight as FontWeight, Wrap,
};

use unicode_width::UnicodeWidthStr;

use crate::{Canvas, Color, Point, Rect, Size};

pub(crate) const LINE_HEIGHT_RATIO: f32 = 1.3;
/// Fonts to use, best first.
const INTERFACE_FONTS: &[&str] = &["Adwaita Sans", "Inter", "Cantarell", "Noto Sans"];
const MONOSPACE_FONTS: &[&str] = &["Adwaita Mono", "JetBrains Mono", "Source Code Pro", "DejaVu Sans Mono"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontKind {
    #[default]
    Interface,
    /// Every letter has the same width.
    Monospace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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
    pub is_italic: bool,
}

impl TextStyle {
    pub fn new(size: f32, color: Color) -> Self {
        Self {
            size,
            weight: Weight::Regular,
            color,
            align: Align::Start,
            font: FontKind::default(),
            is_italic: false,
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

/// What happens to text that is wider than its space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fit {
    Free,
    Cut,
    Wrapped,
}

impl Fit {
    fn rules(self) -> (Wrap, Ellipsize) {
        match self {
            Self::Free => (Wrap::None, Ellipsize::None),
            Self::Cut => (Wrap::None, Ellipsize::End(EllipsizeHeightLimit::Lines(1))),
            Self::Wrapped => (Wrap::WordOrGlyph, Ellipsize::None),
        }
    }
}

/// Everything that decides where the letters of a text go.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ShapeKey {
    text: String,
    weight: Weight,
    font: FontKind,
    is_italic: bool,
    size_bits: u32,
    line_height_bits: u32,
    width_bits: Option<u32>,
    fit: Fit,
}

/// Remembers laid out text, because most of it is the same in the next picture.
#[derive(Default)]
struct ShapedLines {
    recent: HashMap<ShapeKey, Rc<Buffer>>,
    older: HashMap<ShapeKey, Rc<Buffer>>,
}

impl ShapedLines {
    /// When this many are recent, the ones that were not used since the last time are dropped.
    const MAX_RECENT: usize = 1000;

    fn get(&mut self, key: &ShapeKey) -> Option<Rc<Buffer>> {
        if let Some(buffer) = self.recent.get(key) {
            return Some(buffer.clone());
        }
        let (key, buffer) = self.older.remove_entry(key)?;
        self.insert(key, buffer.clone());
        Some(buffer)
    }

    fn insert(&mut self, key: ShapeKey, buffer: Rc<Buffer>) {
        if self.recent.len() >= Self::MAX_RECENT {
            self.older = std::mem::take(&mut self.recent);
        }
        self.recent.insert(key, buffer);
    }
}

/// Holds the installed fonts and the glyphs drawn so far.
pub struct TextEngine {
    pub(crate) fonts: FontSystem,
    pub(crate) glyphs: SwashCache,
    interface: Family<'static>,
    /// The usual font whose letters have the same width.
    monospace: Family<'static>,
    /// The one a program asked for, or nothing for the usual one.
    wanted_monospace: String,
    /// The one it asked for, if it is installed.
    own_monospace: Option<String>,
    shaped: ShapedLines,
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
            wanted_monospace: String::new(),
            own_monospace: None,
            shaped: ShapedLines::default(),
        }
    }

    pub(crate) fn family(&self, font: FontKind) -> Family<'_> {
        match (font, &self.own_monospace) {
            (FontKind::Interface, _) => self.interface,
            (FontKind::Monospace, Some(name)) => Family::Name(name),
            (FontKind::Monospace, None) => self.monospace,
        }
    }

    /// Uses another font for monospace text, or the usual one for an empty or unknown name.
    pub fn set_monospace(&mut self, name: &str) {
        if self.wanted_monospace == name {
            return;
        }
        let is_installed = self.monospace_fonts().iter().any(|installed| installed == name);
        self.own_monospace = is_installed.then(|| name.to_owned());
        name.clone_into(&mut self.wanted_monospace);
        self.shaped = ShapedLines::default();
    }

    /// Returns the names of the installed fonts whose letters have the same width.
    pub fn monospace_fonts(&self) -> Vec<String> {
        let faces = self.fonts.db().faces().filter(|face| face.monospaced);
        let mut names: Vec<String> = faces
            .filter_map(|face| face.families.first())
            .map(|(name, _)| name.clone())
            // Fonts with only pictures say the same about their letters.
            .filter(|name| !name.contains("Emoji"))
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        names.dedup();
        names
    }

    /// Lays out one line, cut with an ellipsis when it is wider than allowed.
    fn line(&mut self, text: &str, style: TextStyle, scale: f32, max_width: Option<f32>) -> Rc<Buffer> {
        self.lay_out(text, style, scale, max_width, Fit::Cut)
    }

    fn lay_out(&mut self, text: &str, style: TextStyle, scale: f32, max_width: Option<f32>, fit: Fit) -> Rc<Buffer> {
        let line_height_px = style.size * scale * LINE_HEIGHT_RATIO;
        let max_width_px = max_width.map(|width| (width * scale).ceil());
        self.shape(text, style, (style.size * scale, line_height_px), max_width_px, fit)
    }

    /// Lays out text with the given letter size and line height, or finds what was laid out before.
    fn shape(
        &mut self,
        text: &str,
        style: TextStyle,
        (size_px, line_height_px): (f32, f32),
        max_width_px: Option<f32>,
        fit: Fit,
    ) -> Rc<Buffer> {
        let key = ShapeKey {
            text: text.to_owned(),
            weight: style.weight,
            font: style.font,
            is_italic: style.is_italic,
            size_bits: size_px.to_bits(),
            line_height_bits: line_height_px.to_bits(),
            width_bits: max_width_px.map(f32::to_bits),
            fit,
        };
        if let Some(buffer) = self.shaped.get(&key) {
            return buffer;
        }
        let (wrap, ellipsize) = fit.rules();
        let mut buffer = Buffer::new_empty(Metrics::new(size_px, line_height_px));
        buffer.set_wrap(wrap);
        buffer.set_ellipsize(ellipsize);
        buffer.set_size(max_width_px, None);
        let attributes = self.attributes(style);
        buffer.set_text(text, &attributes, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let buffer = Rc::new(buffer);
        self.shaped.insert(key, buffer.clone());
        buffer
    }

    /// Splits a paragraph into lines, where the last allowed line holds all the text that is left.
    pub fn wrap(&mut self, text: &str, style: TextStyle, width: f32, max_lines: usize) -> Vec<String> {
        let buffer = self.lay_out(text, style, 1.0, Some(width), Fit::Wrapped);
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
        let buffer = self.lay_out(text, style, 1.0, None, Fit::Free);
        let mut stops = vec![(0, 0.0)];
        for glyph in buffer.layout_runs().flat_map(|run| run.glyphs.iter()) {
            stops.push((glyph.end, glyph.x + glyph.w));
        }
        stops.sort_by_key(|(byte, _)| *byte);
        stops.dedup_by_key(|(byte, _)| *byte);
        stops
    }

    /// Returns which font to use for a text.
    pub(crate) fn attributes(&self, style: TextStyle) -> Attrs<'_> {
        let slant = if style.is_italic {
            FontSlant::Italic
        } else {
            FontSlant::Normal
        };
        Attrs::new()
            .family(self.family(style.font))
            .weight(style.weight.font_weight())
            .style(slant)
    }

    /// Draws text in columns of a fixed width from the top left corner of its first cell.
    pub fn draw_cells(&mut self, canvas: &mut Canvas, text: &str, at: Point, cell: Size, style: TextStyle) {
        let scale = canvas.scale();
        let sizes_px = (style.size * scale, cell.height * scale);
        let buffer = self.shape(text, style, sizes_px, None, Fit::Free);
        let origin_px = ((at.x * scale).round() as i32, (at.y * scale).round() as i32);
        self.paint(canvas, &buffer, origin_px, style.color, Some(cell.width * scale));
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
        self.paint(canvas, &buffer, (left_px, top_px), style.color, None);
    }

    /// Draws laid out text, where each letter stands at the start of its cell if there are cells.
    fn paint(
        &mut self,
        canvas: &mut Canvas,
        buffer: &Buffer,
        origin_px: (i32, i32),
        color: Color,
        cell_width_px: Option<f32>,
    ) {
        let Self { fonts, glyphs, .. } = self;
        for run in buffer.layout_runs() {
            for glyph in run.glyphs {
                let mut glyph = glyph.clone();
                if let Some(width) = cell_width_px {
                    glyph.x = run.text[..glyph.start].width() as f32 * width;
                }
                let place = glyph.physical((0.0, run.line_y), 1.0);
                let (left, top) = (origin_px.0 + place.x, origin_px.1 + place.y);
                glyphs.with_pixels(fonts, place.cache_key, solid(color), |x, y, shade| {
                    canvas.blend_pixel(left + x, top + y, faded(shade, color.alpha));
                });
            }
        }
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
    fn unknown_fonts_are_not_used() {
        let mut engine = TextEngine::new();
        let usual = engine.family(FontKind::Monospace) == engine.monospace;
        engine.set_monospace("No Such Font 123");
        assert!(usual && engine.family(FontKind::Monospace) == engine.monospace);
        if let Some(name) = engine.monospace_fonts().first() {
            engine.set_monospace(name);
            assert!(engine.family(FontKind::Monospace) == Family::Name(name));
            engine.set_monospace("");
            assert!(engine.family(FontKind::Monospace) == engine.monospace);
        }
    }

    #[test]
    fn remembered_text_looks_the_same_and_does_not_pile_up() {
        let mut engine = TextEngine::new();
        let style = TextStyle::new(14.0, Color::WHITE);
        let picture = |engine: &mut TextEngine| {
            let mut canvas = Canvas::new(Size::new(90.0, 30.0), 1.0);
            engine.draw(&mut canvas, "Settings", Rect::new(0.0, 0.0, 90.0, 30.0), style);
            canvas.pixels().to_vec()
        };
        let first = picture(&mut engine);
        assert!(first == picture(&mut engine));
        for number in 0..ShapedLines::MAX_RECENT * 3 {
            engine.measure(&number.to_string(), style);
        }
        let remembered = engine.shaped.recent.len() + engine.shaped.older.len();
        assert!(remembered <= ShapedLines::MAX_RECENT * 2);
        assert!(first == picture(&mut engine));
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
