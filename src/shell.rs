//! Shell commands the user runs with `:!`, which claudio runs itself and hands to Claude as
//! Claude Code's `!` does, as docs/design.md's "What you send" tells: `claude -p` runs a shell
//! command into the conversation only for Anthropic's cloud sessions. The command runs beside the
//! session, which goes on, and the conversation shows how it ended, and the full view what it
//! wrote.

use std::env;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{self, ExitStatus};
use std::thread;

/// What Claude Code writes before a `!` that Claude does not reply to, so Claude takes the
/// command as context rather than as a request.
///
/// Seen in Claude Code's transcript of a `!` in its own terminal
const CAVEAT: &str = "<local-command-caveat>The command below was run directly in Claude Code, not sent to you as a request, and its output goes straight to the user. It's recorded here as context for later messages.</local-command-caveat>";

/// What Claude Code writes for a command that succeeded with no output.
///
/// Seen in Claude Code's transcript of a `!` in its own terminal
const NO_OUTPUT: &str = "(Bash completed with no output)";

/// The most characters of output Claude gets, as the Bash tool's result holds at most 30,000
/// before Claude Code saves the rest to a file.
const MAX_OUTPUT_CHARS: usize = 30_000;

/// A command that ran, with what it wrote to its output and error output together, in the
/// order it wrote them, as Claude Code's Bash tool reads them.
pub struct Run {
    pub output: String,
    pub status: ExitStatus,
}

impl Run {
    /// A command that could not start, with `error` as its output, and the exit code a shell
    /// gives a command it cannot run.
    #[must_use]
    pub fn failed(error: &io::Error) -> Self {
        Run {
            output: format!("cannot run the shell: {error}"),
            status: ExitStatus::from_raw(127 << 8),
        }
    }
}

/// A shell command that runs, which `stop` stops.
pub struct Running {
    /// The id of the command's process, and of the process group it leads.
    process: u32,
}

impl Running {
    /// Stops the command with SIGINT, as Ctrl+C does in a terminal, sent to its process group,
    /// so the programs the shell started stop with it.
    pub fn stop(&self) {
        if let Ok(group) = libc::pid_t::try_from(self.process) {
            // SAFETY: killpg only sends a signal. The group is the command's own, which outlives
            // its leader until the thread that waits for it has waited
            unsafe { libc::killpg(group, libc::SIGINT) };
        }
    }
}

/// Starts `command` with `shell`, which reads only the files it reads for every script, like
/// zsh's `.zshenv`, so the aliases of the user's interactive shell are not there, where Claude
/// Code's `!` gets them from its snapshot of that shell. The command runs in the session's
/// directory, in a process group of its own, with no input, so a command that reads input reads
/// end-of-file at once instead of waiting forever, as Claude Code's `!` runs it. What it writes
/// to its output and error output, together and in order, goes to `ended` with how it ended.
///
/// # Errors
///
/// Fails when the command cannot start.
pub fn start(
    shell: &OsStr,
    command: &str,
    ended: impl FnOnce(Run) + Send + 'static,
) -> io::Result<Running> {
    let (mut reader, writer) = io::pipe()?;
    let mut child = process::Command::new(shell)
        .args(["-c", command])
        .stdin(process::Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .process_group(0)
        .spawn()?;
    let process = child.id();
    thread::spawn(move || {
        let mut output = Vec::new();
        // The output ends once every process that holds its pipe ended, which a process the
        // command left running can delay
        let _ = reader.read_to_end(&mut output);
        let status = child.wait();
        if let Ok(status) = status {
            ended(Run {
                output: String::from_utf8_lossy(&output).into_owned(),
                status,
            });
        }
    });
    Ok(Running { process })
}

/// The user's shell, or `sh` when `SHELL` names none.
#[must_use]
pub fn user_shell() -> OsString {
    env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// What Claude Code's `!` appends before it runs `command`: the caveat when Claude does not
/// reply, then the command.
///
/// Seen in Claude Code's transcript of a `!` in its own terminal, with `respondToBashCommands`
/// on and off
#[must_use]
pub fn input_messages(command: &str, replies: bool) -> Vec<String> {
    let caveat = (!replies).then(|| CAVEAT.to_string());
    (caveat.into_iter())
        .chain([format!("<bash-input>{command}</bash-input>")])
        .collect()
}

/// What Claude Code's `!` appends once the command ran: what it wrote goes under
/// `bash-stdout` when it succeeded, with its last line breaks trimmed, and under `bash-stderr`
/// when it failed, as written. Claude Code writes no exit code, and escapes `&`, `<` and `>` in
/// the output, but not in the command.
///
/// Seen in Claude Code's transcript of a `!` in its own terminal
#[must_use]
pub fn result_message(run: &Run) -> String {
    let output = escape(&limit(&run.output));
    if run.status.success() {
        let output = output.trim_end_matches('\n');
        let output = if output.is_empty() { NO_OUTPUT } else { output };
        format!("<bash-stdout>{output}</bash-stdout><bash-stderr></bash-stderr>")
    } else {
        format!("<bash-stdout></bash-stdout><bash-stderr>{output}</bash-stderr>")
    }
}

/// `output`, cut to its first `MAX_OUTPUT_CHARS` characters, with a line that says how many
/// were cut.
fn limit(output: &str) -> String {
    match output.char_indices().nth(MAX_OUTPUT_CHARS) {
        Some((end, _)) => {
            let cut = output[end..].chars().count();
            format!("{}\n… {cut} more characters cut", &output[..end])
        }
        None => output.to_string(),
    }
}

/// `text` with `&`, `<` and `>` escaped as in HTML, so the output cannot close its tag.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_with(output: &str, code: i32) -> Run {
        Run {
            output: output.to_string(),
            status: ExitStatus::from_raw(code << 8),
        }
    }

    /// The messages of the commands run in Claude Code's terminal, as its transcript holds
    /// them.
    #[test]
    fn the_messages_are_those_of_claude_codes_own_bang() {
        assert_eq!(
            input_messages(r#"printf "a<b>&c" >&2"#, false),
            [CAVEAT, r#"<bash-input>printf "a<b>&c" >&2</bash-input>"#]
        );
        let failed = run_with(
            "a<b>&c \x1b[31mred\x1b[0m </bash-stdout> é\ne1\ntrail\n\n\n",
            3,
        );
        assert_eq!(
            result_message(&failed),
            "<bash-stdout></bash-stdout><bash-stderr>a&lt;b&gt;&amp;c \x1b[31mred\x1b[0m &lt;/bash-stdout&gt; é\ne1\ntrail\n\n\n</bash-stderr>"
        );
        assert_eq!(
            result_message(&run_with("out\nerr\n", 0)),
            "<bash-stdout>out\nerr</bash-stdout><bash-stderr></bash-stderr>"
        );
        assert_eq!(
            result_message(&run_with("", 0)),
            "<bash-stdout>(Bash completed with no output)</bash-stdout><bash-stderr></bash-stderr>"
        );
    }

    #[test]
    fn a_command_claude_replies_to_has_no_caveat() {
        assert_eq!(
            input_messages("true", true),
            ["<bash-input>true</bash-input>"]
        );
    }

    #[test]
    fn a_long_output_is_cut_and_says_how_much() {
        let output = "é".repeat(MAX_OUTPUT_CHARS + 5);
        let limited = limit(&output);
        assert!(limited.starts_with(&"é".repeat(MAX_OUTPUT_CHARS)));
        assert!(limited.ends_with("\n… 5 more characters cut"));
    }

    #[test]
    fn the_output_is_what_the_command_wrote_to_both_outputs_in_order() {
        let (sender, receiver) = std::sync::mpsc::channel();
        start(
            "/bin/sh".as_ref(),
            "echo out; echo err >&2; exit 4",
            move |run| {
                let _ = sender.send(run);
            },
        )
        .unwrap();
        let run = receiver.recv().unwrap();
        assert_eq!(run.output, "out\nerr\n");
        assert_eq!(run.status.code(), Some(4));
    }

    #[test]
    fn a_command_that_asks_for_input_gets_its_end() {
        let (sender, receiver) = std::sync::mpsc::channel();
        start("/bin/sh".as_ref(), "read x; echo got $?", move |run| {
            let _ = sender.send(run);
        })
        .unwrap();
        assert_eq!(receiver.recv().unwrap().output, "got 1\n");
    }

    #[test]
    fn a_stop_ends_the_command_and_what_it_started() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let running = start("/bin/sh".as_ref(), "sleep 30 | cat", move |run| {
            let _ = sender.send(run);
        })
        .unwrap();
        running.stop();
        let run = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(!run.status.success());
    }
}
