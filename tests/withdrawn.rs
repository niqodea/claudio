//! A request that Claude Code withdraws stays where the question view shows it, with what the
//! user wrote on it, until the user takes it away, and Enter on it waits for a second press
//! before it opens the review of the message it drafts.

mod common;

use std::path::Path;

use common::{Tmux, quote};

/// The seconds after `ask all` asks until the fake withdraws its first request, the batch of
/// questions that the view opens on.
const WITHDRAW_AFTER: &str = "3";

#[test]
fn a_withdrawn_request_keeps_its_place_and_enter_puts_its_answers_in_the_box() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let program = format!(
        "exec env FAKE_WITHDRAW={WITHDRAW_AFTER} TMPDIR={} XDG_CONFIG_HOME={} CLAUDE_CONFIG_DIR={} \
         CLAUDIO_CLAUDE={} {}",
        quote(dir.path()),
        quote(dir.path()),
        quote(dir.path()),
        quote(Path::new(env!("CARGO_BIN_EXE_fake-claude"))),
        quote(Path::new(env!("CARGO_BIN_EXE_claudio"))),
    );
    let tmux = Tmux::start(100, 28, &program);
    let press = |keys: &[&str]| {
        let mut arguments = vec!["send-keys", "-t", "main"];
        arguments.extend(keys);
        tmux.run(&arguments);
    };
    // Before Claude Code tells the cache's state, a message waits for a second Enter
    tmux.wait_until("the cache's state", || tmux.screen().contains("›› T"));
    press(&["-l", "ask all"]);
    tmux.wait_until("the message in the box", || {
        tmux.screen().contains("ask all")
    });
    press(&["Enter"]);
    tmux.wait_until("the requests", || tmux.screen().contains("Ctrl+Y opens"));
    press(&["C-y"]);
    tmux.wait_until("the first request", || tmux.screen().contains("1/7"));
    // The cursor goes down to the user's own answer, and Enter opens it to write
    press(&["Down", "Down", "Down", "Enter"]);
    press(&["-l", "kept words"]);
    tmux.wait_until("the withdrawal, in place", || {
        let screen = tmux.screen();
        screen.contains("Question · withdrawn")
            && screen.contains("1/7")
            && screen.contains("kept words")
    });
    // An Enter meant for the question, just as the request goes, changes nothing yet
    press(&["Enter"]);
    tmux.wait_until("the second press, asked for", || {
        tmux.screen()
            .contains("Enter again drafts a message from your answers")
    });
    assert!(tmux.screen().contains("Which greeting function style"));
    press(&["Enter"]);
    tmux.wait_until("the review of the answers", || {
        let screen = tmux.screen();
        screen.contains("Draft a message from these?") && screen.contains("Code style: kept words")
    });
    press(&["Enter"]);
    press(&["C-y"]);
    tmux.wait_until("the answers in the box", || {
        tmux.screen().contains("Code style › kept words")
    });
}
