//! Alacritty's engine, fed what the program writes to its own pseudo-terminal, which Alacritty's
//! own code opens and starts the program in, as Alacritty's window does.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::tty::{self, Options, Pty, Shell};
use alacritty_terminal::vte::ansi::Processor;

use super::{Key, Terminal};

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

/// Passes on what the engine answers the program, like the cursor's position, to be written to
/// the program.
#[derive(Clone)]
struct Answers(Sender<String>);

impl EventListener for Answers {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            let _ = self.0.send(text);
        }
    }
}

/// The engine and the parser that feeds it. The parser holds an escape sequence cut between two
/// reads.
struct Screen {
    term: Term<Answers>,
    parser: Processor,
}

pub struct Alacritty {
    screen: Arc<Mutex<Screen>>,
    /// The pseudo-terminal, with the program in it, none once closed.
    pty: Mutex<Option<Pty>>,
    writer: File,
    pid: libc::pid_t,
    /// How the program ended, once it did, as `waitpid` tells it.
    status: Mutex<Option<libc::c_int>>,
}

impl Alacritty {
    pub fn start(width: u16, height: u16, program: &str) -> Self {
        let options = Options {
            shell: Some(Shell::new(
                "sh".to_string(),
                vec!["-c".to_string(), program.to_string()],
            )),
            // As Alacritty sets it where no terminfo of its own is installed
            env: [("TERM".to_string(), "xterm-256color".to_string())].into(),
            ..Options::default()
        };
        let pty = tty::new(&options, window_size(width, height), 0).expect("a pseudo-terminal");
        let pid = libc::pid_t::try_from(pty.child().id()).expect("a process id");
        let mut reader = pty.file().try_clone().expect("the terminal's reader");
        let writer = pty.file().try_clone().expect("the terminal's writer");
        let (answers, answered) = mpsc::channel();
        let size = Size {
            columns: usize::from(width),
            lines: usize::from(height),
        };
        let screen = Arc::new(Mutex::new(Screen {
            term: Term::new(Config::default(), &size, Answers(answers)),
            parser: Processor::new(),
        }));
        let reader_screen = Arc::clone(&screen);
        let mut answer_writer = writer.try_clone().expect("the answers' writer");
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(read) => {
                        let mut screen = lock(&reader_screen);
                        let Screen { term, parser } = &mut *screen;
                        parser.advance(term, &buffer[..read]);
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    // The program's end closes the terminal, and the read fails with EIO
                    Err(_) => return,
                }
                for answer in answered.try_iter() {
                    let _ = answer_writer.write_all(answer.as_bytes());
                }
            }
        });
        Alacritty {
            screen,
            pty: Mutex::new(Some(pty)),
            writer,
            pid,
            status: Mutex::new(None),
        }
    }

    fn write(&self, bytes: &[u8]) {
        (&self.writer)
            .write_all(bytes)
            .expect("the terminal takes the keys");
    }

    /// The text of the rows from `first` to before `end`, each row's text with the spaces at its
    /// end cut, and with the rows that wrapped into the next joined to it, when `join`.
    fn rows(&self, first: i32, end: i32, join: bool) -> String {
        let screen = lock(&self.screen);
        let grid = screen.term.grid();
        let mut text = String::new();
        let mut row_text = String::new();
        for line in first..end {
            let row = &grid[Line(line)];
            let mut wraps = false;
            for column in 0..grid.columns() {
                let cell = &row[Column(column)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                    || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                row_text.push(cell.c);
                wraps = cell.flags.contains(Flags::WRAPLINE);
            }
            if join && wraps {
                continue;
            }
            text.push_str(row_text.trim_end());
            text.push('\n');
            row_text.clear();
        }
        text
    }
}

impl Terminal for Alacritty {
    fn name(&self) -> &'static str {
        "Alacritty"
    }

    fn type_text(&self, text: &str) {
        self.write(text.as_bytes());
    }

    fn press(&self, key: Key) {
        self.write(&key.bytes());
    }

    /// Rewraps the screen, then tells the program, as Alacritty's window does.
    fn resize(&self, width: u16, height: u16) {
        let mut screen = lock(&self.screen);
        screen.term.resize(Size {
            columns: usize::from(width),
            lines: usize::from(height),
        });
        if let Some(pty) = lock(&self.pty).as_mut() {
            pty.on_resize(window_size(width, height));
        }
    }

    fn screen(&self) -> String {
        let lines = i32::try_from(self.height()).expect("a height");
        self.rows(0, lines, false)
    }

    fn scrollback(&self) -> String {
        let rows = i32::try_from(self.scrollback_rows()).expect("a row count");
        self.rows(-rows, 0, false)
    }

    fn history(&self) -> String {
        let rows = i32::try_from(self.scrollback_rows()).expect("a row count");
        let lines = i32::try_from(self.height()).expect("a height");
        self.rows(-rows, lines, true)
    }

    fn scrollback_rows(&self) -> usize {
        lock(&self.screen).term.grid().history_size()
    }

    fn height(&self) -> usize {
        lock(&self.screen).term.screen_lines()
    }

    fn cursor_row(&self) -> usize {
        let line = lock(&self.screen).term.grid().cursor.point.line.0;
        usize::try_from(line).expect("the cursor is on the screen")
    }

    fn pid(&self) -> libc::pid_t {
        self.pid
    }

    fn end_signal(&self) -> Option<libc::c_int> {
        let mut status = lock(&self.status);
        if status.is_none() {
            let mut waited = 0;
            // SAFETY: waitpid only reads the state of the terminal's own child, without blocking
            if unsafe { libc::waitpid(self.pid, &raw mut waited, libc::WNOHANG) } == self.pid {
                *status = Some(waited);
            }
        }
        (*status)
            .filter(|&status| libc::WIFSIGNALED(status))
            .map(|status| libc::WTERMSIG(status))
    }

    /// Drops the pseudo-terminal, which hangs up on the program, as Alacritty's window does as it
    /// closes.
    fn close(&mut self) {
        lock(&self.pty).take();
    }
}

impl Drop for Alacritty {
    fn drop(&mut self) {
        self.close();
    }
}

fn window_size(width: u16, height: u16) -> WindowSize {
    WindowSize {
        num_lines: height,
        num_cols: width,
        cell_width: 1,
        cell_height: 1,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
