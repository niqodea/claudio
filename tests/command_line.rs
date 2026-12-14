//! The command line stays open, with what the user wrote on it, while the session goes on around
//! it, until the user runs the command or leaves it.

mod common;

use std::fs;
use std::path::Path;

use common::{Key, Start, Terminal, quote};

/// The end of a `:&` command wakes the main thread, as anything Claude Code reports does, like
/// Claude going idle, which once closed the command line under the user's keys.
#[test]
fn the_command_line_stays_open_while_the_session_goes_on() {
    for start in common::terminals() {
        let session = Session::start(start);
        let terminal = &session.terminal;
        terminal.wait_until("the label row shows", &mut || {
            terminal.screen().contains("idle")
        });
        to_normal_mode(terminal.as_ref());
        terminal.type_text(":&sleep 1");
        terminal.press(Key::Enter);
        terminal.wait_until("the command starts", &mut || {
            terminal.screen().contains(":&sleep 1")
        });
        terminal.type_text(":model");
        terminal.wait_until("the command line opens", &mut || {
            terminal.screen().contains("command: model")
        });
        terminal.wait_until("the command ends", &mut || {
            terminal.screen().contains("✓ :&sleep 1")
        });
        assert!(
            terminal.screen().contains("command: model"),
            "in {}, the command line closed as the command ended:\n{}",
            terminal.name(),
            terminal.history()
        );
    }
}

/// A key that waits for its second press goes on waiting as the session goes on.
#[test]
fn a_key_that_waits_for_its_second_press_goes_on_waiting_while_the_session_goes_on() {
    for start in common::terminals() {
        let session = Session::start(start);
        let terminal = &session.terminal;
        terminal.wait_until("the label row shows", &mut || {
            terminal.screen().contains("idle")
        });
        to_normal_mode(terminal.as_ref());
        terminal.type_text(":&sleep 9");
        terminal.press(Key::Enter);
        terminal.type_text(":&sleep 1");
        terminal.press(Key::Enter);
        terminal.press(Key::Ctrl('k'));
        terminal.wait_until("Ctrl+K waits for its second press", &mut || {
            terminal.screen().contains("Ctrl+K again")
        });
        terminal.wait_until("the command ends", &mut || {
            terminal.screen().contains("✓ :&sleep 1")
        });
        assert!(
            terminal.screen().contains("Ctrl+K again"),
            "in {}, Ctrl+K stopped waiting as the command ended:\n{}",
            terminal.name(),
            terminal.history()
        );
    }
}

/// Presses Esc and waits for the box's normal mode, which the label row ends with, so the next
/// key never reads as Alt with it.
fn to_normal_mode(terminal: &dyn Terminal) {
    terminal.press(Key::Escape);
    terminal.wait_until("normal mode", &mut || {
        terminal
            .screen()
            .lines()
            .any(|line| line.starts_with("››") && line.ends_with(" N"))
    });
}

/// claudio, with the fake Claude Code, in a terminal of its own.
struct Session {
    terminal: Box<dyn Terminal>,
    _dir: tempfile::TempDir,
}

impl Session {
    fn start(start: Start) -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let config_dir = dir.path().join("config");
        fs::create_dir_all(config_dir.join("claudio")).expect("the config directory");
        let program = format!(
            "exec env TMPDIR={} XDG_CONFIG_HOME={} CLAUDE_CONFIG_DIR={} CLAUDIO_CLAUDE={} {}",
            quote(dir.path()),
            quote(&config_dir),
            quote(&config_dir),
            quote(Path::new(env!("CARGO_BIN_EXE_fake-claude"))),
            quote(Path::new(env!("CARGO_BIN_EXE_claudio"))),
        );
        Session {
            terminal: start(80, 24, &program),
            _dir: dir,
        }
    }
}
