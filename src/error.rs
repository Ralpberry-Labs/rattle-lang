//! Compile errors with source locations and pretty printing.

use std::fmt;

#[derive(Debug, Clone)]
pub struct CompileError {
    pub msg: String,
    pub line: u32,
    pub col: u32,
    pub note: Option<String>,
}

pub type Result<T> = std::result::Result<T, CompileError>;

impl CompileError {
    pub fn new(msg: impl Into<String>, line: u32, col: u32) -> Self {
        CompileError {
            msg: msg.into(),
            line,
            col,
            note: None,
        }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// Renders the error in a rustc-like format with the offending source line.
    pub fn render(&self, file: &str, src: &str, color: bool) -> String {
        let (red, blue, bold, reset) = if color {
            ("\x1b[1;31m", "\x1b[1;34m", "\x1b[1m", "\x1b[0m")
        } else {
            ("", "", "", "")
        };
        let mut out = format!("{red}error{reset}{bold}: {}{reset}\n", self.msg);
        let gutter = self.line.to_string().len();
        let pad = " ".repeat(gutter);
        out += &format!(
            "{pad}{blue}-->{reset} {}:{}:{}\n",
            file, self.line, self.col
        );
        if let Some(text) = src.lines().nth(self.line.saturating_sub(1) as usize) {
            out += &format!("{pad} {blue}|{reset}\n");
            out += &format!("{blue}{}{reset} {blue}|{reset} {}\n", self.line, text);
            let caret_pad: String = text
                .chars()
                .take(self.col.saturating_sub(1) as usize)
                .map(|c| if c == '\t' { '\t' } else { ' ' })
                .collect();
            out += &format!("{pad} {blue}|{reset} {caret_pad}{red}^{reset}\n");
        }
        if let Some(n) = &self.note {
            out += &format!("{pad} {blue}={reset} {bold}note{reset}: {}\n", n);
        }
        out
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.col, self.msg)
    }
}
