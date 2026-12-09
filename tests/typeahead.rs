//! What the user types before claudio reads the terminal reaches the input box, as POSIX keeps it
//! in the terminal's input queue until a program reads it, even while claudio asks the terminal
//! questions as it starts.

mod common;

use std::fs;
use std::path::Path;

use common::{Start, Terminal, quote};

/// How long the pane waits before it starts claudio, so the keys typed meanwhile wait in the
/// terminal's input queue.
const START_DELAY: &str = "1";

/// What the pane writes once the terminal's echo is off.
const ECHO_OFF: &str = "echo off";

/// With `ask-spaces`, claudio reads the terminal's answers itself as it starts, and with `edge`,
/// only termina reads the terminal.
#[test]
fn keys_typed_before_claudio_starts_reach_the_box() {
    for start in common::terminals() {
        for prose_wrap in ["edge", "ask-spaces"] {
            let session = Session::start(start, &format!("prose_wrap = \"{prose_wrap}\"\n"));
            let terminal = &session.terminal;
            terminal.wait_until("the terminal's echo is off", &mut || {
                terminal.screen().contains(ECHO_OFF)
            });
            terminal.type_text("typed ahead");
            terminal.wait_until(
                &format!("with {prose_wrap}, the keys show in the box"),
                &mut || terminal.screen().contains("typed ahead"),
            );
        }
    }
}

/// claudio, with the fake Claude Code and `config`, in a terminal of its own, started after
/// `START_DELAY` seconds with the terminal's echo off, so only claudio shows what is typed.
struct Session {
    terminal: Box<dyn Terminal>,
    _dir: tempfile::TempDir,
}

impl Session {
    fn start(start: Start, config: &str) -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let config_dir = dir.path().join("config");
        fs::create_dir_all(config_dir.join("claudio")).expect("the config directory");
        fs::write(config_dir.join("claudio/config.toml"), config).expect("the config file");
        let program = format!(
            "stty -echo; echo {ECHO_OFF:?}; sleep {START_DELAY}; exec env TMPDIR={} XDG_CONFIG_HOME={} \
             CLAUDE_CONFIG_DIR={} CLAUDIO_CLAUDE={} {}",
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
