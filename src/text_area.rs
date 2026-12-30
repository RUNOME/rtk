//! Text of many lines that can be edited.

use std::ops::Range;

pub use cosmic_text::Motion;
use cosmic_text::{
    Action, Attrs, AttrsList, Buffer, Change, Color as GlyphColor, Cursor, Edit as _, Editor, LineEnding, Metrics,
    Scroll, Selection, Shaping, Wrap,
};

#[cfg(feature = "reader")]
use crate::reader::{Caret, ReadableText};
use crate::{
    Canvas, Color, Point, Rect, TextEngine, TextStyle,
    text::{LINE_HEIGHT_RATIO, faded, solid},
};

/// Ways to change the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Insert(String),
    /// Starts a new line with the same space at its start.
    NewLine,
    DeleteBefore,
    DeleteAfter,
    DeleteWordBefore,
    DeleteWordAfter,
    Indent,
    Unindent,
}

/// How the text is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextAreaLook {
    pub style: TextStyle,
    pub selection: Color,
    /// Nothing while the caret is hidden.
    pub caret: Option<Color>,
    pub wraps: bool,
}

/// What an undo step takes back.
struct Step {
    change: Change,
    /// Whether letters typed next join this step.
    is_open: bool,
}

pub struct TextArea {
    editor: Editor<'static>,
    done: Vec<Step>,
    undone: Vec<Step>,
    /// How many steps were done when the text was saved, or nothing if no step leads back there.
    saved_at: Option<usize>,
    /// Counts how often the text changed.
    revision: u64,
    style: TextStyle,
    scale: f32,
}

impl TextArea {
    pub fn new(engine: &mut TextEngine, text: &str, style: TextStyle) -> Self {
        let size = style.size;
        let mut buffer = Buffer::new(&mut engine.fonts, Metrics::new(size, size * LINE_HEIGHT_RATIO));
        let attributes = Attrs::new().family(engine.family(style.font));
        buffer.set_text(text, &attributes, Shaping::Advanced, None);
        let mut editor = Editor::new(buffer);
        editor.set_auto_indent(true);
        Self {
            editor,
            done: Vec::new(),
            undone: Vec::new(),
            saved_at: Some(0),
            revision: 0,
            style,
            scale: 1.0,
        }
    }

    /// Returns the whole text with the line endings it came with.
    pub fn text(&self) -> String {
        self.editor.with_buffer(|buffer| {
            let mut text = String::new();
            let last = buffer.lines.len().saturating_sub(1);
            for (index, line) in buffer.lines.iter().enumerate() {
                text.push_str(line.text());
                let ending = match line.ending() {
                    // Lines typed at the end of the text have no ending yet.
                    LineEnding::None if index < last => LineEnding::default(),
                    ending => ending,
                };
                text.push_str(ending.as_str());
            }
            text
        })
    }

    /// Returns a number that is different after every change of the text.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Asks for the colored parts of every line from the first to the last, where other text keeps its color.
    pub fn color_lines(&mut self, engine: &TextEngine, mut parts_of: impl FnMut(&str) -> Vec<(Range<usize>, Color)>) {
        let plain = Attrs::new().family(engine.family(self.style.font));
        self.editor.with_buffer_mut(|buffer| {
            for line in &mut buffer.lines {
                let mut attributes = AttrsList::new(&plain);
                for (part, color) in parts_of(line.text()) {
                    attributes.add_span(part, &plain.clone().color(solid(color)));
                }
                line.set_attrs_list(attributes);
            }
        });
    }

    /// Returns the line at the start of the text.
    pub fn first_text(&self) -> String {
        self.editor.with_buffer(|buffer| {
            let first = buffer.lines.first();
            first.map_or_else(String::new, |line| line.text().to_owned())
        })
    }

    pub fn line_count(&self) -> usize {
        self.editor.with_buffer(|buffer| buffer.lines.len())
    }

    /// Returns the line and the letter of the caret, both counted from 1.
    pub fn position(&self) -> (usize, usize) {
        let cursor = self.editor.cursor();
        let letters = self
            .editor
            .with_buffer(|buffer| buffer.lines[cursor.line].text()[..cursor.index].chars().count());
        (cursor.line + 1, letters + 1)
    }

    /// Returns the text around the caret with the caret and the selection.
    #[cfg(feature = "reader")]
    pub fn readable(&self) -> ReadableText {
        // Very long texts are handed over in parts, which change only when the caret goes far.
        const PART_LINES: usize = 1000;
        let cursor = self.editor.cursor();
        let first = (cursor.line / PART_LINES).saturating_sub(1) * PART_LINES;
        let anchor = self
            .editor
            .selection_bounds()
            .map_or(cursor, |(start, end)| if start == cursor { end } else { start });
        self.editor.with_buffer(|buffer| {
            let caret_at = |cursor: Cursor| {
                let text = buffer.lines.get(cursor.line).map_or("", |line| line.text());
                Caret::in_line(cursor.line.saturating_sub(first), text, cursor.index)
            };
            let part = buffer.lines.iter().skip(first).take(PART_LINES * 3);
            ReadableText {
                lines: part.map(|line| line.text().to_owned()).collect(),
                caret: caret_at(cursor),
                anchor: caret_at(anchor),
            }
        })
    }

    pub fn is_changed(&self) -> bool {
        self.saved_at != Some(self.done.len())
    }

    /// Remembers that the text is the same as in its file.
    pub fn set_saved(&mut self) {
        self.saved_at = Some(self.done.len());
        self.close_step();
    }

    fn close_step(&mut self) {
        if let Some(step) = self.done.last_mut() {
            step.is_open = false;
        }
    }

    pub fn edit(&mut self, engine: &mut TextEngine, edit: Edit) {
        let is_letter = matches!(&edit, Edit::Insert(text) if text.chars().all(char::is_alphanumeric));
        self.editor.start_change();
        let fonts = &mut engine.fonts;
        match edit {
            Edit::Insert(text) => self.editor.insert_string(&text, None),
            Edit::NewLine => self.editor.action(fonts, Action::Enter),
            Edit::DeleteBefore => self.editor.action(fonts, Action::Backspace),
            Edit::DeleteAfter => self.editor.action(fonts, Action::Delete),
            Edit::DeleteWordBefore => self.delete_to(engine, Motion::PreviousWord),
            Edit::DeleteWordAfter => self.delete_to(engine, Motion::NextWord),
            Edit::Indent => self.editor.action(fonts, Action::Indent),
            Edit::Unindent => self.editor.action(fonts, Action::Unindent),
        }
        self.finish_step(is_letter);
    }

    /// Keeps what changed since the start of the change, so that it can be undone.
    fn finish_step(&mut self, is_letter: bool) {
        let Some(change) = self.editor.finish_change().filter(|change| !change.items.is_empty()) else {
            return;
        };
        self.revision += 1;
        self.undone.clear();
        // The saved text cannot be reached again once the steps that led to it are gone.
        self.saved_at = self.saved_at.filter(|saved_at| *saved_at <= self.done.len());
        match self.done.last_mut() {
            Some(step) if step.is_open && is_letter => step.change.items.extend(change.items),
            _ => self.done.push(Step {
                change,
                is_open: is_letter,
            }),
        }
    }

    fn delete_to(&mut self, engine: &mut TextEngine, motion: Motion) {
        if self.editor.selection_bounds().is_none() {
            self.editor.set_selection(Selection::Normal(self.editor.cursor()));
            self.editor.action(&mut engine.fonts, Action::Motion(motion));
        }
        self.editor.delete_selection();
    }

    pub fn undo(&mut self) {
        if let Some(mut step) = self.done.pop() {
            step.change.reverse();
            self.apply(&step.change);
            step.change.reverse();
            step.is_open = false;
            self.undone.push(step);
        }
    }

    pub fn redo(&mut self) {
        if let Some(step) = self.undone.pop() {
            self.apply(&step.change);
            self.done.push(step);
        }
    }

    fn apply(&mut self, change: &Change) {
        self.editor.set_selection(Selection::None);
        self.editor.apply_change(change);
        self.revision += 1;
        // Moving the caret to where it is makes the area show it.
        let cursor = self.editor.cursor();
        self.editor.set_cursor(cursor);
        self.close_step();
    }

    /// Moves the caret, where the text on the way is selected if asked for.
    pub fn move_caret(&mut self, engine: &mut TextEngine, motion: Motion, is_selecting: bool) {
        self.close_step();
        let bounds = self.editor.selection_bounds().filter(|_| !is_selecting);
        if is_selecting && self.editor.selection() == Selection::None {
            self.editor.set_selection(Selection::Normal(self.editor.cursor()));
        }
        if !is_selecting {
            self.editor.set_selection(Selection::None);
        }
        match (bounds, motion) {
            // Left and right only leave a selection.
            (Some((start, _)), Motion::Left) => self.editor.set_cursor(start),
            (Some((_, end)), Motion::Right) => self.editor.set_cursor(end),
            _ => self.editor.action(&mut engine.fonts, Action::Motion(motion)),
        }
    }

    /// Moves the caret to the start of a line, or of the last one when there are fewer.
    pub fn go_to_line(&mut self, line: usize) {
        self.close_step();
        let line = line.min(self.line_count().saturating_sub(1));
        self.editor.set_selection(Selection::None);
        self.editor.set_cursor(Cursor::new(line, 0));
    }

    pub fn select_all(&mut self) {
        let end = self.editor.with_buffer(|buffer| {
            let line = buffer.lines.len().saturating_sub(1);
            Cursor::new(line, buffer.lines[line].text().len())
        });
        self.select(Cursor::new(0, 0), end);
    }

    fn select(&mut self, start: Cursor, end: Cursor) {
        self.close_step();
        self.editor.set_selection(Selection::Normal(start));
        self.editor.set_cursor(end);
    }

    pub fn selected_text(&self) -> Option<String> {
        self.editor.copy_selection().filter(|text| !text.is_empty())
    }

    /// Puts the caret at a position relative to the area, or selects a word or a line.
    pub fn click(&mut self, engine: &mut TextEngine, at: Point, clicks: u32) {
        self.close_step();
        let (x, y) = self.pixel(at);
        let action = match clicks % 3 {
            1 => Action::Click { x, y },
            2 => Action::DoubleClick { x, y },
            _ => Action::TripleClick { x, y },
        };
        self.editor.action(&mut engine.fonts, action);
    }

    fn cursor_at(&self, at: Point) -> Option<Cursor> {
        let (x, y) = self.pixel(at);
        self.editor.with_buffer(|buffer| buffer.hit(x as f32, y as f32))
    }

    /// Returns whether a position relative to the area is on selected text.
    pub fn is_on_selection(&self, at: Point) -> bool {
        let bounds = self.editor.selection_bounds();
        bounds
            .zip(self.cursor_at(at))
            .is_some_and(|((start, end), cursor)| start != end && (start..=end).contains(&cursor))
    }

    /// Moves the selected text to a position and keeps it selected.
    pub fn move_selection(&mut self, at: Point) {
        let selected = self.editor.selection_bounds().zip(self.selected_text());
        let Some((((start, end), text), mut place)) = selected.zip(self.cursor_at(at)) else {
            return;
        };
        if (start..=end).contains(&place) {
            return;
        }
        if place > end {
            // The text after the selection moves up when that is taken away.
            if place.line == end.line {
                place.index = place.index - end.index + start.index;
            }
            place.line -= end.line - start.line;
        }
        self.close_step();
        self.editor.start_change();
        self.editor.delete_range(start, end);
        let moved_end = self.editor.insert_at(place, &text, None);
        self.finish_step(false);
        self.select(place, moved_end);
    }

    /// Selects from the last click to a position.
    pub fn drag(&mut self, engine: &mut TextEngine, at: Point) {
        let (x, y) = self.pixel(at);
        self.editor.action(&mut engine.fonts, Action::Drag { x, y });
    }

    fn pixel(&self, at: Point) -> (i32, i32) {
        ((at.x * self.scale) as i32, (at.y * self.scale) as i32)
    }

    pub fn scroll(&mut self, engine: &mut TextEngine, distance: f32) {
        let pixels = distance * self.scale;
        self.editor.action(&mut engine.fonts, Action::Scroll { pixels });
    }

    /// Returns the first visible line.
    pub fn first_line(&self) -> usize {
        self.editor.with_buffer(|buffer| buffer.scroll().line)
    }

    pub fn show_line(&mut self, line: usize) {
        let line = line.min(self.line_count().saturating_sub(1));
        self.editor
            .with_buffer_mut(|buffer| buffer.set_scroll(Scroll::new(line, 0.0, 0.0)));
    }

    /// Selects the next place with some text, from the start again after the end, ignoring capital letters.
    pub fn find(&mut self, wanted: &str, is_backward: bool) -> bool {
        let wanted: Vec<char> = wanted.chars().flat_map(char::to_lowercase).collect();
        if wanted.is_empty() {
            return false;
        }
        let (start, end) = self
            .editor
            .selection_bounds()
            .unwrap_or((self.editor.cursor(), self.editor.cursor()));
        let found = self.editor.with_buffer(|buffer| {
            let count = buffer.lines.len();
            // The line of the caret is searched twice, once for each side of the caret.
            (0..=count).find_map(|step| {
                let line = if is_backward {
                    (start.line + count - step) % count
                } else {
                    (end.line + step) % count
                };
                let is_allowed = |place: &Range<usize>| match (step, is_backward) {
                    (0, false) => place.start >= end.index,
                    (0, true) => place.end <= start.index,
                    _ => true,
                };
                let mut places = places_in(buffer.lines[line].text(), &wanted).filter(is_allowed);
                let place = if is_backward { places.last() } else { places.next() };
                place.map(|place| (line, place))
            })
        });
        if let Some((line, place)) = &found {
            self.select(Cursor::new(*line, place.start), Cursor::new(*line, place.end));
        }
        found.is_some()
    }

    /// Fits the text into an area and returns where each visible line starts, with its number.
    pub fn lay_out(
        &mut self,
        engine: &mut TextEngine,
        look: &TextAreaLook,
        area: Rect,
        scale: f32,
    ) -> Vec<(usize, f32)> {
        self.scale = scale;
        if (look.style.size, look.style.font) != (self.style.size, self.style.font) {
            self.style = look.style;
        }
        let size_px = self.style.size * scale;
        let wrap = if look.wraps { Wrap::WordOrGlyph } else { Wrap::None };
        self.editor.with_buffer_mut(|buffer| {
            buffer.set_wrap(wrap);
            buffer.set_metrics_and_size(
                Metrics::new(size_px, (size_px * LINE_HEIGHT_RATIO).round()),
                Some(area.width * scale),
                Some(area.height * scale),
            );
        });
        self.editor.shape_as_needed(&mut engine.fonts, false);
        self.editor.with_buffer(|buffer| {
            buffer
                .layout_runs()
                .filter(|run| run.glyphs.iter().map(|glyph| glyph.start).min().unwrap_or_default() == 0)
                .map(|run| (run.line_i + 1, run.line_top / scale))
                .collect()
        })
    }

    /// Returns where letters are added, after the text was laid out for the same area.
    pub fn caret_area(&self, area: Rect) -> Option<Rect> {
        let (x, y) = self.editor.cursor_position()?;
        let height = self.style.size * LINE_HEIGHT_RATIO;
        Some(Rect::new(
            area.x + x as f32 / self.scale,
            area.y + y as f32 / self.scale,
            1.0,
            height,
        ))
    }

    /// Draws the visible part after it was laid out for the same area.
    pub fn draw(&mut self, engine: &mut TextEngine, canvas: &mut Canvas, look: &TextAreaLook, area: Rect) {
        const HIDDEN: GlyphColor = GlyphColor::rgba(0, 0, 0, 0);
        let mut part = canvas.part(area);
        let pixel = |length: f32| (length * self.scale).round() as i32;
        let (left, top) = (pixel(area.x), pixel(area.y));
        let text = solid(look.style.color);
        let selection = look.selection;
        let selection = GlyphColor::rgba(selection.red, selection.green, selection.blue, selection.alpha);
        let caret = look.caret.map_or(HIDDEN, solid);
        let TextEngine { fonts, glyphs, .. } = engine;
        self.editor.draw(
            fonts,
            glyphs,
            text,
            caret,
            selection,
            text,
            |x, y, width, height, color| {
                let color = faded(color, u8::MAX);
                for row in 0..height as i32 {
                    for column in 0..width as i32 {
                        part.blend_pixel(left + x + column, top + y + row, color);
                    }
                }
            },
        );
        canvas.draw_part(&part);
    }
}

/// Returns every place in a line with some text, which is given in small letters.
fn places_in<'a>(line: &'a str, wanted: &'a [char]) -> impl Iterator<Item = Range<usize>> + 'a {
    line.char_indices().filter_map(move |(start, _)| {
        let mut rest = wanted;
        for (index, letter) in line[start..].char_indices() {
            for small in letter.to_lowercase() {
                rest = rest.strip_prefix(&[small])?;
            }
            if rest.is_empty() {
                return Some(start..start + index + letter.len_utf8());
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0.0, 0.0, 300.0, 200.0);

    fn area(engine: &mut TextEngine, text: &str) -> TextArea {
        TextArea::new(engine, text, TextStyle::new(14.0, Color::WHITE))
    }

    fn type_text(area: &mut TextArea, engine: &mut TextEngine, text: &str) {
        for letter in text.chars() {
            area.edit(engine, Edit::Insert(letter.to_string()));
        }
    }

    #[test]
    fn text_comes_back_with_its_own_line_endings() {
        let mut engine = TextEngine::new();
        for text in ["", "one", "one\n", "one\r\ntwo\r\n", "\n\nmixed\r\nends\n"] {
            assert_eq!(area(&mut engine, text).text(), text, "{text:?}");
        }
    }

    #[test]
    fn a_line_after_the_end_is_the_last_one() {
        let mut engine = TextEngine::new();
        for (line, expected) in [(1, "one\n!two\nthree"), (9, "one\ntwo\n!three")] {
            let mut area = area(&mut engine, "one\ntwo\nthree");
            area.go_to_line(line);
            area.edit(&mut engine, Edit::Insert("!".to_owned()));
            assert_eq!(area.text(), expected);
        }
    }

    #[test]
    fn typing_is_undone_word_by_word() {
        let mut engine = TextEngine::new();
        let mut area = area(&mut engine, "");
        type_text(&mut area, &mut engine, "one two");
        area.undo();
        assert_eq!(area.text(), "one ");
        area.undo();
        area.undo();
        assert_eq!((area.text().as_str(), area.is_changed()), ("", false));
        area.redo();
        assert_eq!(area.text(), "one");
        type_text(&mut area, &mut engine, "x");
        area.redo();
        assert_eq!(area.text(), "onex");
    }

    #[test]
    fn selected_text_moves_in_one_step() {
        let mut engine = TextEngine::new();
        let mut text = area(&mut engine, "one two\nthree");
        let look = TextAreaLook {
            style: TextStyle::new(14.0, Color::WHITE),
            selection: Color::WHITE,
            caret: None,
            wraps: false,
        };
        text.lay_out(&mut engine, &look, AREA, 1.0);
        let far_right = |line: f32| Point::new(AREA.width - 1.0, 14.0 * LINE_HEIGHT_RATIO * (line + 0.5));
        text.select(Cursor::new(0, 0), Cursor::new(0, 4));
        text.move_selection(far_right(0.0));
        assert_eq!(text.text(), "twoone \nthree");
        assert_eq!(text.selected_text().as_deref(), Some("one "));
        text.undo();
        assert_eq!(text.text(), "one two\nthree");
        text.select(Cursor::new(0, 4), Cursor::new(1, 2));
        text.lay_out(&mut engine, &look, AREA, 1.0);
        text.move_selection(far_right(1.0));
        assert_eq!(text.text(), "one reetwo\nth");
        text.select(Cursor::new(0, 4), Cursor::new(0, 7));
        text.lay_out(&mut engine, &look, AREA, 1.0);
        text.move_selection(Point::new(0.0, 1.0));
        assert_eq!(text.text(), "reeone two\nth");
    }

    #[test]
    fn a_change_after_undo_never_counts_as_saved() {
        let mut engine = TextEngine::new();
        let mut area = area(&mut engine, "");
        type_text(&mut area, &mut engine, "a b");
        area.set_saved();
        assert!(!area.is_changed());
        area.undo();
        assert!(area.is_changed());
        type_text(&mut area, &mut engine, "c");
        assert_eq!(area.text(), "a c");
        assert!(area.is_changed());
    }

    #[test]
    fn searching_goes_around_and_ignores_capital_letters() {
        let mut engine = TextEngine::new();
        let mut area = area(&mut engine, "Éa éA\nnothing\néa");
        let mut find = |is_backward| {
            assert!(area.find("ÉA", is_backward));
            let (line, letter) = area.position();
            (line, letter - 2, area.selected_text().unwrap_or_default())
        };
        assert_eq!(find(false), (1, 1, "Éa".to_owned()));
        assert_eq!(find(false), (1, 4, "éA".to_owned()));
        assert_eq!(find(false), (3, 1, "éa".to_owned()));
        assert_eq!(find(false), (1, 1, "Éa".to_owned()));
        assert_eq!(find(true), (3, 1, "éa".to_owned()));
        assert_eq!(find(true), (1, 4, "éA".to_owned()));
        assert!(!area.find("missing", false));
    }

    #[test]
    fn every_line_gets_its_number_once() {
        let mut engine = TextEngine::new();
        let long = "word ".repeat(30);
        let mut area = area(&mut engine, &format!("first\n{long}\n\nlast"));
        let look = TextAreaLook {
            style: TextStyle::new(14.0, Color::WHITE),
            selection: Color::BLACK,
            caret: None,
            wraps: true,
        };
        let lines = area.lay_out(&mut engine, &look, AREA, 1.0);
        let numbers: Vec<usize> = lines.iter().map(|(number, _)| *number).collect();
        assert_eq!(numbers, [1, 2, 3, 4]);
        assert!(lines[2].1 > lines[1].1 * 2.0, "the long line takes several rows");
    }
}
