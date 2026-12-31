//! Text of many lines that can be edited.

mod indentation;

use std::ops::Range;

pub use cosmic_text::Motion;
use cosmic_text::{
    Action, Attrs, AttrsList, Buffer, Change, Color as GlyphColor, Cursor, Edit as _, Editor, LineEnding, Metrics,
    Scroll, Selection, Shaping, Wrap,
};

pub use self::indentation::Indentation;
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
    /// How high a row is, as a multiple of the size of the letters.
    pub line_height: f32,
}

/// A part of one line, given in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub line: usize,
    pub part: Range<usize>,
}

/// Which place a search goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    /// The one at the start of the selection, or the next one.
    Here,
    Next,
    Previous,
}

/// How much text there is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextCounts {
    pub lines: usize,
    pub words: usize,
    /// The letters without spaces.
    pub letters: usize,
    pub all_letters: usize,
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
    indentation: Indentation,
    style: TextStyle,
    line_height: f32,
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
            indentation: Indentation::default(),
            editor,
            done: Vec::new(),
            undone: Vec::new(),
            saved_at: Some(0),
            revision: 0,
            style,
            line_height: LINE_HEIGHT_RATIO,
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

    /// Returns the line of the caret and its place in the line in bytes, both counted from 0.
    pub fn caret(&self) -> (usize, usize) {
        let cursor = self.editor.cursor();
        (cursor.line, cursor.index)
    }

    /// Puts the caret at a place in bytes, or at the nearest one that exists.
    pub fn place_caret(&mut self, line: usize, index: usize) {
        let line = line.min(self.line_count().saturating_sub(1));
        let index = self.editor.with_buffer(|buffer| {
            let text = buffer.lines[line].text();
            text.floor_char_boundary(index)
        });
        self.close_step();
        self.editor.set_selection(Selection::None);
        self.editor.set_cursor(Cursor::new(line, index));
    }

    /// Hands over the text of some lines with the parts that have a color of their own.
    pub fn read_lines(&self, lines: Range<usize>, mut read: impl FnMut(usize, &str, &[(Range<usize>, Color)])) {
        self.editor.with_buffer(|buffer| {
            let wanted = buffer.lines.iter().enumerate().take(lines.end).skip(lines.start);
            for (index, line) in wanted {
                let parts: Vec<(Range<usize>, Color)> = line
                    .attrs_list()
                    .spans_iter()
                    .filter_map(|(part, attributes)| Some((part.clone(), faded(attributes.color_opt?, u8::MAX))))
                    .collect();
                read(index, line.text(), &parts);
            }
        });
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

    /// Treats the text as one that is in no file yet.
    pub fn set_unsaved(&mut self) {
        self.saved_at = None;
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
            Edit::Indent => self.indent(),
            Edit::Unindent => self.unindent(),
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

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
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

    /// Returns every place that a search finds, with the number of its line counted from 0.
    pub fn places(&self, search: impl Fn(&str) -> Vec<Range<usize>>) -> Vec<Place> {
        self.editor.with_buffer(|buffer| {
            let lines = buffer.lines.iter().enumerate();
            lines
                .flat_map(|(line, text)| {
                    let found = search(text.text()).into_iter();
                    found.map(move |part| Place { line, part })
                })
                .collect()
        })
    }

    /// Returns which of the places is selected.
    pub fn selected_place(&self, places: &[Place]) -> Option<usize> {
        let (start, end) = self.editor.selection_bounds()?;
        let selected = Place {
            line: start.line,
            part: start.index..end.index,
        };
        if start.line != end.line {
            return None;
        }
        places.iter().position(|place| *place == selected)
    }

    /// Selects one of the places, from the start again after the end.
    pub fn go_to_place(&mut self, places: &[Place], seek: Seek) {
        let caret = self.editor.cursor();
        let (start, end) = self.editor.selection_bounds().unwrap_or((caret, caret));
        let start_of = |place: &Place| (place.line, place.part.start);
        let next = match seek {
            Seek::Previous => {
                let before = places
                    .iter()
                    .rev()
                    .find(|place| start_of(place) < (start.line, start.index));
                before.or(places.last())
            }
            Seek::Here => {
                let here = places.partition_point(|place| start_of(place) < (start.line, start.index));
                places.get(here).or(places.first())
            }
            Seek::Next => {
                let from = (end.line, end.index);
                // An empty place at the caret is where the last step led.
                let is_passed = |place: &Place| {
                    let is_here = place.part.is_empty() && start_of(place) == from;
                    start_of(place) < from || is_here
                };
                places.get(places.partition_point(is_passed)).or(places.first())
            }
        };
        if let Some(Place { line, part }) = next {
            self.select(Cursor::new(*line, part.start), Cursor::new(*line, part.end));
        }
    }

    /// Replaces the places, which are in the order of the text, in one step.
    pub fn replace(&mut self, places: &[Place], new: impl Fn(&str, Range<usize>) -> String) {
        if places.is_empty() {
            return;
        }
        self.close_step();
        self.editor.set_selection(Selection::None);
        self.editor.start_change();
        let mut caret = Cursor::default();
        // The places before a change stay where they are.
        for Place { line, part } in places.iter().rev() {
            let text = self
                .editor
                .with_buffer(|buffer| new(buffer.lines[*line].text(), part.clone()));
            let start = Cursor::new(*line, part.start);
            self.editor.delete_range(start, Cursor::new(*line, part.end));
            caret = self.editor.insert_at(start, &text, None);
        }
        self.finish_step(false);
        self.editor.set_cursor(caret);
    }

    /// Returns where the visible ones of the places are, after the text was laid out for the same area.
    pub fn place_areas(&self, places: &[Place], area: Rect) -> Vec<Rect> {
        self.editor.with_buffer(|buffer| {
            let mut areas = Vec::new();
            for run in buffer.layout_runs() {
                let first = places.partition_point(|place| place.line < run.line_i);
                for Place { line, part } in places[first..].iter().take_while(|place| place.line == run.line_i) {
                    let (start, end) = (Cursor::new(*line, part.start), Cursor::new(*line, part.end));
                    areas.extend(run.highlight(start, end).map(|(x, width)| {
                        Rect::new(
                            area.x + x / self.scale,
                            area.y + run.line_top / self.scale,
                            width / self.scale,
                            run.line_height / self.scale,
                        )
                    }));
                }
            }
            areas
        })
    }

    /// Returns the rows of the line with the caret, after the text was laid out for the same area.
    pub fn caret_line_area(&self, area: Rect) -> Option<Rect> {
        let line = self.editor.cursor().line;
        self.editor.with_buffer(|buffer| {
            let mut rows = buffer.layout_runs().filter(|run| run.line_i == line);
            let first = rows.next()?;
            let height = first.line_height * (1 + rows.count()) as f32;
            Some(Rect::new(
                area.x,
                area.y + first.line_top / self.scale,
                area.width,
                height / self.scale,
            ))
        })
    }

    /// Counts what the text consists of.
    pub fn counts(&self) -> TextCounts {
        self.editor.with_buffer(|buffer| {
            let mut counts = TextCounts {
                lines: buffer.lines.len(),
                ..TextCounts::default()
            };
            for line in &buffer.lines {
                let text = line.text();
                counts.words += text.split_whitespace().count();
                counts.letters += text.chars().filter(|letter| !letter.is_whitespace()).count();
                counts.all_letters += text.chars().count() + line.ending().as_str().chars().count();
            }
            counts
        })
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
        self.line_height = look.line_height;
        if (look.style.size, look.style.font) != (self.style.size, self.style.font) {
            self.style = look.style;
        }
        let size_px = self.style.size * scale;
        let wrap = if look.wraps { Wrap::WordOrGlyph } else { Wrap::None };
        self.editor.with_buffer_mut(|buffer| {
            buffer.set_wrap(wrap);
            buffer.set_metrics_and_size(
                Metrics::new(size_px, (size_px * look.line_height).round()),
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
        let height = self.style.size * self.line_height;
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
            line_height: LINE_HEIGHT_RATIO,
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

    fn places_of(area: &TextArea, wanted: &str) -> Vec<Place> {
        area.places(|line| {
            let found = line.match_indices(wanted);
            found.map(|(start, text)| start..start + text.len()).collect()
        })
    }

    #[test]
    fn searching_goes_around_in_both_directions() {
        let mut engine = TextEngine::new();
        let mut area = area(&mut engine, "éa éa\nnothing\néa");
        let places = places_of(&area, "éa");
        let mut find = |seek| {
            area.go_to_place(&places, seek);
            assert_eq!(area.selected_text().as_deref(), Some("éa"));
            area.selected_place(&places)
        };
        let steps = [
            (Seek::Here, 0),
            (Seek::Here, 0),
            (Seek::Next, 1),
            (Seek::Next, 2),
            (Seek::Next, 0),
            (Seek::Previous, 2),
            (Seek::Previous, 1),
        ];
        for (seek, expected) in steps {
            assert_eq!(find(seek), Some(expected), "{seek:?}");
        }
    }

    #[test]
    fn all_places_are_replaced_in_one_step() {
        let mut engine = TextEngine::new();
        let mut area = area(&mut engine, "a-a\nb\na");
        let places = places_of(&area, "a");
        area.replace(&places, |line, part| line[part].to_uppercase() + "é");
        assert_eq!(area.text(), "Aé-Aé\nb\nAé");
        area.undo();
        assert_eq!((area.text().as_str(), area.is_changed()), ("a-a\nb\na", false));
        area.replace(&places[..1], |_, _| "long".to_owned());
        area.edit(&mut engine, Edit::Insert("!".to_owned()));
        assert_eq!(area.text(), "long!-a\nb\na");
    }

    #[test]
    fn found_places_are_marked_where_their_letters_are() {
        let mut engine = TextEngine::new();
        let mut text = area(&mut engine, "one two one\none");
        let look = TextAreaLook {
            style: TextStyle::new(14.0, Color::WHITE),
            selection: Color::BLACK,
            caret: None,
            wraps: false,
            line_height: LINE_HEIGHT_RATIO,
        };
        text.lay_out(&mut engine, &look, AREA, 2.0);
        let areas = text.place_areas(&places_of(&text, "one"), AREA);
        assert_eq!(areas.len(), 3);
        assert!(areas[0].x < 1.0 && areas[1].x > areas[0].right() && areas[2].y > areas[1].y);
        assert!((areas[0].width - areas[2].width).abs() < 1.0);
        let line = text.caret_line_area(AREA).expect("the caret is visible");
        assert_eq!((line.y, line.width), (0.0, AREA.width));
    }

    #[test]
    fn rows_are_as_high_as_wanted() {
        const SIZE: f32 = 14.0;
        let mut engine = TextEngine::new();
        let mut text = area(&mut engine, "one\ntwo");
        let mut look = TextAreaLook {
            style: TextStyle::new(SIZE, Color::WHITE),
            selection: Color::BLACK,
            caret: None,
            wraps: false,
            line_height: 1.0,
        };
        for line_height in [1.0, 2.0] {
            look.line_height = line_height;
            let lines = text.lay_out(&mut engine, &look, AREA, 1.0);
            assert_eq!(lines, [(1, 0.0), (2, SIZE * line_height)]);
            let caret = text.caret_area(AREA).expect("the caret is visible");
            assert_eq!(caret.height, SIZE * line_height);
        }
    }

    #[test]
    fn words_and_letters_are_counted() {
        let mut engine = TextEngine::new();
        let counts = area(&mut engine, "one two\n\nthré").counts();
        let expected = TextCounts {
            lines: 3,
            words: 3,
            letters: 10,
            all_letters: 13,
        };
        assert_eq!(counts, expected);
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
            line_height: LINE_HEIGHT_RATIO,
        };
        let lines = area.lay_out(&mut engine, &look, AREA, 1.0);
        let numbers: Vec<usize> = lines.iter().map(|(number, _)| *number).collect();
        assert_eq!(numbers, [1, 2, 3, 4]);
        assert!(lines[2].1 > lines[1].1 * 2.0, "the long line takes several rows");
    }
}
