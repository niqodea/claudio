//! A terminal engine run in the test's process: what the program writes to a pseudo-terminal of
//! its own feeds the engine, as a terminal's window feeds it, and the test reads the engine's rows.
//! Alacritty's own code opens the pseudo-terminal and starts the program in it, as Alacritty's
//! window does, for every engine.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, Options, Pty, Shell};

use super::{Key, Terminal};

/// A terminal's engine: what it does with the program's output, and what it shows.
pub trait Engine: Send {
    /// Takes what the program wrote, and writes what the terminal answers to the program. The
    /// engine has drawn it once this returns.
    fn advance(&mut self, bytes: &[u8]);
    /// Wraps the rows again for a screen `width` columns wide and `height` rows high.
    fn resize(&mut self, width: u16, height: u16);
    /// The scrollback's rows, then the screen's, each with its text and whether it wrapped into
    /// the next.
    fn rows(&self) -> Vec<(String, bool)>;
    fn scrollback_rows(&self) -> usize;
    fn height(&self) -> usize;
    /// The cursor's row on the screen, from 0.
    fn cursor_row(&self) -> usize;
}

/// Makes an engine `width` columns wide and `height` rows high, which answers the program by
/// writing to `answers`.
pub type MakeEngine = fn(u16, u16, File) -> Box<dyn Engine>;

pub struct Emulated {
    name: &'static str,
    engine: Arc<Mutex<Box<dyn Engine>>>,
    /// How many bytes of the program's output the engine took.
    drawn: Arc<AtomicUsize>,
    /// The pseudo-terminal, with the program in it, none once closed.
    pty: Mutex<Option<Pty>>,
    writer: File,
    pid: libc::pid_t,
    /// How the program ended, once it did, as `waitpid` tells it.
    status: Mutex<Option<libc::c_int>>,
}

impl Emulated {
    pub fn start(
        name: &'static str,
        make_engine: MakeEngine,
        width: u16,
        height: u16,
        program: &str,
    ) -> Self {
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
        let answers = writer.try_clone().expect("the answers' writer");
        let engine = Arc::new(Mutex::new(make_engine(width, height, answers)));
        let reader_engine = Arc::clone(&engine);
        let drawn = Arc::new(AtomicUsize::new(0));
        let reader_drawn = Arc::clone(&drawn);
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(read) => {
                        lock(&reader_engine).advance(&buffer[..read]);
                        reader_drawn.fetch_add(read, Ordering::SeqCst);
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    // The program's end closes the terminal, and the read fails with EIO
                    Err(_) => return,
                }
            }
        });
        Emulated {
            name,
            engine,
            drawn,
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

    /// The text of `rows`, each row's text with the spaces at its end cut, and with the rows
    /// that wrapped into the next joined to it, when `join`.
    fn text(rows: &[(String, bool)], join: bool) -> String {
        let mut text = String::new();
        let mut line = String::new();
        for (row, wraps) in rows {
            line.push_str(row);
            if join && *wraps {
                continue;
            }
            text.push_str(line.trim_end());
            text.push('\n');
            line.clear();
        }
        text
    }
}

impl Terminal for Emulated {
    fn name(&self) -> &'static str {
        self.name
    }

    fn type_text(&self, text: &str) {
        self.write(text.as_bytes());
    }

    fn press(&self, key: Key) {
        self.write(&key.bytes());
    }

    /// Wraps the rows again, then tells the program, as a terminal's window does.
    fn resize(&self, width: u16, height: u16) {
        let mut engine = lock(&self.engine);
        engine.resize(width, height);
        if let Some(pty) = lock(&self.pty).as_mut() {
            pty.on_resize(window_size(width, height));
        }
    }

    fn screen(&self) -> String {
        let engine = lock(&self.engine);
        let rows = engine.rows();
        Self::text(&rows[engine.scrollback_rows()..], false)
    }

    fn scrollback(&self) -> String {
        let engine = lock(&self.engine);
        let rows = engine.rows();
        Self::text(&rows[..engine.scrollback_rows()], false)
    }

    fn history(&self) -> String {
        Self::text(&lock(&self.engine).rows(), true)
    }

    fn scrollback_rows(&self) -> usize {
        lock(&self.engine).scrollback_rows()
    }

    fn height(&self) -> usize {
        lock(&self.engine).height()
    }

    fn cursor_row(&self) -> usize {
        lock(&self.engine).cursor_row()
    }

    fn drawn_bytes(&self) -> Option<usize> {
        Some(self.drawn.load(Ordering::SeqCst))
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

    /// Drops the pseudo-terminal, which hangs up on the program, as a terminal's window does as
    /// it closes.
    fn close(&mut self) {
        lock(&self.pty).take();
    }
}

impl Drop for Emulated {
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
