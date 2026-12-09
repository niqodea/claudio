//! WezTerm's engine, `wezterm-term`, in the Tattoy project's copy of it.

use std::fs::File;
use std::sync::Arc;

use wezterm_term::color::ColorPalette;
use wezterm_term::{Terminal, TerminalConfiguration, TerminalSize};

use super::emulated::Engine;

/// WezTerm's default colors, which the engine reads through `TerminalConfiguration`, as WezTerm's
/// window implements it.
#[derive(Debug)]
struct Defaults;

impl TerminalConfiguration for Defaults {
    fn color_palette(&self) -> ColorPalette {
        ColorPalette::default()
    }
}

pub struct WezTerm(Terminal);

impl WezTerm {
    pub fn engine(width: u16, height: u16, answers: File) -> Box<dyn Engine> {
        Box::new(WezTerm(Terminal::new(
            size(width, height),
            Arc::new(Defaults),
            "WezTerm",
            "test",
            Box::new(answers),
        )))
    }
}

fn size(width: u16, height: u16) -> TerminalSize {
    TerminalSize {
        rows: usize::from(height),
        cols: usize::from(width),
        ..TerminalSize::default()
    }
}

impl Engine for WezTerm {
    fn advance(&mut self, bytes: &[u8]) {
        self.0.advance_bytes(bytes);
    }

    fn resize(&mut self, width: u16, height: u16) {
        self.0.resize(size(width, height));
    }

    fn rows(&self) -> Vec<(String, bool)> {
        let screen = self.0.screen();
        (screen
            .lines_in_phys_range(0..screen.scrollback_rows())
            .iter())
        .map(|line| (line.as_str().into_owned(), line.last_cell_was_wrapped()))
        .collect()
    }

    /// The rows above the screen: WezTerm's scrollback row count includes the screen's rows.
    fn scrollback_rows(&self) -> usize {
        let screen = self.0.screen();
        screen.scrollback_rows() - screen.physical_rows
    }

    fn height(&self) -> usize {
        self.0.screen().physical_rows
    }

    fn cursor_row(&self) -> usize {
        usize::try_from(self.0.cursor_pos().y).expect("the cursor is on the screen")
    }
}
