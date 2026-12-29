//! VTE escape sequence parser/processor

use vte::{Params, Parser, Perform};

use super::terminal::{Cell, CellAttrs, CursorStyle, TermColor, Terminal};

/// VTE-based terminal processor
pub struct VteProcessor {
    parser: Parser,
}

impl VteProcessor {
    pub fn new() -> Self {
        Self {
            parser: Parser::new(),
        }
    }

    /// Feed bytes to the parser and apply actions to the terminal
    pub fn process(&mut self, terminal: &mut Terminal, data: &[u8]) {
        let mut performer = Performer { terminal };
        self.parser.advance(&mut performer, data);
    }
}

impl Default for VteProcessor {
    fn default() -> Self {
        Self::new()
    }
}

/// Implements the VTE Perform trait to apply escape sequences to the terminal
struct Performer<'a> {
    terminal: &'a mut Terminal,
}

impl<'a> Perform for Performer<'a> {
    fn print(&mut self, c: char) {
        self.terminal.write_char(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            // BEL
            0x07 => {}
            // Backspace
            0x08 => self.terminal.write_char('\x08'),
            // Tab
            0x09 => self.terminal.write_char('\t'),
            // LF/VT/FF
            0x0A..=0x0C => self.terminal.write_char('\n'),
            // CR
            0x0D => self.terminal.write_char('\r'),
            _ => {}
        }
    }

    fn hook(&mut self, _params: &Params, _intermediates: &[u8], _ignore: bool, _action: char) {}

    fn put(&mut self, _byte: u8) {}

    fn unhook(&mut self) {}

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        // OSC sequences: title setting, etc.
        if params.len() >= 2 {
            match params[0] {
                // OSC 0 or 2: set title
                b"0" | b"2" => {
                    if let Ok(title) = std::str::from_utf8(params[1]) {
                        self.terminal.set_title(title);
                    }
                }
                // OSC 8: open a hyperlink on subsequent cells; an empty URI closes it.
                b"8" if params.len() >= 3 => {
                    if params[2].is_empty() {
                        self.terminal.set_hyperlink(None);
                    } else if params[2].len() <= 2048 {
                        if let Ok(target) = std::str::from_utf8(params[2]) {
                            self.terminal.set_hyperlink(Some(target.to_string()));
                        } else {
                            self.terminal.set_hyperlink(None);
                        }
                    } else {
                        self.terminal.set_hyperlink(None);
                    }
                }
                _ => {}
            }
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &Params,
        _intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        let ps: Vec<u16> = params.iter().flat_map(|s| s.iter()).copied().collect();

        let p0 = ps.first().copied().unwrap_or(0);

        match action {
            // CUU: cursor up
            'A' => {
                let n = p0.max(1);
                let cursor = self.terminal.cursor();
                self.terminal
                    .set_cursor(cursor.row.saturating_sub(n), cursor.col);
            }
            // CUD: cursor down
            'B' => {
                let n = p0.max(1);
                let cursor = self.terminal.cursor();
                let max_row = self.terminal.size().rows.saturating_sub(1);
                self.terminal
                    .set_cursor((cursor.row + n).min(max_row), cursor.col);
            }
            // CUF: cursor forward
            'C' => {
                let n = p0.max(1);
                let cursor = self.terminal.cursor();
                let max_col = self.terminal.size().cols.saturating_sub(1);
                self.terminal
                    .set_cursor(cursor.row, (cursor.col + n).min(max_col));
            }
            // CUB: cursor backward
            'D' => {
                let n = p0.max(1);
                let cursor = self.terminal.cursor();
                self.terminal
                    .set_cursor(cursor.row, cursor.col.saturating_sub(n));
            }
            // CUP/HVP: cursor position (1-indexed)
            'H' | 'f' => {
                let row = p0.saturating_sub(1);
                let col = ps.get(1).copied().unwrap_or(1).saturating_sub(1);
                self.terminal.set_cursor(row, col);
            }
            // ED: erase in display
            'J' => match p0 {
                0 => {
                    // Erase from cursor to end of screen
                    let cursor = self.terminal.cursor();
                    let size = self.terminal.size();
                    for row in cursor.row..size.rows {
                        let start_col = if row == cursor.row { cursor.col } else { 0 };
                        for col in start_col..size.cols {
                            self.terminal.grid_mut().set(row, col, Cell::default());
                        }
                    }
                }
                1 => {
                    // Erase from start to cursor
                    let cursor = self.terminal.cursor();
                    for row in 0..=cursor.row {
                        let end_col = if row == cursor.row {
                            cursor.col
                        } else {
                            self.terminal.size().cols
                        };
                        for col in 0..end_col {
                            self.terminal.grid_mut().set(row, col, Cell::default());
                        }
                    }
                }
                2 | 3 => {
                    // Erase entire screen
                    self.terminal.clear();
                }
                _ => {}
            },
            // EL: erase in line
            'K' => {
                let cursor = self.terminal.cursor();
                let size = self.terminal.size();
                match p0 {
                    0 => {
                        for col in cursor.col..size.cols {
                            self.terminal
                                .grid_mut()
                                .set(cursor.row, col, Cell::default());
                        }
                    }
                    1 => {
                        for col in 0..=cursor.col {
                            self.terminal
                                .grid_mut()
                                .set(cursor.row, col, Cell::default());
                        }
                    }
                    2 => {
                        self.terminal.grid_mut().clear_row(cursor.row);
                    }
                    _ => {}
                }
            }
            // SGR: select graphic rendition
            'm' => self.apply_sgr(&ps),
            // SM/RM: set/reset mode (cursor visibility, etc.)
            'h' | 'l' => {
                let set = action == 'h';
                for &p in &ps {
                    match p {
                        // DECTCEM: cursor visibility
                        25 => self.terminal.set_cursor_visible(set),
                        // Alternate screen
                        47 | 1047 | 1049 => {
                            if set {
                                self.terminal.enter_alt_screen();
                            } else {
                                self.terminal.leave_alt_screen();
                            }
                        }
                        // Bracketed paste mode
                        2004 => self.terminal.set_bracketed_paste_enabled(set),
                        // Focus reporting
                        1004 => self.terminal.set_focus_reporting_enabled(set),
                        // Mouse tracking and SGR coordinates
                        1000 | 1002 | 1003 | 1006 => self.terminal.set_mouse_mode(p, set),
                        _ => {}
                    }
                }
            }
            // DECSCUSR: cursor style
            'q' => match p0 {
                0..=2 => self.terminal.set_cursor_style(CursorStyle::Block),
                3 | 4 => self.terminal.set_cursor_style(CursorStyle::Underline),
                5 | 6 => self.terminal.set_cursor_style(CursorStyle::Bar),
                _ => {}
            },
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, _byte: u8) {}
}

impl<'a> Performer<'a> {
    fn apply_sgr(&mut self, params: &[u16]) {
        if params.is_empty() || params == [0] {
            self.terminal.reset_attrs();
            return;
        }

        let mut attrs = *self.terminal.current_attrs();
        let mut i = 0;

        while i < params.len() {
            match params[i] {
                0 => attrs = CellAttrs::default(),
                1 => attrs.bold = true,
                3 => attrs.italic = true,
                4 => attrs.underline = true,
                5 => attrs.blink = true,
                7 => attrs.reverse = true,
                8 => attrs.hidden = true,
                9 => attrs.strikethrough = true,
                22 => attrs.bold = false,
                23 => attrs.italic = false,
                24 => attrs.underline = false,
                25 => attrs.blink = false,
                27 => attrs.reverse = false,
                28 => attrs.hidden = false,
                29 => attrs.strikethrough = false,
                // Standard foreground colors (30-37)
                n @ 30..=37 => attrs.fg = TermColor::Indexed((n - 30) as u8),
                // Default foreground
                39 => attrs.fg = TermColor::Default,
                // Standard background colors (40-47)
                n @ 40..=47 => attrs.bg = TermColor::Indexed((n - 40) as u8),
                // Default background
                49 => attrs.bg = TermColor::Default,
                // Bright foreground colors (90-97)
                n @ 90..=97 => attrs.fg = TermColor::Indexed((n - 90 + 8) as u8),
                // Bright background colors (100-107)
                n @ 100..=107 => attrs.bg = TermColor::Indexed((n - 100 + 8) as u8),
                // 256-color foreground: 38;5;n
                38 if i + 2 < params.len() && params[i + 1] == 5 => {
                    attrs.fg = TermColor::Indexed(color_component(params[i + 2]));
                    i += 2;
                }
                // 256-color background: 48;5;n
                48 if i + 2 < params.len() && params[i + 1] == 5 => {
                    attrs.bg = TermColor::Indexed(color_component(params[i + 2]));
                    i += 2;
                }
                // 24-bit RGB foreground: 38;2;r;g;b
                38 if i + 4 < params.len() && params[i + 1] == 2 => {
                    attrs.fg = TermColor::Rgb(
                        color_component(params[i + 2]),
                        color_component(params[i + 3]),
                        color_component(params[i + 4]),
                    );
                    i += 4;
                }
                // 24-bit RGB background: 48;2;r;g;b
                48 if i + 4 < params.len() && params[i + 1] == 2 => {
                    attrs.bg = TermColor::Rgb(
                        color_component(params[i + 2]),
                        color_component(params[i + 3]),
                        color_component(params[i + 4]),
                    );
                    i += 4;
                }
                _ => {}
            }
            i += 1;
        }

        self.terminal.set_attrs(attrs);
    }
}

fn color_component(value: u16) -> u8 {
    value.min(u8::MAX as u16) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::terminal::TerminalSize;

    /// `CSI 2 K` (erase entire line) must clear every column of the
    /// cursor's row, not just the columns before/after the cursor — this
    /// now goes through `Grid::clear_row` instead of a per-column loop.
    #[test]
    fn csi_2k_clears_the_entire_row() {
        let mut terminal = Terminal::new(TerminalSize { cols: 10, rows: 3 });
        let mut vte = VteProcessor::new();

        vte.process(&mut terminal, b"row of text");
        terminal.set_cursor(0, 4);
        vte.process(&mut terminal, b"\x1b[2K");

        for col in 0..10 {
            let cell = terminal.grid().get(0, col).unwrap();
            assert_eq!(cell.char, '\0', "column {col} was not cleared");
        }
    }

    /// `CSI 0 K` (erase from cursor to end of line) leaves columns before
    /// the cursor untouched — regression guard for the sibling `2K` arm.
    #[test]
    fn csi_0k_only_clears_from_cursor_onward() {
        // 2 rows (not 1) so writing exactly `cols` characters wraps to a
        // second row instead of scrolling row 0 into history and leaving
        // it blank — this test asserts on row 0's post-write content.
        let mut terminal = Terminal::new(TerminalSize { cols: 10, rows: 2 });
        let mut vte = VteProcessor::new();

        vte.process(&mut terminal, b"abcdefghij");
        terminal.set_cursor(0, 5);
        vte.process(&mut terminal, b"\x1b[K");

        assert_eq!(terminal.grid().get(0, 0).unwrap().char, 'a');
        assert_eq!(terminal.grid().get(0, 4).unwrap().char, 'e');
        assert_eq!(terminal.grid().get(0, 5).unwrap().char, '\0');
        assert_eq!(terminal.grid().get(0, 9).unwrap().char, '\0');
    }

    #[test]
    fn bracketed_paste_mode_tracks_set_and_reset() {
        let mut terminal = Terminal::new(TerminalSize::default());
        let mut vte = VteProcessor::new();

        vte.process(&mut terminal, b"\x1b[?2004h");
        assert!(terminal.bracketed_paste_enabled());

        vte.process(&mut terminal, b"\x1b[?2004l");
        assert!(!terminal.bracketed_paste_enabled());
    }

    #[test]
    fn extended_color_components_are_saturated_without_wrapping() {
        let mut terminal = Terminal::new(TerminalSize::default());
        let mut vte = VteProcessor::new();
        vte.process(&mut terminal, b"\x1b[38;5;300mX\x1b[48;2;260;2;999mY");

        assert_eq!(
            terminal.grid().get(0, 0).unwrap().attrs.fg,
            TermColor::Indexed(255)
        );
        assert_eq!(
            terminal.grid().get(0, 1).unwrap().attrs.bg,
            TermColor::Rgb(255, 2, 255)
        );
    }
}
