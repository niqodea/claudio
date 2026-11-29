//! A tmux server for a test to run claudio in, which the test drives and reads. It exists only
//! with the `tmux` feature, so a test file that uses it fails to build until `Cargo.toml` gives
//! it `required-features = ["tmux"]`, as the README's Tests section asks.
#![cfg(feature = "tmux")]

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Counts the servers of this test binary, which name them apart.
static SERVERS: AtomicUsize = AtomicUsize::new(0);

/// How long a step may take before the test gives up on it, far above what any step takes.
const STEP_LIMIT: Duration = Duration::from_secs(10);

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

/// A tmux server of its own, since Cargo runs the tests in parallel, with one session, `main`.
/// Dropping it kills the server.
pub struct Tmux {
    server: String,
}

impl Tmux {
    /// Starts the server, with `main` `width` columns wide and `height` rows high, running
    /// `program` with the shell.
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
        ]);
        tmux
    }

    /// Runs the tmux command `arguments` on the server, and returns what it printed.
    pub fn run(&self, arguments: &[&str]) -> String {
        let output = self.output(arguments);
        assert!(
            output.status.success(),
            "tmux {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[allow(dead_code, reason = "not every test reads the screen")]
    pub fn screen(&self) -> String {
        self.run(&["capture-pane", "-p", "-t", "main"])
    }

    /// The whole history, with the rows the terminal wrapped joined into their lines, and empty
    /// once the server is gone.
    pub fn history(&self) -> String {
        let output = self.output(&["capture-pane", "-p", "-J", "-S", "-", "-t", "main"]);
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Waits until `done`, and fails with the history once `what` takes longer than
    /// `STEP_LIMIT`.
    pub fn wait_until(&self, what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < STEP_LIMIT,
                "{what} did not happen. The history:\n{}",
                self.history()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn output(&self, arguments: &[&str]) -> std::process::Output {
        Command::new("tmux")
            .args(["-L", &self.server])
            .args(arguments)
            .output()
            .expect("tmux runs")
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = self.output(&["kill-server"]);
    }
}

/// `path` quoted for the shell that tmux runs the program with.
pub fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}
