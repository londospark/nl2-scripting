//! Byte-offset ↔ LSP position conversion with UTF-16 columns.

use tower_lsp::lsp_types::Position;

pub struct LineIndex {
    starts: Vec<usize>,
    len: usize,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0usize];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self {
            starts,
            len: text.len(),
        }
    }

    pub fn position(&self, text: &str, offset: usize) -> Position {
        let offset = offset.min(self.len);
        let line = match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let line_start = self.starts[line];
        let character = text
            .get(line_start..offset)
            .map(|s| s.chars().map(|c| c.len_utf16()).sum::<usize>())
            .unwrap_or(0);
        Position {
            line: line as u32,
            character: character as u32,
        }
    }

    pub fn offset(&self, text: &str, pos: Position) -> usize {
        let line = pos.line as usize;
        let line_start = match self.starts.get(line) {
            Some(s) => *s,
            None => return self.len,
        };
        let line_end = self.starts.get(line + 1).map(|s| s - 1).unwrap_or(self.len);
        let mut units = 0usize;
        let mut offset = line_start;
        for c in text[line_start..line_end].chars() {
            let next = units + c.len_utf16();
            if next > pos.character as usize {
                break;
            }
            units = next;
            offset += c.len_utf8();
        }
        offset.min(line_end)
    }
}

/// Range of a token in LSP coordinates.
pub fn range(
    text: &str,
    index: &LineIndex,
    start: usize,
    end: usize,
) -> tower_lsp::lsp_types::Range {
    tower_lsp::lsp_types::Range {
        start: index.position(text, start),
        end: index.position(text, end),
    }
}
