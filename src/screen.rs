use unicode_width::UnicodeWidthStr;

/// A single character's byte range inside a `LogicalLine` and its visual cell position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharMap {
    pub byte_start: usize,
    pub byte_end: usize,
    pub row: u16,
    pub col: u16,
    pub width: u16,
}

/// One logical (soft-wrap joined) line on the visible screen.
#[derive(Debug, Clone)]
pub struct LogicalLine {
    pub text: String,
    pub chars: Vec<CharMap>,
}

impl LogicalLine {
    /// Returns the visual `(row, col)` of the character at or containing `byte_idx`.
    pub fn visual_pos(&self, byte_idx: usize) -> Option<(u16, u16)> {
        let idx = self
            .chars
            .binary_search_by(|c| {
                if byte_idx < c.byte_start {
                    std::cmp::Ordering::Greater
                } else if byte_idx >= c.byte_end {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .ok()?;
        let c = self.chars[idx];
        Some((c.row, c.col))
    }

    /// Returns per-row highlight spans `(row, start_col, cell_len)` for `[byte_start..byte_end)`.
    pub fn visual_spans(&self, byte_start: usize, byte_end: usize) -> Vec<(u16, u16, u16)> {
        let mut out: Vec<(u16, u16, u16)> = Vec::new();
        for c in &self.chars {
            if c.byte_end <= byte_start || c.byte_start >= byte_end {
                continue;
            }
            if let Some(last) = out.last_mut() {
                if last.0 == c.row && last.1 + last.2 == c.col {
                    last.2 += c.width.max(1);
                    continue;
                }
            }
            out.push((c.row, c.col, c.width.max(1)));
        }
        out
    }
}

/// Parsed visible terminal screen with both visual rows (for rendering) and
/// soft-wrap-joined logical lines (for matching).
#[derive(Debug, Clone)]
pub struct ScreenGrid {
    pub rows: u16,
    pub cols: u16,
    /// Plain text of each visual row (length == `rows`), trailing spaces trimmed for display.
    pub visual_rows: Vec<String>,
    /// Soft-wrap joined logical lines referencing visual `(row, col)` coordinates.
    pub logical_lines: Vec<LogicalLine>,
}

impl ScreenGrid {
    pub fn from_vt(vt: &str, rows: u16, cols: u16) -> Self {
        let mut parser = vt100::Parser::new(rows, cols, 0);
        parser.process(vt.as_bytes());
        let screen = parser.screen();

        let mut visual_rows = Vec::with_capacity(rows as usize);
        let mut logical_lines = Vec::new();

        let mut cur_text = String::new();
        let mut cur_chars: Vec<CharMap> = Vec::new();

        for r in 0..rows {
            let wrapped = screen.row_wrapped(r);
            let mut row_str = String::new();
            let mut row_chars: Vec<CharMap> = Vec::new();

            // Find last non-empty column if not wrapped, so trailing spaces don't bloat matches.
            let mut last_non_blank: Option<u16> = None;
            for c in 0..cols {
                if let Some(cell) = screen.cell(r, c) {
                    if !cell.is_wide_continuation() {
                        let txt = cell.contents();
                        if !txt.is_empty() && txt != " " {
                            last_non_blank = Some(c);
                        }
                    }
                }
            }

            let end_col = if wrapped {
                cols
            } else {
                last_non_blank.map(|c| c + 1).unwrap_or(0)
            };

            let mut c = 0u16;
            while c < end_col {
                if let Some(cell) = screen.cell(r, c) {
                    if cell.is_wide_continuation() {
                        c += 1;
                        continue;
                    }
                    let txt = cell.contents();
                    let s = if txt.is_empty() { " " } else { txt.as_str() };
                    let w = if cell.is_wide() {
                        2u16
                    } else {
                        UnicodeWidthStr::width(s).max(1) as u16
                    };
                    let byte_start = cur_text.len();
                    cur_text.push_str(s);
                    let byte_end = cur_text.len();
                    row_str.push_str(s);
                    row_chars.push(CharMap {
                        byte_start,
                        byte_end,
                        row: r,
                        col: c,
                        width: w,
                    });
                    c += w;
                } else {
                    let byte_start = cur_text.len();
                    cur_text.push(' ');
                    let byte_end = cur_text.len();
                    row_str.push(' ');
                    row_chars.push(CharMap {
                        byte_start,
                        byte_end,
                        row: r,
                        col: c,
                        width: 1,
                    });
                    c += 1;
                }
            }

            visual_rows.push(row_str);
            cur_chars.extend(row_chars);

            if !wrapped {
                logical_lines.push(LogicalLine {
                    text: std::mem::take(&mut cur_text),
                    chars: std::mem::take(&mut cur_chars),
                });
            }
        }

        if !cur_text.is_empty() || !cur_chars.is_empty() {
            logical_lines.push(LogicalLine {
                text: cur_text,
                chars: cur_chars,
            });
        }

        Self {
            rows,
            cols,
            visual_rows,
            logical_lines,
        }
    }

    /// Computes which starting visual row (`row_offset`) to show when the floating
    /// overlay has `avail_rows` rows (often 1–2 fewer than the underlying pane due to
    /// the floating window header). Drops trailing blank rows first before dropping
    /// top rows, matching `rex-hints`.
    pub fn fit_row_offset(&self, avail_rows: u16) -> u16 {
        if avail_rows >= self.rows {
            return 0;
        }
        let drop = (self.rows - avail_rows) as usize;
        let trailing_blanks = self
            .visual_rows
            .iter()
            .rev()
            .take_while(|l| l.trim().is_empty())
            .count();
        drop.saturating_sub(trailing_blanks) as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_soft_wrapped_url_and_maps_cells() {
        // 3 rows x 10 cols: a 16-char URL wraps across row 0 and row 1.
        let vt = "https://abcd.efg\r\nnext";
        let grid = ScreenGrid::from_vt(vt, 3, 10);
        assert_eq!(grid.logical_lines[0].text, "https://abcd.efg");
        assert_eq!(grid.logical_lines[0].visual_pos(0), Some((0, 0)));
        assert_eq!(grid.logical_lines[0].visual_pos(10), Some((1, 0)));
        let spans = grid.logical_lines[0].visual_spans(0, 16);
        assert_eq!(spans, vec![(0, 0, 10), (1, 0, 6)]);
        assert_eq!(grid.logical_lines[1].text, "next");
        assert_eq!(grid.logical_lines[1].visual_pos(0), Some((2, 0)));
    }

    #[test]
    fn fit_row_offset_drops_trailing_blanks_first() {
        let grid = ScreenGrid::from_vt("line0\r\nline1\r\n", 4, 20);
        // rows 2 and 3 are blank, so fitting into 3 rows needs 0 top-row drop.
        assert_eq!(grid.fit_row_offset(3), 0);
        assert_eq!(grid.fit_row_offset(2), 0);
        assert_eq!(grid.fit_row_offset(1), 1);
    }
}
