//! What claudio leaves behind when a signal asks it to end: nothing of its own, nor Claude Code,
//! and it still ends by that signal.

mod common;

use std::fs;
use std::path::Path;

use claudio::contract;
use common::{Tmux, quote};

#[test]
fn kill_ends_claudio_by_its_signal_and_claude_code_with_its_tasks() {
    for (name, number) in [("INT", libc::SIGINT), ("TERM", libc::SIGTERM)] {
        let session = Session::start();
        let claude_code = session.start_task();
        let pid = session.tmux.run(&["display-message", "-p", "#{pane_pid}"]);
        let pid: libc::pid_t = pid.trim().parse().expect("tmux tells a process id");
        // SAFETY: kill only sends a signal, to claudio, which runs until the signal ends it
        assert_eq!(unsafe { libc::kill(pid, number) }, 0, "SIG{name} is sent");
        let ended_by = end_signal(&session.tmux, "main");
        assert_eq!(ended_by, shell_end_signal(&session.tmux, name), "SIG{name}");
        assert_eq!(session.files(), Vec::<String>::new(), "SIG{name}");
        session.wait_for_end(claude_code);
    }
}

/// The signal that ended the program of the window `window`, once it ended, as tmux tells it.
fn end_signal(tmux: &Tmux, window: &str) -> String {
    let field = |name| tmux.run(&["display-message", "-p", "-t", window, name]);
    tmux.wait_until("the program ends", || field("#{pane_dead}").trim() == "1");
    field("#{pane_dead_signal}").trim().to_string()
}

/// How tmux tells the end of a shell that the signal `name`, like `INT`, killed, which claudio's
/// end compares with: tmux tells a signal by its name on a system that lists the names, like
/// `int` on macOS, and by its number elsewhere, like `2` on Linux.
/// Ref: <https://github.com/tmux/tmux/blob/3.5a/tmux.c#L285>, `sig2name`
fn shell_end_signal(tmux: &Tmux, name: &str) -> String {
    let kill = format!("kill -{name} $$");
    tmux.run(&["new-window", "-d", "-n", "shell", "sh", "-c", &kill]);
    end_signal(tmux, "shell")
}

#[test]
fn closing_the_terminal_ends_claudio_and_claude_code_with_its_tasks() {
    let session = Session::start();
    let claude_code = session.start_task();
    // The terminal closes with its tmux server, which sends SIGHUP to what runs in it
    session.tmux.run(&["kill-server"]);
    session
        .tmux
        .wait_until("claudio removes its file", || session.files().is_empty());
    session.wait_for_end(claude_code);
}

/// claudio, with the fake Claude Code, in a tmux server of its own, and with a temporary
/// directory of its own, where it keeps the file of the full view.
struct Session {
    tmux: Tmux,
    dir: tempfile::TempDir,
}

impl Session {
    /// Starts claudio, and waits until its file is there.
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let config = dir.path().join("config");
        fs::create_dir(&config).expect("the config directory");
        // cd makes the temporary directory Claude Code's working directory, where the task writes
        // its process id, and exec makes claudio the pane's process, which tmux tells the id and
        // the end of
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
            tmux: Tmux::start(80, 24, &program),
            dir,
        };
        // A pane stays once its program ends, so tmux can tell how it ended
        session
            .tmux
            .run(&["set-option", "-g", "remain-on-exit", "on"]);
        (session.tmux).wait_until("claudio creates its file", || !session.files().is_empty());
        session
    }

    /// Has Claude Code start a background task that runs until something ends it, and returns
    /// the task's process id, which in the fake is Claude Code's own.
    fn start_task(&self) -> libc::pid_t {
        (self.tmux).run(&["send-keys", "-l", contract::PID_TASK_MESSAGE]);
        self.tmux.run(&["send-keys", "Enter"]);
        let pid_file = self.dir.path().join(contract::PID_FILE);
        let mut claude_code = 0;
        self.tmux.wait_until("Claude Code runs the task", || {
            let pid = fs::read_to_string(&pid_file).unwrap_or_default();
            claude_code = pid.trim().parse().unwrap_or(0);
            claude_code != 0
        });
        claude_code
    }

    /// Waits until the process `pid` ends.
    fn wait_for_end(&self, pid: libc::pid_t) {
        // SAFETY: kill with signal 0 only checks that the process is there
        (self.tmux).wait_until("Claude Code ends", || unsafe { libc::kill(pid, 0) == -1 });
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
