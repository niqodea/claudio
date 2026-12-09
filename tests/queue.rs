//! Messages sent while Claude writes wait in Claude Code's queue, and come back into the box:
//! the newest with Ctrl+Q, and all of them with Ctrl+C.

mod common;

use std::fs;
use std::path::Path;

use claudio::contract;
use common::{Key, Start, Terminal, quote};

/// Ctrl+Q takes back the newest message above the box's text, with the cursor after it in insert
/// mode, so a second press puts the older one above it and typing goes on the older one.
#[test]
fn ctrl_q_pops_the_newest_queued_message_above_the_box() {
    for start in common::terminals() {
        let session = Session::start_with_two_queued(start);
        session.press(Key::Ctrl('q'));
        session.wait_for_box(&["second"], "1 queued · Ctrl+Q takes back");
        session.press(Key::Ctrl('q'));
        session.wait_for_box(&["first", "second"], " I");
        session.type_text("!");
        session.wait_for_box(&["first!", "second"], " I");
    }
}

/// Ctrl+C stops the turn and takes back every queued message, in order, with the cursor on the
/// first column in normal mode, where `x` deletes the first character, and as one change, which
/// one `u` takes out.
#[test]
fn ctrl_c_takes_every_queued_message_back_into_the_box() {
    for start in common::terminals() {
        let session = Session::start_with_two_queued(start);
        session.press(Key::Ctrl('c'));
        session.wait_for_box(&["first", "second"], " N");
        session.type_text("x");
        session.wait_for_box(&["irst", "second"], " N");
        session.type_text("uu");
        session.wait_for_box(&[], " N");
    }
}

/// A message sent while a command runs in the foreground moves the command to the background,
/// and shows once Claude reads it, after the command's call.
#[test]
fn a_message_moves_a_command_in_the_foreground_and_shows_once_read() {
    for start in common::terminals() {
        let session = Session::start(start);
        session.send(contract::MOVED_CALL_MESSAGE);
        session.terminal.wait_until("the command runs", &mut || {
            session.terminal.screen().contains("running Bash")
        });
        session.send("hi");
        session.terminal.wait_until(
            "the conversation shows the message after the call",
            &mut || {
                let screen = session.terminal.screen();
                let rows: Vec<&str> = screen.lines().map(str::trim_end).collect();
                let call = rows.iter().position(|row| row.contains("Run sleep 4"));
                let message = rows.iter().position(|row| *row == "hi");
                rows.iter().filter(|row| **row == "hi").count() == 1
                    && call
                        .zip(message)
                        .is_some_and(|(call, message)| call < message)
            },
        );
    }
}

/// Ctrl+L stops the turn too, at its second press, which takes every queued message back into
/// the box.
#[test]
fn ctrl_l_takes_every_queued_message_back_into_the_box() {
    for start in common::terminals() {
        let session = Session::start(start);
        // A context that holds nothing has nothing to clear, and the slow reply's call reports what
        // the context holds only once it ends
        session.send("hello");
        session.terminal.wait_until("Claude's turn ends", &mut || {
            let screen = session.terminal.screen();
            screen.contains("‹‹") && screen.contains("│ idle")
        });
        session.queue_two();
        session.press(Key::Ctrl('l'));
        session
            .terminal
            .wait_until("Ctrl+L names its loss", &mut || {
                session.terminal.screen().contains("clears the context")
            });
        session.press(Key::Ctrl('l'));
        session.wait_for_box(&["first", "second"], " N");
    }
}

/// The messages taken back reach Claude only as what Enter sends then: once, as one message,
/// which the conversation shows above the emptied box.
#[test]
fn messages_taken_back_reach_claude_only_once_sent_again() {
    for start in common::terminals() {
        let session = Session::start_with_two_queued(start);
        session.press(Key::Ctrl('c'));
        session.wait_for_box(&["first", "second"], " N");
        session.press(Key::Enter);
        session.wait_for_box(&[], "");
        session
            .terminal
            .wait_until("the conversation shows the message once", &mut || {
                let screen = session.terminal.screen();
                let rows: Vec<&str> = screen.lines().map(str::trim_end).collect();
                let count = |text| rows.iter().filter(|row| **row == text).count();
                let first = rows.iter().position(|row| *row == "first");
                count("first") == 1
                    && count("second") == 1
                    && first.is_some_and(|index| rows.get(index + 1) == Some(&"second"))
            });
    }
}

/// claudio, with the fake Claude Code, in a terminal of its own.
struct Session {
    terminal: Box<dyn Terminal>,
    _dir: tempfile::TempDir,
}

impl Session {
    /// A session where Claude writes a slow reply, while the messages `first` and `second` wait
    /// in the queue.
    fn start_with_two_queued(start: Start) -> Self {
        let session = Session::start(start);
        session.queue_two();
        session
    }

    /// Starts claudio, and waits until Claude Code tells the cache's state, before which a
    /// message waits for a second Enter.
    fn start(start: Start) -> Self {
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
            terminal: start(80, 24, &program),
            _dir: dir,
        };
        session
            .terminal
            .wait_until("Claude Code tells the cache's state", &mut || {
                session.terminal.screen().contains("›› T")
            });
        session
    }

    /// Has Claude write a slow reply, and sends the messages `first` and `second`, which wait in
    /// the queue meanwhile.
    fn queue_two(&self) {
        self.send("Reply slowly");
        self.terminal.wait_until("Claude writes", &mut || {
            self.terminal.screen().contains("│ writing")
        });
        self.send("first");
        self.send("second");
        self.terminal.wait_until("both messages wait", &mut || {
            self.terminal
                .screen()
                .contains("2 queued · Ctrl+Q takes back")
        });
    }

    fn type_text(&self, text: &str) {
        self.terminal.type_text(text);
    }

    fn press(&self, key: Key) {
        self.terminal.press(key);
    }

    fn send(&self, text: &str) {
        self.type_text(text);
        self.press(Key::Enter);
    }

    /// Waits until the box's last rows hold `lines` and the label row holds `label`.
    fn wait_for_box(&self, lines: &[&str], label: &str) {
        self.terminal
            .wait_until(&format!("the box shows {lines:?}"), &mut || {
                let screen = self.terminal.screen();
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
