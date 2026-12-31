//! The space at the start of lines, made of tabs or of spaces.

use cosmic_text::{Cursor, Edit as _, Selection};

use super::TextArea;

/// How lines are moved to the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indentation {
    pub uses_tabs: bool,
    /// How many letters a tab is as wide as.
    pub tab_width: u16,
    /// How many spaces one step has.
    pub step: u16,
    /// Whether a new line starts below the text of the line before.
    pub is_automatic: bool,
}

impl Default for Indentation {
    fn default() -> Self {
        Self {
            uses_tabs: true,
            tab_width: 8,
            step: 4,
            is_automatic: true,
        }
    }
}

/// Returns how many bytes at the start of a line one step to the left takes away.
fn step_before(line: &str, step: usize) -> usize {
    if line.starts_with('\t') {
        return 1;
    }
    line.bytes().take(step).take_while(|letter| *letter == b' ').count()
}

/// Returns the text that leads from a column to the next step.
fn text_to_next(column: usize, indentation: Indentation) -> String {
    if indentation.uses_tabs {
        return "\t".to_owned();
    }
    let step = usize::from(indentation.step.max(1));
    " ".repeat(step - column % step)
}

impl TextArea {
    pub fn set_indentation(&mut self, indentation: Indentation) {
        self.editor.set_auto_indent(indentation.is_automatic);
        self.editor
            .with_buffer_mut(|buffer| buffer.set_tab_width(indentation.tab_width));
        self.indentation = indentation;
    }

    /// Returns the selected lines, without the last one if only its start is reached.
    fn selected_lines(&self) -> std::ops::RangeInclusive<usize> {
        let cursor = self.editor.cursor();
        let (start, end) = self.editor.selection_bounds().unwrap_or((cursor, cursor));
        let ends_before = end.index == 0 && end.line > start.line;
        start.line..=end.line - usize::from(ends_before)
    }

    fn line_text(&self, line: usize) -> String {
        self.editor.with_buffer(|buffer| buffer.lines[line].text().to_owned())
    }

    /// Moves the caret and the start of the selection along with a line whose start changed.
    fn shift_marks(&mut self, line: usize, shift: impl Fn(usize) -> usize) {
        let shifted = |cursor: Cursor| {
            if cursor.line == line {
                Cursor::new(line, shift(cursor.index))
            } else {
                cursor
            }
        };
        let cursor = shifted(self.editor.cursor());
        self.editor.set_cursor(cursor);
        if let Selection::Normal(start) = self.editor.selection() {
            self.editor.set_selection(Selection::Normal(shifted(start)));
        }
    }

    /// Moves the selected lines one step to the right, or puts the step where the caret is.
    pub(super) fn indent(&mut self) {
        let indentation = self.indentation;
        if self.editor.selection_bounds().is_none() {
            let cursor = self.editor.cursor();
            let column = self.line_text(cursor.line)[..cursor.index].chars().count();
            self.editor.insert_string(&text_to_next(column, indentation), None);
            return;
        }
        for line in self.selected_lines() {
            if self.line_text(line).trim().is_empty() {
                continue;
            }
            let text = text_to_next(0, indentation);
            self.editor.insert_at(Cursor::new(line, 0), &text, None);
            // A selection from the start of a line keeps the whole line.
            self.shift_marks(line, |index| if index == 0 { 0 } else { index + text.len() });
        }
    }

    pub(super) fn unindent(&mut self) {
        for line in self.selected_lines() {
            let length = step_before(&self.line_text(line), usize::from(self.indentation.step));
            if length > 0 {
                self.editor
                    .delete_range(Cursor::new(line, 0), Cursor::new(line, length));
                self.shift_marks(line, |index| index.saturating_sub(length));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Color, Edit, Motion, TextEngine, TextStyle};

    const SPACES: Indentation = Indentation {
        uses_tabs: false,
        tab_width: 8,
        step: 4,
        is_automatic: true,
    };

    #[test]
    fn a_step_fills_up_to_the_next_column() {
        assert_eq!(text_to_next(0, SPACES), "    ");
        assert_eq!(text_to_next(6, SPACES), "  ");
        assert_eq!(text_to_next(6, Indentation::default()), "\t");
    }

    #[test]
    fn selected_lines_move_right_and_back_as_one_change() {
        let mut engine = TextEngine::new();
        let text = "one\n\n\ttwo\nthree";
        for (indentation, moved) in [
            (SPACES, "    one\n\n    \ttwo\nthree"),
            (Indentation::default(), "\tone\n\n\t\ttwo\nthree"),
        ] {
            let mut area = TextArea::new(&mut engine, text, TextStyle::new(14.0, Color::WHITE));
            area.set_indentation(indentation);
            for _ in 0..3 {
                area.move_caret(&mut engine, Motion::Down, true);
            }
            area.edit(&mut engine, Edit::Indent);
            assert_eq!(area.text(), moved);
            area.edit(&mut engine, Edit::Unindent);
            assert_eq!(area.text(), text);
            area.undo();
            assert_eq!(area.text(), moved);
        }
    }

    #[test]
    fn the_caret_stays_at_its_letter() {
        let mut engine = TextEngine::new();
        let mut area = TextArea::new(&mut engine, "    one", TextStyle::new(14.0, Color::WHITE));
        area.set_indentation(SPACES);
        area.place_caret(0, 6);
        area.edit(&mut engine, Edit::Unindent);
        assert_eq!((area.text().as_str(), area.caret()), ("one", (0, 2)));
    }
}
