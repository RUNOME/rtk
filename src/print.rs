//! Puts text on pages, as a PDF for a printer.

use std::{collections::HashMap, ops::Range, rc::Rc, slice};

use cosmic_text::{
    AttrsList, Buffer, LayoutGlyph, LayoutRun, Metrics, Shaping, Wrap,
    fontdb::{ID, Weight as FontWeight},
};
use krilla::{
    Document,
    color::rgb,
    geom::Point as PagePoint,
    metadata::Metadata,
    num::NormalizedF32,
    page::PageSettings,
    paint::Fill,
    surface::Surface,
    text::{Font, GlyphId, KrillaGlyph, Tag},
};

use crate::{
    Color, Point, Rect, Size, TextEngine, TextStyle,
    text::{LINE_HEIGHT_RATIO, faded, solid},
};

/// The space between the title or the page number and the text, in points.
const TITLE_GAP: f32 = 12.0;
const TITLE_SIZE: f32 = 9.0;
const NUMBER_GAP: f32 = 10.0;
const NUMBER_COLOR: Color = Color::from_rgb(0x77_76_7b);

/// A sheet of paper, measured in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub size: Size,
    /// The part inside of the margins.
    pub inside: Rect,
}

/// A line of the text with the parts that have a color of their own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrintLine {
    pub text: String,
    pub parts: Vec<(Range<usize>, Color)>,
}

/// A text for a printer.
#[derive(Clone, Copy, Debug)]
pub struct PrintJob<'a> {
    pub title: &'a str,
    pub paper: Paper,
    /// How the text looks, with its size in points.
    pub style: TextStyle,
    /// How many letters a tab is wide at most.
    pub tab_width: u16,
    pub has_line_numbers: bool,
    pub lines: &'a [PrintLine],
    /// The pages to print, counted from 0, or nothing for all of them.
    pub pages: Option<&'a [Range<usize>]>,
}

type FontKey = (ID, FontWeight);

/// Letters next to each other that look the same.
struct Strip {
    font: FontKey,
    size: f32,
    color: Color,
    /// The start of the baseline.
    at: Point,
    text: Rc<str>,
    glyphs: Vec<KrillaGlyph>,
}

type Page = Vec<Strip>;

/// Returns the glyph with its sizes in relation to the letter size.
fn page_glyph(glyph: &LayoutGlyph) -> KrillaGlyph {
    KrillaGlyph::new(
        GlyphId::new(u32::from(glyph.glyph_id)),
        glyph.w / glyph.font_size,
        glyph.x_offset,
        glyph.y_offset,
        0.0,
        glyph.start..glyph.end,
        None,
    )
}

/// Splits one row of laid out text where the font or color changes.
fn strips(run: &LayoutRun, text: &Rc<str>, at: Point, usual: Color) -> Vec<Strip> {
    let mut strips: Vec<Strip> = Vec::new();
    let mut end = f32::NAN;
    for glyph in run.glyphs {
        // Fonts show a box for a tab, which is only a gap.
        if run.text[glyph.start..glyph.end].starts_with('\t') {
            continue;
        }
        let font = (glyph.font_id, glyph.font_weight);
        let color = glyph.color_opt.map_or(usual, |color| faded(color, u8::MAX));
        let goes_on = |strip: &&mut Strip| strip.font == font && strip.color == color && glyph.x == end;
        match strips.last_mut().filter(goes_on) {
            Some(strip) => strip.glyphs.push(page_glyph(glyph)),
            None => strips.push(Strip {
                font,
                size: glyph.font_size,
                color,
                at: Point::new(at.x + glyph.x, at.y),
                text: text.clone(),
                glyphs: vec![page_glyph(glyph)],
            }),
        }
        end = glyph.x + glyph.w;
    }
    strips
}

/// Loads each font once for the whole document.
#[derive(Default)]
struct PageFonts(HashMap<FontKey, Font>);

impl PageFonts {
    fn get(&mut self, engine: &mut TextEngine, key: FontKey) -> Result<Font, String> {
        if let Some(font) = self.0.get(&key) {
            return Ok(font.clone());
        }
        let (id, weight) = key;
        let index = engine.fonts.db().face(id).map_or(0, |face| face.index);
        let font = engine
            .fonts
            .get_font(id, weight)
            .and_then(|font| {
                let weight = (Tag::new(b"wght"), f32::from(weight.0));
                Font::new_variable(font.data().to_vec().into(), index, slice::from_ref(&weight))
            })
            .ok_or("a font of the text cannot be used in a PDF")?;
        self.0.insert(key, font.clone());
        Ok(font)
    }
}

fn draw_strip(surface: &mut Surface, strip: &Strip, font: Font) {
    let Color { red, green, blue, .. } = strip.color;
    surface.set_fill(Some(Fill {
        paint: rgb::Color::new(red, green, blue).into(),
        opacity: NormalizedF32::ONE,
        rule: Default::default(),
    }));
    let at = PagePoint::from_xy(strip.at.x, strip.at.y);
    surface.draw_glyphs(at, &strip.glyphs, font, &strip.text, strip.size, false);
}

impl TextEngine {
    /// Lays out a line in points, wrapped to the width if there is one.
    fn page_line(&mut self, line: &PrintLine, style: TextStyle, width: Option<f32>, tab_width: u16) -> Buffer {
        let mut buffer = Buffer::new_empty(Metrics::new(style.size, style.size * LINE_HEIGHT_RATIO));
        buffer.set_tab_width(tab_width);
        buffer.set_wrap(if width.is_some() { Wrap::WordOrGlyph } else { Wrap::None });
        buffer.set_size(width, None);
        let attributes = self.attributes(style);
        let mut parts = AttrsList::new(&attributes);
        for (part, color) in &line.parts {
            parts.add_span(part.clone(), &attributes.clone().color(solid(*color)));
        }
        buffer.set_text(&line.text, &attributes, Shaping::Advanced, None);
        if let Some(first) = buffer.lines.first_mut() {
            first.set_attrs_list(parts);
        }
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
    }

    /// Places a short text, where the share says how much of the free space is left of it.
    fn page_label(&mut self, text: &str, style: TextStyle, place: Rect, free_share: f32) -> Vec<Strip> {
        let line = PrintLine {
            text: text.to_owned(),
            parts: Vec::new(),
        };
        let buffer = self.page_line(&line, style, None, 1);
        let text: Rc<str> = text.into();
        let place_run = |run: LayoutRun| {
            let free = (place.width - run.line_w).max(0.0);
            let at = Point::new(place.x + free * free_share, place.y + run.line_y);
            strips(&run, &text, at, style.color)
        };
        buffer.layout_runs().flat_map(place_run).collect()
    }

    /// Fills pages with the text, without titles and page numbers.
    fn text_pages(&mut self, job: &PrintJob, area: Rect) -> Vec<Page> {
        let digits = job.lines.len().max(1).ilog10() as usize + 1;
        let number_style = TextStyle {
            color: NUMBER_COLOR,
            ..job.style
        };
        let numbers_width = if job.has_line_numbers {
            self.measure(&"0".repeat(digits), number_style).width
        } else {
            0.0
        };
        let gap = if job.has_line_numbers { NUMBER_GAP } else { 0.0 };
        let (numbers, text_area) = area.split_left(numbers_width);
        let (_, text_area) = text_area.split_left(gap);
        let mut pages = vec![Page::new()];
        let mut y = area.y;
        for (index, line) in job.lines.iter().enumerate() {
            let buffer = self.page_line(line, job.style, Some(text_area.width), job.tab_width);
            let text: Rc<str> = line.text.as_str().into();
            for (row, run) in buffer.layout_runs().enumerate() {
                if y + run.line_height > area.bottom() && y > area.y {
                    pages.push(Page::new());
                    y = area.y;
                }
                let baseline = y + run.line_y - run.line_top;
                let mut added = strips(&run, &text, Point::new(text_area.x, baseline), job.style.color);
                if job.has_line_numbers && row == 0 {
                    let place = Rect::new(numbers.x, y, numbers.width, run.line_height);
                    added.extend(self.page_label(&(index + 1).to_string(), number_style, place, 1.0));
                }
                if let Some(page) = pages.last_mut() {
                    page.extend(added);
                }
                y += run.line_height;
            }
        }
        pages
    }

    /// Returns the text as a PDF, with its title above and the page number below on every page.
    pub fn print(&mut self, job: &PrintJob) -> Result<Vec<u8>, String> {
        const CENTER: f32 = 0.5;
        let title_style = TextStyle::new(TITLE_SIZE, NUMBER_COLOR);
        let title_height = TITLE_SIZE * LINE_HEIGHT_RATIO;
        let (title_place, rest) = job.paper.inside.split_top(title_height);
        let (rest, number_place) = rest.split_top(rest.height - title_height);
        let area = Rect::new(rest.x, rest.y + TITLE_GAP, rest.width, rest.height - TITLE_GAP * 2.0);
        let pages = self.text_pages(job, area);
        let count = pages.len();
        let is_wanted = |index: &usize| {
            job.pages
                .is_none_or(|pages| pages.iter().any(|part| part.contains(index)))
        };
        let settings =
            PageSettings::from_wh(job.paper.size.width, job.paper.size.height).ok_or("the paper has no size")?;
        let mut document = Document::new();
        document.set_metadata(Metadata::new().title(job.title.to_owned()));
        let mut fonts = PageFonts::default();
        for (index, mut strips) in pages.into_iter().enumerate().filter(|(index, _)| is_wanted(index)) {
            strips.extend(self.page_label(job.title, title_style, title_place, CENTER));
            let number = format!("Page {} of {count}", index + 1);
            strips.extend(self.page_label(&number, title_style, number_place, CENTER));
            let mut page = document.start_page_with(settings.clone());
            let mut surface = page.surface();
            for strip in &strips {
                let font = fonts.get(self, strip.font)?;
                draw_strip(&mut surface, strip, font);
            }
            surface.finish();
            page.finish();
        }
        document
            .finish()
            .map_err(|error| format!("the PDF cannot be written: {error:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// More than fit on two pages.
    const MANY_LINES: usize = 40;
    const PAPER: Paper = Paper {
        size: Size::new(400.0, 300.0),
        inside: Rect::new(40.0, 40.0, 320.0, 220.0),
    };

    fn job<'a>(lines: &'a [PrintLine], pages: Option<&'a [Range<usize>]>) -> PrintJob<'a> {
        PrintJob {
            title: "notes.txt",
            paper: PAPER,
            style: TextStyle::new(10.0, Color::from_rgb(0)).monospace(),
            tab_width: 8,
            has_line_numbers: true,
            lines,
            pages,
        }
    }

    fn lines(count: usize) -> Vec<PrintLine> {
        let line = |index| PrintLine {
            text: format!("let\tvalue{index} = \"text\";"),
            parts: vec![(0..3, Color::from_rgb(0xff_00_00))],
        };
        (0..count).map(line).collect()
    }

    #[test]
    fn a_long_text_goes_on_the_next_page_and_stays_inside_of_the_margins() {
        let mut engine = TextEngine::new();
        let lines = lines(MANY_LINES);
        let pages = engine.text_pages(&job(&lines, None), PAPER.inside);
        assert_eq!(pages.len(), 3);
        let is_inside = |strip: &Strip| PAPER.inside.contains(strip.at);
        assert!(pages.iter().flatten().all(is_inside));
    }

    #[test]
    fn a_long_line_is_wrapped_and_has_one_number() {
        let mut engine = TextEngine::new();
        let long = [PrintLine {
            text: "word ".repeat(MANY_LINES),
            parts: Vec::new(),
        }];
        let pages = engine.text_pages(&job(&long, None), PAPER.inside);
        let numbers = pages.iter().flatten().filter(|strip| strip.color == NUMBER_COLOR);
        assert_eq!(numbers.count(), 1);
        let mut rows: Vec<f32> = pages.iter().flatten().map(|strip| strip.at.y).collect();
        rows.dedup();
        assert!(rows.len() > 2);
    }

    #[test]
    fn colors_split_a_row_and_a_tab_leaves_a_gap() {
        let mut engine = TextEngine::new();
        let lines = lines(1);
        let pages = engine.text_pages(&job(&lines, None), PAPER.inside);
        let texts: Vec<String> = pages[0]
            .iter()
            .filter(|strip| strip.color != NUMBER_COLOR)
            .map(|strip| {
                let letters = strip.glyphs.iter().map(|glyph| &strip.text[glyph.text_range.clone()]);
                letters.collect()
            })
            .collect();
        assert_eq!(texts, ["let", "value0 = \"text\";"]);
    }

    #[test]
    fn only_the_wanted_pages_are_printed() {
        let mut engine = TextEngine::new();
        let lines = lines(MANY_LINES);
        let all = engine.print(&job(&lines, None)).expect("the text is printed");
        let one = engine
            .print(&job(&lines, Some(slice::from_ref(&(1..2)))))
            .expect("the text is printed");
        assert!(all.starts_with(b"%PDF") && one.starts_with(b"%PDF"));
        assert!(one.len() < all.len());
    }
}
