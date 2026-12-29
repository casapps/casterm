//! Terminal emulation core

/// Terminal dimensions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

/// Cursor position
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CursorPos {
    pub row: u16,
    pub col: u16,
}

/// Cursor style
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorStyle {
    #[default]
    Block,
    Underline,
    Bar,
}

/// Terminal color: default, 256-color indexed, or 24-bit RGB
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TermColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Cell attributes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellAttrs {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub blink: bool,
    pub reverse: bool,
    pub hidden: bool,
    pub strikethrough: bool,
    pub fg: TermColor,
    pub bg: TermColor,
}

/// A single terminal cell
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub char: char,
    pub text: String,
    pub width: u8,
    pub attrs: CellAttrs,
    pub hyperlink: Option<String>,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            char: '\0',
            text: String::new(),
            width: 1,
            attrs: CellAttrs::default(),
            hyperlink: None,
        }
    }
}

impl Cell {
    pub fn with_attrs(char: char, attrs: CellAttrs) -> Self {
        Self {
            char,
            text: char.to_string(),
            width: unicode_width::UnicodeWidthChar::width(char)
                .unwrap_or(1)
                .max(1) as u8,
            attrs,
            hyperlink: None,
        }
    }
}

/// Terminal grid (screen buffer)
pub struct Grid {
    cells: Vec<Cell>,
    size: TerminalSize,
}

impl Grid {
    pub fn new(size: TerminalSize) -> Self {
        let size = TerminalSize {
            cols: size.cols.max(1),
            rows: size.rows.max(1),
        };
        let capacity = size.cols as usize * size.rows as usize;
        Self {
            cells: vec![Cell::default(); capacity],
            size,
        }
    }

    pub fn size(&self) -> TerminalSize {
        self.size
    }

    pub fn resize(&mut self, new_size: TerminalSize) {
        let new_size = TerminalSize {
            cols: new_size.cols.max(1),
            rows: new_size.rows.max(1),
        };
        let old_size = self.size;
        let old_cells = std::mem::take(&mut self.cells);
        let capacity = new_size.cols as usize * new_size.rows as usize;
        let mut cells = vec![Cell::default(); capacity];
        for row in 0..old_size.rows.min(new_size.rows) {
            for col in 0..old_size.cols.min(new_size.cols) {
                let old_index = row as usize * old_size.cols as usize + col as usize;
                let new_index = row as usize * new_size.cols as usize + col as usize;
                if let (Some(source), Some(target)) =
                    (old_cells.get(old_index), cells.get_mut(new_index))
                {
                    target.clone_from(source);
                }
            }
            normalize_cell_row(
                &mut cells[row as usize * new_size.cols as usize
                    ..(row as usize + 1) * new_size.cols as usize],
            );
        }
        self.cells = cells;
        self.size = new_size;
    }

    pub fn get(&self, row: u16, col: u16) -> Option<&Cell> {
        if row < self.size.rows && col < self.size.cols {
            let idx = row as usize * self.size.cols as usize + col as usize;
            self.cells.get(idx)
        } else {
            None
        }
    }

    pub fn row(&self, row: u16) -> Option<&[Cell]> {
        if row >= self.size.rows {
            return None;
        }
        let start = row as usize * self.size.cols as usize;
        self.cells.get(start..start + self.size.cols as usize)
    }

    pub fn get_mut(&mut self, row: u16, col: u16) -> Option<&mut Cell> {
        if row < self.size.rows && col < self.size.cols {
            let idx = row as usize * self.size.cols as usize + col as usize;
            self.cells.get_mut(idx)
        } else {
            None
        }
    }

    pub fn set(&mut self, row: u16, col: u16, cell: Cell) {
        if let Some(c) = self.get_mut(row, col) {
            *c = cell;
        }
    }

    pub fn clear(&mut self) {
        for cell in &mut self.cells {
            *cell = Cell::default();
        }
    }

    pub fn clear_row(&mut self, row: u16) {
        for col in 0..self.size.cols {
            if let Some(cell) = self.get_mut(row, col) {
                *cell = Cell::default();
            }
        }
    }

    /// Scroll the grid up by n lines
    pub fn scroll_up(&mut self, n: u16) {
        let n = n.min(self.size.rows) as usize;
        let row_size = self.size.cols as usize;

        // Clone complete cells so grapheme and hyperlink metadata move with text.
        for row in 0..self.size.rows as usize - n {
            let source = (row + n) * row_size;
            let target = row * row_size;
            for col in 0..row_size {
                self.cells[target + col] = self.cells[source + col].clone();
            }
        }

        // Clear the bottom n rows
        let start = (self.size.rows as usize - n) * row_size;
        for cell in &mut self.cells[start..] {
            *cell = Cell::default();
        }
    }
}

fn normalize_cell_row(cells: &mut [Cell]) {
    for col in 0..cells.len() {
        let cell = &cells[col];
        let orphan_continuation = cell.width == 0
            && (col == 0
                || cells
                    .get(col - 1)
                    .is_none_or(|previous| previous.width <= 1 || previous.text.is_empty()));
        let clipped_wide_cell = cell.width > 1 && col + cell.width as usize > cells.len();
        if orphan_continuation || clipped_wide_cell {
            cells[col] = Cell::default();
        }
    }
}

/// Terminal state machine
pub struct Terminal {
    grid: Grid,
    alt_grid: Option<Grid>,
    cursor: CursorPos,
    cursor_style: CursorStyle,
    cursor_visible: bool,
    bracketed_paste_enabled: bool,
    focus_reporting_enabled: bool,
    mouse_reporting_enabled: bool,
    mouse_tracking_modes: u8,
    sgr_mouse_enabled: bool,
    attrs: CellAttrs,
    current_hyperlink: Option<String>,
    title: String,
    // Scrollback buffer
    scrollback: Vec<Vec<Cell>>,
    scrollback_limit: usize,
}

impl Terminal {
    pub fn new(size: TerminalSize) -> Self {
        Self {
            grid: Grid::new(size),
            alt_grid: None,
            cursor: CursorPos::default(),
            cursor_style: CursorStyle::default(),
            cursor_visible: true,
            bracketed_paste_enabled: false,
            focus_reporting_enabled: false,
            mouse_reporting_enabled: false,
            mouse_tracking_modes: 0,
            sgr_mouse_enabled: false,
            attrs: CellAttrs::default(),
            current_hyperlink: None,
            title: String::new(),
            scrollback: Vec::new(),
            scrollback_limit: 10000,
        }
    }

    pub fn size(&self) -> TerminalSize {
        self.grid.size()
    }

    pub fn resize(&mut self, new_size: TerminalSize) {
        self.grid.resize(new_size);
        if let Some(ref mut alt) = self.alt_grid {
            alt.resize(new_size);
        }
        let size = self.grid.size();
        for row in &mut self.scrollback {
            row.resize(size.cols as usize, Cell::default());
            normalize_cell_row(row);
        }
        self.set_cursor(
            self.cursor.row.min(size.rows - 1),
            self.cursor.col.min(size.cols - 1),
        );
    }

    pub fn cursor(&self) -> CursorPos {
        self.cursor
    }

    pub fn cursor_style(&self) -> CursorStyle {
        self.cursor_style
    }

    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    pub fn bracketed_paste_enabled(&self) -> bool {
        self.bracketed_paste_enabled
    }

    pub fn set_bracketed_paste_enabled(&mut self, enabled: bool) {
        self.bracketed_paste_enabled = enabled;
    }

    pub fn focus_reporting_enabled(&self) -> bool {
        self.focus_reporting_enabled
    }

    pub fn set_focus_reporting_enabled(&mut self, enabled: bool) {
        self.focus_reporting_enabled = enabled;
    }

    pub fn mouse_reporting_enabled(&self) -> bool {
        self.mouse_reporting_enabled
    }

    pub fn mouse_motion_reporting_enabled(&self) -> bool {
        self.mouse_tracking_modes & (2 | 4) != 0
    }

    pub fn sgr_mouse_enabled(&self) -> bool {
        self.sgr_mouse_enabled
    }

    pub fn set_mouse_mode(&mut self, mode: u16, enabled: bool) {
        match mode {
            1000 | 1002 | 1003 => {
                let bit = match mode {
                    1000 => 1,
                    1002 => 2,
                    _ => 4,
                };
                if enabled {
                    self.mouse_tracking_modes |= bit;
                } else {
                    self.mouse_tracking_modes &= !bit;
                }
                self.mouse_reporting_enabled = self.mouse_tracking_modes != 0;
            }
            1006 => self.sgr_mouse_enabled = enabled,
            _ => {}
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    pub fn grid_mut(&mut self) -> &mut Grid {
        &mut self.grid
    }

    pub fn scrollback(&self) -> &[Vec<Cell>] {
        &self.scrollback
    }

    pub fn total_lines(&self) -> usize {
        self.scrollback.len() + self.grid.size().rows as usize
    }

    pub fn line(&self, index: usize) -> Option<&[Cell]> {
        if index < self.scrollback.len() {
            return self.scrollback.get(index).map(Vec::as_slice);
        }
        let row = index.checked_sub(self.scrollback.len())?;
        self.grid.row(u16::try_from(row).ok()?)
    }

    pub fn set_scrollback_limit(&mut self, limit: usize) {
        self.scrollback_limit = limit;
        let excess = self.scrollback.len().saturating_sub(limit);
        if excess > 0 {
            self.scrollback.drain(..excess);
        }
    }

    /// Get current cell attributes
    pub fn current_attrs(&self) -> &CellAttrs {
        &self.attrs
    }

    /// Write a character at the current cursor position
    pub fn write_char(&mut self, c: char) {
        match c {
            '\n' => self.newline(),
            '\r' => self.cursor.col = 0,
            '\t' => {
                // Move to next tab stop (every 8 columns)
                let next_tab = ((self.cursor.col / 8) + 1) * 8;
                self.cursor.col = next_tab.min(self.grid.size().cols - 1);
            }
            '\x08' => {
                // Backspace
                if self.cursor.col > 0 {
                    self.set_cursor(self.cursor.row, self.cursor.col - 1);
                }
            }
            _ if !c.is_control() => {
                if self.append_to_previous_grapheme(c) {
                    return;
                }
                let text = c.to_string();
                let width = unicode_width::UnicodeWidthStr::width(text.as_str())
                    .max(1)
                    .min(self.grid.size().cols as usize) as u8;
                if self.cursor.col.saturating_add(width as u16) > self.grid.size().cols {
                    self.newline();
                }
                let mut cell = Cell::with_attrs(c, self.attrs);
                cell.text = text;
                cell.width = width;
                cell.hyperlink.clone_from(&self.current_hyperlink);
                self.grid.set(self.cursor.row, self.cursor.col, cell);
                for offset in 1..width as u16 {
                    self.grid.set(
                        self.cursor.row,
                        self.cursor.col + offset,
                        Cell {
                            attrs: self.attrs,
                            hyperlink: self.current_hyperlink.clone(),
                            width: 0,
                            ..Cell::default()
                        },
                    );
                }
                self.cursor.col += width as u16;
                if self.cursor.col >= self.grid.size().cols {
                    self.newline();
                }
            }
            _ => {}
        }
    }

    fn append_to_previous_grapheme(&mut self, next: char) -> bool {
        if self.cursor.col == 0 {
            return false;
        }
        let mut col = self.cursor.col - 1;
        while col > 0
            && self
                .grid
                .get(self.cursor.row, col)
                .is_some_and(|cell| cell.width == 0)
        {
            col -= 1;
        }
        let Some(mut cell) = self.grid.get(self.cursor.row, col).cloned() else {
            return false;
        };
        if cell.text.is_empty() {
            return false;
        }
        let old_width = cell.width;
        cell.text.push(next);
        if unicode_segmentation::UnicodeSegmentation::graphemes(cell.text.as_str(), true).count()
            != 1
        {
            return false;
        }
        let new_width = unicode_width::UnicodeWidthStr::width(cell.text.as_str()).max(1) as u8;
        cell.width = new_width;
        self.grid.set(self.cursor.row, col, cell.clone());
        if new_width > old_width && col + 1 < self.grid.size().cols {
            self.grid.set(
                self.cursor.row,
                col + 1,
                Cell {
                    attrs: cell.attrs,
                    hyperlink: cell.hyperlink,
                    width: 0,
                    ..Cell::default()
                },
            );
            self.cursor.col = self.cursor.col.saturating_add(1).min(self.grid.size().cols);
            if self.cursor.col >= self.grid.size().cols {
                self.newline();
            }
        } else if new_width < old_width {
            self.grid.set(self.cursor.row, col + 1, Cell::default());
            self.cursor.col = self.cursor.col.saturating_sub(1);
        }
        true
    }

    fn newline(&mut self) {
        self.cursor.col = 0;
        if self.cursor.row + 1 >= self.grid.size().rows {
            self.scroll();
        } else {
            self.cursor.row += 1;
        }
    }

    fn scroll(&mut self) {
        // Save top line to scrollback
        let row_size = self.grid.size().cols as usize;
        let top_row: Vec<Cell> = (0..row_size)
            .map(|col| self.grid.get(0, col as u16).cloned().unwrap_or_default())
            .collect();

        self.scrollback.push(top_row);

        // Trim scrollback if needed
        while self.scrollback.len() > self.scrollback_limit {
            self.scrollback.remove(0);
        }

        self.grid.scroll_up(1);
    }

    /// Enter alternate screen buffer
    pub fn enter_alt_screen(&mut self) {
        if self.alt_grid.is_none() {
            let mut alt = Grid::new(self.grid.size());
            std::mem::swap(&mut self.grid, &mut alt);
            self.alt_grid = Some(alt);
        }
    }

    /// Leave alternate screen buffer
    pub fn leave_alt_screen(&mut self) {
        if let Some(mut alt) = self.alt_grid.take() {
            std::mem::swap(&mut self.grid, &mut alt);
        }
    }

    /// Set cursor position (0-indexed)
    pub fn set_cursor(&mut self, row: u16, col: u16) {
        self.cursor.row = row.min(self.grid.size().rows.saturating_sub(1));
        let mut col = col.min(self.grid.size().cols.saturating_sub(1));
        if col > 0
            && self
                .grid
                .get(self.cursor.row, col)
                .is_some_and(|cell| cell.width == 0)
        {
            col -= 1;
        }
        self.cursor.col = col;
    }

    /// Set cursor visibility
    pub fn set_cursor_visible(&mut self, visible: bool) {
        self.cursor_visible = visible;
    }

    /// Set cursor style
    pub fn set_cursor_style(&mut self, style: CursorStyle) {
        self.cursor_style = style;
    }

    /// Set terminal title
    pub fn set_title(&mut self, title: impl Into<String>) {
        let title = title.into();
        let mut safe_title = String::with_capacity(title.len().min(256));
        for character in title.chars().filter(|character| !character.is_control()) {
            if safe_title.len() + character.len_utf8() > 256 {
                break;
            }
            safe_title.push(character);
        }
        self.title = safe_title;
    }

    /// Clear the screen
    pub fn clear(&mut self) {
        self.grid.clear();
        self.cursor = CursorPos::default();
    }

    /// Set current cell attributes
    pub fn set_attrs(&mut self, attrs: CellAttrs) {
        self.attrs = attrs;
    }

    pub fn set_hyperlink(&mut self, target: Option<String>) {
        self.current_hyperlink = target.and_then(|target| {
            if target.len() > 2048 || target.chars().any(char::is_control) {
                return None;
            }
            Some(target)
        });
    }

    /// Reset cell attributes to default
    pub fn reset_attrs(&mut self) {
        self.attrs = CellAttrs::default();
    }
}

#[cfg(test)]
mod title_tests {
    use super::{Terminal, TerminalSize};

    #[test]
    fn terminal_title_removes_control_characters() {
        let mut terminal = Terminal::new(TerminalSize::default());
        terminal.set_title("work\u{1b}[31m\u{7} pane\n");

        assert_eq!(terminal.title(), "work[31m pane");
    }

    #[test]
    fn terminal_title_is_limited_to_256_utf8_bytes() {
        let mut terminal = Terminal::new(TerminalSize::default());
        terminal.set_title("界".repeat(100));

        assert_eq!(terminal.title().len(), 255);
        assert!(terminal.title().chars().all(|character| character == '界'));
    }

    #[test]
    fn resize_preserves_rows_when_column_count_changes() {
        let mut terminal = Terminal::new(TerminalSize { cols: 4, rows: 2 });
        for character in "abcdEFG".chars() {
            terminal.write_char(character);
        }

        terminal.resize(TerminalSize { cols: 6, rows: 2 });

        assert_eq!(terminal.grid().get(0, 0).unwrap().char, 'a');
        assert_eq!(terminal.grid().get(1, 0).unwrap().char, 'E');
    }

    #[test]
    fn zero_dimensions_are_normalized_to_one_cell() {
        let terminal = Terminal::new(TerminalSize { cols: 0, rows: 0 });

        assert_eq!(terminal.size(), TerminalSize { cols: 1, rows: 1 });
    }
}
