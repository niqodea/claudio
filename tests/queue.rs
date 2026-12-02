//! Messages sent while Claude writes wait in Claude Code's queue, and come back into the box:
//! the newest with Ctrl+Q, and all of them with Ctrl+C.

mod common;

use std::fs;
use std::path::Path;

use common::{Tmux, quote};

/// Ctrl+Q takes back the newest message above the box's text, with the cursor after it in insert
/// mode, so a second press puts the older one above it and typing goes on the older one.
#[test]
fn ctrl_q_pops_the_newest_queued_message_above_the_box() {
    let session = Session::start_with_two_queued();
    session.press("C-q");
    session.wait_for_box(&["second"], "1 queued · Ctrl+Q pops");
    session.press("C-q");
    session.wait_for_box(&["first", "second"], " I");
    session.type_text("!");
    session.wait_for_box(&["first!", "second"], " I");
}

/// Ctrl+C stops the turn and takes back every queued message, in order, with the cursor on the
/// first column in normal mode, where `x` deletes the first character.
#[test]
fn ctrl_c_takes_every_queued_message_back_into_the_box() {
    let session = Session::start_with_two_queued();
    session.press("C-c");
    session.wait_for_box(&["first", "second"], " N");
    session.type_text("x");
    session.wait_for_box(&["irst", "second"], " N");
}

/// claudio, with the fake Claude Code, in a tmux server of its own.
struct Session {
    tmux: Tmux,
    _dir: tempfile::TempDir,
}

impl Session {
    /// A session where Claude writes a slow reply, while the messages `first` and `second` wait
    /// in the queue.
    fn start_with_two_queued() -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).expect("the config directory");
        let program = format!(
            "exec env TMPDIR={} XDG_CONFIG_HOME={} CLAUDIO_CLAUDE={} {}",
            quote(dir.path()),
            quote(&config_dir),
            quote(Path::new(env!("CARGO_BIN_EXE_fake-claude"))),
            quote(Path::new(env!("CARGO_BIN_EXE_claudio"))),
        );
        let session = Session {
            tmux: Tmux::start(80, 24, &program),
            _dir: dir,
        };
        // Until Claude Code tells the cache's state, a message waits for a second Enter
        session
            .tmux
            .wait_until("Claude Code tells the cache's state", || {
                session.tmux.screen().contains("›› T")
            });
        session.send("Reply slowly");
        session.tmux.wait_until("Claude writes", || {
            session.tmux.screen().contains("│ writing")
        });
        session.send("first");
        session.send("second");
        session.tmux.wait_until("both messages wait", || {
            session.tmux.screen().contains("2 queued · Ctrl+Q pops")
        });
        session
    }

    fn type_text(&self, text: &str) {
        self.tmux.run(&["send-keys", "-t", "main", "-l", text]);
    }

    fn press(&self, key: &str) {
        self.tmux.run(&["send-keys", "-t", "main", key]);
    }

    fn send(&self, text: &str) {
        self.type_text(text);
        self.press("Enter");
    }

    /// Waits until the box's last rows hold `lines` and the label row holds `label`.
    fn wait_for_box(&self, lines: &[&str], label: &str) {
        self.tmux
            .wait_until(&format!("the box shows {lines:?}"), || {
                let screen = self.tmux.screen();
                let rows: Vec<&str> = screen.lines().map(str::trim_end).collect();
                let Some(label_row) = rows.iter().rposition(|row| row.contains('│')) else {
                    return false;
                };
                let text: Vec<&str> = (rows[label_row + 1..].iter())
                    .copied()
                    .filter(|row| !row.is_empty() && *row != "~")
                    .collect();
                rows[label_row].contains(label) && text == lines
            });
    }
}
