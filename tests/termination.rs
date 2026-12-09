//! What claudio leaves behind when a signal asks it to end: nothing of its own, nor Claude Code,
//! and it still ends by that signal.

mod common;

use std::fs;
use std::path::Path;

use claudio::contract;
use common::{Key, Start, Terminal, quote};

#[test]
fn kill_ends_claudio_by_its_signal_and_claude_code_with_its_tasks() {
    for start in common::terminals() {
        for (name, number) in [("INT", libc::SIGINT), ("TERM", libc::SIGTERM)] {
            let session = Session::start(start);
            let claude_code = session.start_task();
            let pid = session.terminal.pid();
            // SAFETY: kill only sends a signal, to claudio, which runs until the signal ends it
            assert_eq!(unsafe { libc::kill(pid, number) }, 0, "SIG{name} is sent");
            let mut ended_by = None;
            session.terminal.wait_until("the program ends", &mut || {
                ended_by = session.terminal.end_signal();
                ended_by.is_some()
            });
            assert_eq!(ended_by, Some(number), "SIG{name}");
            assert_eq!(session.files(), Vec::<String>::new(), "SIG{name}");
            session.wait_for_end(claude_code);
        }
    }
}

#[test]
fn closing_the_terminal_ends_claudio_and_claude_code_with_its_tasks() {
    for start in common::terminals() {
        let mut session = Session::start(start);
        let claude_code = session.start_task();
        session.terminal.close();
        session
            .terminal
            .wait_until("claudio removes its file", &mut || {
                session.files().is_empty()
            });
        session.wait_for_end(claude_code);
    }
}

/// claudio, with the fake Claude Code, in a terminal of its own, and with a temporary
/// directory of its own, where it keeps the file of the full view.
struct Session {
    terminal: Box<dyn Terminal>,
    dir: tempfile::TempDir,
}

impl Session {
    /// Starts claudio, and waits until its file is there.
    fn start(start: Start) -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let config = dir.path().join("config");
        fs::create_dir(&config).expect("the config directory");
        // cd makes the temporary directory Claude Code's working directory, where the task writes
        // its process id, and exec makes claudio the terminal's process, whose id and end the
        // terminal tells
        let program = format!(
            "cd {} && exec env TMPDIR={} XDG_CONFIG_HOME={} CLAUDE_CONFIG_DIR={} CLAUDIO_CLAUDE={} {}",
            quote(dir.path()),
            quote(dir.path()),
            quote(&config),
            quote(&config),
            quote(Path::new(env!("CARGO_BIN_EXE_fake-claude"))),
            quote(Path::new(env!("CARGO_BIN_EXE_claudio"))),
        );
        let session = Session {
            terminal: start(80, 24, &program),
            dir,
        };
        (session.terminal).wait_until("claudio creates its file", &mut || {
            !session.files().is_empty()
        });
        session
    }

    /// Has Claude Code start a background task that runs until something ends it, and returns
    /// the task's process id, which in the fake is Claude Code's own.
    fn start_task(&self) -> libc::pid_t {
        self.terminal.type_text(contract::PID_TASK_MESSAGE);
        self.terminal.press(Key::Enter);
        let pid_file = self.dir.path().join(contract::PID_FILE);
        let mut claude_code = 0;
        self.terminal
            .wait_until("Claude Code runs the task", &mut || {
                let pid = fs::read_to_string(&pid_file).unwrap_or_default();
                claude_code = pid.trim().parse().unwrap_or(0);
                claude_code != 0
            });
        claude_code
    }

    /// Waits until the process `pid` ends.
    fn wait_for_end(&self, pid: libc::pid_t) {
        // SAFETY: kill with signal 0 only checks that the process is there
        (self.terminal).wait_until("Claude Code ends", &mut || unsafe {
            libc::kill(pid, 0) == -1
        });
    }

    /// The names of claudio's files in its temporary directory.
    fn files(&self) -> Vec<String> {
        (fs::read_dir(self.dir.path()).expect("the temporary directory"))
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.starts_with("claudio-"))
            .collect()
    }
}
