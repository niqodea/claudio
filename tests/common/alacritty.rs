//! Alacritty's engine, `alacritty_terminal`.

use std::fs::File;
use std::io::Write;
use std::sync::mpsc::{self, Receiver, Sender};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::Processor;

use super::emulated::Engine;

/// The size of the screen, in cells.
struct Size {
    columns: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// Passes on what the engine answers the program, like the cursor's position.
struct Answers(Sender<String>);

impl EventListener for Answers {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            let _ = self.0.send(text);
        }
    }
}

pub struct Alacritty {
    term: Term<Answers>,
    /// The parser, which holds an escape sequence cut between two reads.
    parser: Processor,
    answered: Receiver<String>,
    answers: File,
}

impl Alacritty {
    pub fn engine(width: u16, height: u16, answers: File) -> Box<dyn Engine> {
        let (sender, answered) = mpsc::channel();
        let size = Size {
            columns: usize::from(width),
            lines: usize::from(height),
        };
        Box::new(Alacritty {
            term: Term::new(Config::default(), &size, Answers(sender)),
            parser: Processor::new(),
            answered,
            answers,
        })
    }
}

impl Engine for Alacritty {
    fn advance(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
        for answer in self.answered.try_iter() {
            let _ = self.answers.write_all(answer.as_bytes());
        }
    }

    fn resize(&mut self, width: u16, height: u16) {
        self.term.resize(Size {
            columns: usize::from(width),
            lines: usize::from(height),
        });
    }

    fn rows(&self) -> Vec<(String, bool)> {
        let grid = self.term.grid();
        let first = -i32::try_from(grid.history_size()).expect("a row count");
        let end = i32::try_from(grid.screen_lines()).expect("a height");
        (first..end)
            .map(|line| {
                let row = &grid[Line(line)];
                let mut text = String::new();
                let mut wraps = false;
                for column in 0..grid.columns() {
                    let cell = &row[Column(column)];
                    wraps = cell.flags.contains(Flags::WRAPLINE);
                    if !cell
                        .flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        text.push(cell.c);
                    }
                }
                (text, wraps)
            })
            .collect()
    }

    fn scrollback_rows(&self) -> usize {
        self.term.grid().history_size()
    }

    fn height(&self) -> usize {
        self.term.screen_lines()
    }

    fn cursor_row(&self) -> usize {
        let line = self.term.grid().cursor.point.line.0;
        usize::try_from(line).expect("the cursor is on the screen")
    }
}
