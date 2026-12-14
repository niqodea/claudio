//! A tmux server of the test's own, with one session, `main`, whose pane runs the program. tmux
//! keeps the pane once the program ends, so tmux can report how the program ended.

use std::fs;
use std::os::fd::AsRawFd;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Key, Terminal};

/// Counts the servers of this test binary, which name them apart.
static SERVERS: AtomicUsize = AtomicUsize::new(0);

/// The oldest tmux the tests accept: the version they were checked in.
const TMUX_VERSION: &str = "3.8";

/// The major and minor numbers of a tmux version as `tmux -V` writes it after `tmux `, like
/// `3.8`, `3.7c` or `next-3.9`, the version of a build from tmux's master.
fn major_minor(version: &str) -> Option<(u32, u32)> {
    let version = version.strip_prefix("next-").unwrap_or(version);
    let (major, rest) = version.split_once('.')?;
    let minor: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// A tmux server of its own, since Cargo runs the tests in parallel. Dropping it kills the
/// server.
pub struct Tmux {
    server: String,
}

impl Tmux {
    pub fn start(width: u16, height: u16, program: &str) -> Self {
        let version = Command::new("tmux")
            .arg("-V")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());
        let Some(version) = version else {
            panic!(
                "the test runs claudio in tmux, which is not installed: ./install-test-deps installs it"
            );
        };
        let oldest = major_minor(TMUX_VERSION).expect("TMUX_VERSION is a tmux version");
        // A version it cannot read counts as too old
        let found = version.strip_prefix("tmux ").and_then(major_minor);
        assert!(
            found.is_some_and(|found| found >= oldest),
            "the test needs tmux {TMUX_VERSION} or later, not {version}: ./install-test-deps installs it"
        );
        let tmux = Tmux {
            server: format!(
                "claudio-test-{}-{}",
                std::process::id(),
                SERVERS.fetch_add(1, Ordering::Relaxed)
            ),
        };
        let (width, height) = (width.to_string(), height.to_string());
        tmux.run(&[
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            "main",
            "-x",
            &width,
            "-y",
            &height,
            program,
            ";",
            "set-option",
            "-t",
            "main",
            "window-size",
            "manual",
            ";",
            "set-option",
            "-g",
            "remain-on-exit",
            "on",
        ]);
        tmux
    }

    /// Runs the tmux command `arguments` on the server, and returns what it printed.
    fn run(&self, arguments: &[&str]) -> String {
        let output = self.output(arguments);
        assert!(
            output.status.success(),
            "tmux {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn output(&self, arguments: &[&str]) -> std::process::Output {
        Command::new("tmux")
            .args(["-L", &self.server])
            .args(arguments)
            .output()
            .expect("tmux runs")
    }

    /// The pane's format variable `variable`, like `pane_height`.
    fn pane(&self, variable: &str) -> String {
        let format = format!("#{{{variable}}}");
        let value = self.run(&["display-message", "-p", "-t", "main", &format]);
        value.trim().to_string()
    }

    fn number(&self, variable: &str) -> usize {
        self.pane(variable).parse().expect("a number")
    }
}

impl Terminal for Tmux {
    fn name(&self) -> &'static str {
        "tmux"
    }

    fn type_text(&self, text: &str) {
        self.run(&["send-keys", "-t", "main", "-l", text]);
    }

    fn press(&self, key: Key) {
        let name = match key {
            Key::Enter => "Enter".to_string(),
            Key::Escape => "Escape".to_string(),
            Key::Ctrl(letter) => format!("C-{}", letter.to_ascii_lowercase()),
        };
        self.run(&["send-keys", "-t", "main", &name]);
    }

    /// Resizes the window, and waits until the pane's terminal has the size, since tmux gives it
    /// the size after the command returns.
    fn resize(&self, width: u16, height: u16) {
        let (columns, rows) = (width.to_string(), height.to_string());
        self.run(&["resize-window", "-t", "main", "-x", &columns, "-y", &rows]);
        let device = self.pane("pane_tty");
        let pane_height = self.number("pane_height");
        self.wait_until("the terminal takes the new size", &mut || {
            device_size(&device) == (usize::from(width), pane_height)
        });
    }

    fn screen(&self) -> String {
        self.run(&["capture-pane", "-p", "-t", "main"])
    }

    fn scrollback(&self) -> String {
        self.run(&["capture-pane", "-p", "-S", "-", "-E", "-1", "-t", "main"])
    }

    /// Empty once the server is gone.
    fn history(&self) -> String {
        let output = self.output(&["capture-pane", "-p", "-J", "-S", "-", "-t", "main"]);
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn scrollback_rows(&self) -> usize {
        self.number("history_size")
    }

    fn height(&self) -> usize {
        self.number("pane_height")
    }

    fn cursor_row(&self) -> usize {
        self.number("cursor_y")
    }

    fn pid(&self) -> libc::pid_t {
        self.pane("pane_pid")
            .parse()
            .expect("tmux tells a process id")
    }

    /// tmux tells a signal by its name on a system that lists the names, like `int` on macOS, and
    /// by its number elsewhere, like `2` on Linux.
    /// Ref: <https://github.com/tmux/tmux/blob/3.5a/tmux.c#L285>, `sig2name`
    fn end_signal(&self) -> Option<libc::c_int> {
        if self.pane("pane_dead") != "1" {
            return None;
        }
        let signal = self.pane("pane_dead_signal");
        match signal.as_str() {
            "" => None,
            "hup" => Some(libc::SIGHUP),
            "int" => Some(libc::SIGINT),
            "term" => Some(libc::SIGTERM),
            number => Some(number.parse().expect("a signal's name or number")),
        }
    }

    /// Kills the server, which sends SIGHUP to what runs in it.
    fn close(&mut self) {
        let _ = self.output(&["kill-server"]);
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        self.close();
    }
}

/// The columns and rows of the terminal device at `path`.
fn device_size(path: &str) -> (usize, usize) {
    let device = fs::File::open(path).expect("the pane's terminal");
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the descriptor is open for the call, and `size` is a winsize it may write
    let result = unsafe { libc::ioctl(device.as_raw_fd(), libc::TIOCGWINSZ, &raw mut size) };
    assert_eq!(result, 0, "cannot read the terminal's size");
    (usize::from(size.ws_col), usize::from(size.ws_row))
}
