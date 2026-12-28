//! Inspect a bounded terminal screen before sending a model turn. Dialogue
//! output never becomes the answer. Claude Code writes that in its transcript.
const ROWS: usize = 40;
const COLS: usize = 120;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Prompt {
    Drawing,
    Ready,
    Trust { yes: bool, path_shown: bool },
    Blocked(&'static str),
}

pub(super) struct Screen {
    cells: [[char; COLS]; ROWS],
    row: usize,
    column: usize,
    saved: (usize, usize),
    mode: Mode,
    parameters: Vec<u8>,
    utf8: Vec<u8>,
    answers: Vec<u8>,
}

#[derive(Clone, Copy)]
enum Mode {
    Plain,
    Escape,
    Control,
    String,
    EndString,
}

impl Screen {
    pub(super) fn new() -> Self {
        Self {
            cells: [[' '; COLS]; ROWS],
            row: 0,
            column: 0,
            saved: (0, 0),
            mode: Mode::Plain,
            parameters: Vec::with_capacity(32),
            utf8: Vec::with_capacity(4),
            answers: Vec::new(),
        }
    }

    pub(super) fn receive(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match (self.mode, byte) {
                (Mode::Plain, 0x1b) => {
                    self.utf8.clear();
                    self.mode = Mode::Escape;
                }
                (Mode::Plain, b'\r') => self.column = 0,
                (Mode::Plain, b'\n') => self.line_down(),
                (Mode::Plain, 0x08) => self.column = self.column.saturating_sub(1),
                (Mode::Plain, b'\t') => self.column = ((self.column / 8 + 1) * 8).min(COLS - 1),
                (Mode::Plain, 0x20..=0x7e | 0x80..=0xff) => self.character(byte),
                (Mode::Plain, _) => {}
                (Mode::Escape, b'[') => {
                    self.parameters.clear();
                    self.mode = Mode::Control;
                }
                (Mode::Escape, b']' | b'P' | b'^' | b'_') => self.mode = Mode::String,
                (Mode::Escape, b'7') => {
                    self.saved = (self.row, self.column);
                    self.mode = Mode::Plain;
                }
                (Mode::Escape, b'8') => {
                    (self.row, self.column) = self.saved;
                    self.mode = Mode::Plain;
                }
                (Mode::Escape, _) => self.mode = Mode::Plain,
                (Mode::Control, 0x40..=0x7e) => {
                    self.command(byte);
                    self.mode = Mode::Plain;
                }
                (Mode::Control, _) if self.parameters.len() < 32 => self.parameters.push(byte),
                (Mode::Control, _) => self.mode = Mode::Plain,
                (Mode::String | Mode::EndString, 0x07) | (Mode::EndString, b'\\') => {
                    self.mode = Mode::Plain
                }
                (Mode::String, 0x1b) => self.mode = Mode::EndString,
                (Mode::String | Mode::EndString, _) => self.mode = Mode::String,
            }
        }
    }

    pub(super) fn take_answers(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.answers)
    }

    fn character(&mut self, byte: u8) {
        self.utf8.push(byte);
        match std::str::from_utf8(&self.utf8) {
            Ok(text) => {
                if let Some(ch) = text.chars().next() {
                    if self.column == COLS {
                        self.column = 0;
                        self.line_down();
                    }
                    self.cells[self.row][self.column] = ch;
                    self.column += 1;
                }
                self.utf8.clear();
            }
            Err(error) if error.error_len().is_some() => self.utf8.clear(),
            Err(_) => {}
        }
    }

    fn line_down(&mut self) {
        if self.row + 1 == ROWS {
            self.cells.rotate_left(1);
            self.cells[ROWS - 1].fill(' ');
        } else {
            self.row += 1;
        }
    }

    fn command(&mut self, byte: u8) {
        let raw = std::str::from_utf8(&self.parameters).unwrap_or_default();
        let mut fields = raw.split(';').map(|p| p.parse::<usize>().unwrap_or(0));
        let first = fields.next().unwrap_or(0);
        let second = fields.next().unwrap_or(0);
        let count = first.max(1);
        let column = self.column.min(COLS - 1);
        match byte {
            b'n' if raw == "6" => {
                use std::io::Write;
                write!(self.answers, "\x1b[{};{}R", self.row + 1, column + 1)
                    .expect("writing to a byte vector succeeds");
            }
            b'c' if matches!(raw, "" | "0") => self.answers.extend_from_slice(b"\x1b[?1;2c"),
            b'H' | b'f' => {
                self.row = count.saturating_sub(1).min(ROWS - 1);
                self.column = second.saturating_sub(1).min(COLS - 1);
            }
            b'A' => self.row = self.row.saturating_sub(count),
            b'B' | b'e' => self.row = self.row.saturating_add(count).min(ROWS - 1),
            b'C' | b'a' => self.column = column.saturating_add(count).min(COLS - 1),
            b'D' => self.column = column.saturating_sub(count),
            b'E' => {
                self.row = self.row.saturating_add(count).min(ROWS - 1);
                self.column = 0;
            }
            b'F' => {
                self.row = self.row.saturating_sub(count);
                self.column = 0;
            }
            b'G' | b'`' => self.column = count.saturating_sub(1).min(COLS - 1),
            b'd' => self.row = count.saturating_sub(1).min(ROWS - 1),
            b'J' => match first {
                0 => {
                    self.cells[self.row][column..].fill(' ');
                    self.cells[self.row + 1..].fill([' '; COLS]);
                }
                1 => {
                    self.cells[..self.row].fill([' '; COLS]);
                    self.cells[self.row][..=column].fill(' ');
                }
                2 | 3 => self.cells.fill([' '; COLS]),
                _ => {}
            },
            b'K' => match first {
                0 => self.cells[self.row][column..].fill(' '),
                1 => self.cells[self.row][..=column].fill(' '),
                2 => self.cells[self.row].fill(' '),
                _ => {}
            },
            b'X' => self.cells[self.row][column..column.saturating_add(count).min(COLS)].fill(' '),
            b's' => self.saved = (self.row, self.column),
            b'u' => (self.row, self.column) = self.saved,
            b'h' | b'l' if matches!(raw, "?47" | "?1047" | "?1049") => {
                self.cells.fill([' '; COLS]);
                (self.row, self.column) = (0, 0);
            }
            _ => {}
        }
    }

    pub(super) fn paste_markers(&self) -> (Vec<usize>, Vec<usize>) {
        let cells: String = self.cells.iter().flatten().collect();
        (
            image_numbers(&cells).collect(),
            marker_numbers(&cells, "[Pasted text #", ' ').collect(),
        )
    }

    pub(super) fn prompt(&self, paths: &[&str]) -> Prompt {
        let rows: Vec<String> = self.cells.iter().map(|row| row.iter().collect()).collect();
        let active: Vec<&str> = rows
            .iter()
            .map(|row| row.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let tail = &active[active.len().saturating_sub(12)..];
        let text = tail.join(" ");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.contains("Bypass Permissions") {
            return Prompt::Blocked("Claude Code asks to enable Bypass Permissions");
        }
        if [
            "Select login method",
            "Choose a login method",
            "Log in with your Claude account",
            "/oauth/authorize",
        ]
        .iter()
        .any(|marker| text.contains(marker))
        {
            return Prompt::Blocked("Claude Code requires sign-in before opening its prompt");
        }
        if text.contains("Security notes:") {
            return Prompt::Blocked("Claude Code requires interactive onboarding");
        }
        if text.contains("Do you trust the files in this folder")
            || text.contains("Do you trust this folder")
            || text.contains("Quick safety check")
        {
            return trust(tail, paths.iter().any(|path| displayed_path(tail, path)));
        }
        if tail
            .windows(3)
            .any(|rows| rule(rows[0]) && input(rows[1]) && rule(rows[2]))
        {
            Prompt::Ready
        } else {
            Prompt::Drawing
        }
    }
}

pub(super) fn image_numbers(text: &str) -> impl Iterator<Item = usize> {
    marker_numbers(text, "[Image #", ']')
}

fn marker_numbers(text: &str, prefix: &'static str, end: char) -> impl Iterator<Item = usize> {
    text.split(prefix).skip(1).filter_map(move |rest| {
        let (number, _) = rest.split_once(end)?;
        if number.bytes().all(|b| b.is_ascii_digit()) {
            number.parse().ok()
        } else {
            None
        }
    })
}

fn displayed_path(rows: &[&str], path: &str) -> bool {
    rows.iter().enumerate().any(|(start, _)| {
        let mut remaining = path;
        for row in &rows[start..] {
            if *row == remaining {
                return true;
            }
            // A long absolute path can fill one row and continue on the next.
            if row.chars().count() != COLS {
                break;
            }
            let Some(rest) = remaining.strip_prefix(row) else {
                break;
            };
            remaining = rest;
        }
        false
    })
}

fn trust(rows: &[&str], path_shown: bool) -> Prompt {
    let mut no = None;
    let mut yes = None;
    for row in rows {
        let selected = row.starts_with('❯');
        let option = row.strip_prefix('❯').unwrap_or(row).trim();
        match option {
            "No, exit" if no.is_none() => no = Some(selected),
            "Yes, I trust this folder" if yes.is_none() => yes = Some(selected),
            "No, exit" | "Yes, I trust this folder" => return Prompt::Drawing,
            _ => {}
        }
    }
    match (no, yes) {
        (Some(no), Some(yes)) if no != yes => Prompt::Trust { yes, path_shown },
        _ => Prompt::Drawing,
    }
}

fn input(row: &str) -> bool {
    row == "❯"
        || row.strip_prefix("❯\u{a0}").is_some_and(|placeholder| {
            !placeholder.trim().is_empty()
                && !["No, exit", "Yes, I trust"]
                    .iter()
                    .any(|option| placeholder.trim_start().starts_with(option))
        })
}

fn rule(row: &str) -> bool {
    row.chars().count() >= 8 && row.chars().all(|c| matches!(c, '─' | '━'))
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_screen.rs"]
mod tests;
