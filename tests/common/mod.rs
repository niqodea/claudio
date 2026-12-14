//! A terminal for a test to run claudio in, which the test drives and reads: Alacritty's engine by
//! default, and the engines of WezTerm, kitty and Ghostty and tmux too with their features. Each
//! test runs in every terminal of the build, so a terminal that breaks claudio fails the test.
//!
//! Alacritty's engine is `alacritty_terminal`. It rewraps the screen as a window resizes, as a
//! terminal does, and needs nothing installed, so `cargo test` runs it. The test reads its grid
//! itself, in the process, with no window.

#![allow(dead_code, reason = "each test uses only part of the terminal")]

mod alacritty;
mod emulated;
#[cfg(feature = "ghostty")]
mod ghostty;
#[cfg(feature = "kitty")]
mod kitty;
#[cfg(any(feature = "kitty", feature = "ghostty"))]
mod process;
#[cfg(feature = "tmux")]
mod tmux;
#[cfg(feature = "wezterm")]
mod wezterm;

use std::path::Path;

use emulated::Emulated;
use std::thread;
use std::time::{Duration, Instant};

/// How long a step may take before the test gives up on it, far above what any step takes.
const STEP_LIMIT: Duration = Duration::from_secs(10);

/// A key the test presses.
#[derive(Clone, Copy)]
pub enum Key {
    Enter,
    Escape,
    /// Ctrl with a letter, like Ctrl+C.
    Ctrl(char),
}

impl Key {
    /// The bytes a terminal sends for the key.
    fn bytes(self) -> Vec<u8> {
        match self {
            Key::Enter => b"\r".to_vec(),
            Key::Escape => b"\x1b".to_vec(),
            Key::Ctrl(letter) => vec![letter.to_ascii_lowercase() as u8 & 0x1f],
        }
    }
}

/// A terminal with a program in it, which ends when the terminal is dropped.
pub trait Terminal {
    /// The terminal's name, as a failure names it.
    fn name(&self) -> &'static str;
    fn type_text(&self, text: &str);
    fn press(&self, key: Key);
    /// Resizes the window, and returns once the program's terminal device has the size.
    fn resize(&self, width: u16, height: u16);
    /// The screen's rows, without the spaces at their ends.
    fn screen(&self) -> String;
    /// The scrollback's rows, above the screen, without the spaces at their ends.
    fn scrollback(&self) -> String;
    /// The scrollback and the screen, with the rows the terminal wrapped joined into their lines.
    fn history(&self) -> String;
    fn scrollback_rows(&self) -> usize;
    fn height(&self) -> usize;
    /// The cursor's row on the screen, from 0.
    fn cursor_row(&self) -> usize;
    /// How many bytes of the program's output the terminal has drawn, for a terminal that can tell,
    /// none for one that cannot, like tmux.
    fn drawn_bytes(&self) -> Option<usize> {
        None
    }
    /// The process id of the program the terminal runs.
    fn pid(&self) -> libc::pid_t;
    /// The signal that ended the program, once it ended, none while it runs or when it exited.
    fn end_signal(&self) -> Option<libc::c_int>;
    /// Closes the terminal, which hangs up on the program, as closing a window does.
    fn close(&mut self);

    /// Waits until `done`, and fails with the history once `what` takes longer than
    /// `STEP_LIMIT`.
    fn wait_until(&self, what: &str, done: &mut dyn FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < STEP_LIMIT,
                "in {}, {what} did not happen. The history:\n{}",
                self.name(),
                self.history()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Starts a terminal `width` columns wide and `height` rows high, running `program` with the
/// shell.
pub type Start = fn(u16, u16, &str) -> Box<dyn Terminal>;

/// How to start each terminal a test runs in.
pub fn terminals() -> Vec<Start> {
    vec![
        |width, height, program| {
            let alacritty = alacritty::Alacritty::engine;
            Box::new(Emulated::start(
                "Alacritty",
                alacritty,
                width,
                height,
                program,
            ))
        },
        #[cfg(feature = "wezterm")]
        |width, height, program| {
            let wezterm = wezterm::WezTerm::engine;
            Box::new(Emulated::start("WezTerm", wezterm, width, height, program))
        },
        #[cfg(feature = "kitty")]
        |width, height, program| {
            Box::new(Emulated::start(
                "kitty",
                kitty::engine,
                width,
                height,
                program,
            ))
        },
        #[cfg(feature = "ghostty")]
        |width, height, program| {
            Box::new(Emulated::start(
                "Ghostty",
                ghostty::engine,
                width,
                height,
                program,
            ))
        },
        #[cfg(feature = "tmux")]
        |width, height, program| Box::new(tmux::Tmux::start(width, height, program)),
    ]
}

/// How to start each terminal with the five properties that `tests/resize.rs` lists, which its
/// tests of the resize rules rely on. It fails without one, so a test that runs anyway, as with
/// `--include-ignored`, fails rather than passes having checked nothing.
pub fn terminals_with_the_resize_properties() -> Vec<Start> {
    let terminals: Vec<Start> = vec![
        #[cfg(feature = "tmux")]
        |width, height, program| Box::new(tmux::Tmux::start(width, height, program)),
    ];
    assert!(!terminals.is_empty(), "the test needs --features tmux");
    terminals
}

/// `path` quoted for the shell that the terminal runs the program with.
pub fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}
