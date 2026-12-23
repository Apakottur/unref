//! Lines and columns of the positions in a module, as a reader sees them.

use ruff_source_file::{LineIndex, OneIndexed};
use ruff_text_size::TextSize;

/// Turn the positions in a syntax tree into the lines and columns that a reader sees: lines start at 1, and columns count the characters of the line, starting at 1.
pub(crate) struct SourcePositions<'a> {
    text: &'a str,
    index: LineIndex,
}

impl<'a> SourcePositions<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            text,
            index: LineIndex::from_source_text(text),
        }
    }

    /// Get the line and the column of an offset in the text.
    pub(crate) fn line_column(&self, offset: TextSize) -> (u32, u32) {
        let location = self.index.line_column(offset, self.text);
        (to_u32(location.line.get()), to_u32(location.column.get()))
    }

    /// Turn a line and a column into those of the language server protocol, which start at 0 and count
    /// the UTF-16 code units of the line. A column after the end of the line is its end, and a line after
    /// the end of the text is empty.
    pub(crate) fn utf16(&self, line: u32, column: u32) -> (u32, u32) {
        let line = line.saturating_sub(1);
        if line as usize >= self.index.line_count() {
            return (line, 0);
        }
        let start = self
            .index
            .line_start(OneIndexed::from_zero_indexed(line as usize), self.text);
        let units = self.text[start.to_usize()..]
            .chars()
            .take(column.saturating_sub(1) as usize)
            .take_while(|character| !matches!(character, '\n' | '\r'))
            .map(char::len_utf16)
            .sum();
        (line, to_u32(units))
    }
}

/// Convert a line or column to the size that findings keep it in.
pub(crate) fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::SourcePositions;

    #[test]
    fn utf16() {
        let positions = SourcePositions::new("a = 1\r\n\u{1d4b3}y = 2\n");
        assert_eq!(positions.utf16(1, 1), (0, 0));
        // The first character of the line takes two code units.
        assert_eq!(positions.utf16(2, 2), (1, 2));
        assert_eq!(positions.utf16(2, 3), (1, 3));
        // The file can change after it is checked, so a position can be outside of it.
        assert_eq!(positions.utf16(1, 99), (0, 5));
        assert_eq!(positions.utf16(99, 5), (98, 0));
    }
}
