//! Shell commands the user runs with `:!`, as vim's `:!` runs them, and as Claude Code's `!`
//! hands them to Claude. claudio runs the command itself, since `claude -p` runs a shell
//! command into the conversation only for Anthropic's cloud sessions, and hands Claude Code
//! the messages that its own `!` writes, appended with `shouldQuery`, as the SDK's types say
//! Claude Code Desktop does for its own bash mode.
//!
//! Ref: <https://vimhelp.org/various.txt.html#%3A%21cmd>, vim's `:!`, which runs the command
//! with the terminal and waits for a key before the editor comes back
//! Ref: <https://unpkg.com/@anthropic-ai/claude-agent-sdk@0.3.326/sdk.d.ts>, whose
//! `shouldQuery` appends "without triggering an assistant turn", and whose `resumeSessionAt`
//! names "`shouldQuery: false` transcript appends (e.g. CCD bash mode)"

use std::env;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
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

/// Runs `command` with `shell`, which reads only the files it reads for every script, like
/// zsh's `.zshenv`, so the aliases of the user's interactive shell are not there, where
/// Claude Code's `!` gets them from its snapshot of that shell. An interactive shell would read
/// them, but bash then warns that it has no job control, since its output is no terminal. The
/// command gets the terminal as its input, so it can ask for input, and Ctrl+C stops it. What
/// it writes shows on the terminal as it comes, and comes back in the run. `run` runs the command, and fails the
/// outer result when the terminal fails, and the inner one when the command cannot start.
///
/// # Errors
///
/// Fails when the pipe for the output cannot be made.
pub fn run(
    shell: &OsStr,
    command: &str,
    run: impl FnOnce(&mut process::Command) -> Result<io::Result<ExitStatus>, String>,
) -> Result<io::Result<Run>, String> {
    let (mut reader, writer) =
        io::pipe().map_err(|error| format!("cannot read the command's output: {error}"))?;
    let error_writer = (writer.try_clone())
        .map_err(|error| format!("cannot read the command's output: {error}"))?;
    let mut shell = process::Command::new(shell);
    shell
        .args(["-c", command])
        .stdout(writer)
        .stderr(error_writer);
    let tee = thread::spawn(move || {
        let mut output = Vec::new();
        let mut buffer = [0; 8192];
        let mut terminal = io::stdout();
        while let Ok(count @ 1..) = reader.read(&mut buffer) {
            let _ = terminal.write_all(&buffer[..count]);
            let _ = terminal.flush();
            output.extend_from_slice(&buffer[..count]);
        }
        output
    });
    let status = run(&mut shell);
    // The output ends once no one holds its pipe, so the command's copy goes here, and a
    // process the command left running keeps it open until that process ends too
    drop(shell);
    let output = tee.join().unwrap_or_default();
    Ok(status?.map(|status| Run {
        output: String::from_utf8_lossy(&output).into_owned(),
        status,
    }))
}

/// The user's shell, or `sh` when `SHELL` names none.
#[must_use]
pub fn user_shell() -> OsString {
    env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// The messages that Claude Code's `!` appends for `command` and its `run`, in order, which
/// open with the caveat when Claude does not reply. What the command wrote goes under
/// `bash-stdout` when it succeeded, with its last line breaks trimmed, and under `bash-stderr`
/// when it failed, as written. Claude Code writes no exit code, and escapes `&`, `<` and `>`
/// in the output, but not in the command.
///
/// Seen in Claude Code's transcript of a `!` in its own terminal, with
/// `respondToBashCommands` on and off
#[must_use]
pub fn messages(command: &str, run: &Run, replies: bool) -> Vec<String> {
    let caveat = (!replies).then(|| CAVEAT.to_string());
    let output = escape(&limit(&run.output));
    let result = if run.status.success() {
        let output = output.trim_end_matches('\n');
        let output = if output.is_empty() { NO_OUTPUT } else { output };
        format!("<bash-stdout>{output}</bash-stdout><bash-stderr></bash-stderr>")
    } else {
        format!("<bash-stdout></bash-stdout><bash-stderr>{output}</bash-stderr>")
    };
    (caveat.into_iter())
        .chain([format!("<bash-input>{command}</bash-input>"), result])
        .collect()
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
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    fn run_with(output: &str, code: i32) -> Run {
        Run {
            output: output.to_string(),
            status: ExitStatus::from_raw(code << 8),
        }
    }

    /// The messages of the commands run in Claude Code's terminal, as its transcript
    /// holds them.
    #[test]
    fn the_messages_are_those_of_claude_codes_own_bang() {
        let failed = run_with(
            "a<b>&c \x1b[31mred\x1b[0m </bash-stdout> é\ne1\ntrail\n\n\n",
            3,
        );
        assert_eq!(
            messages(r#"printf "a<b>&c" >&2"#, &failed, false),
            [
                CAVEAT,
                r#"<bash-input>printf "a<b>&c" >&2</bash-input>"#,
                "<bash-stdout></bash-stdout><bash-stderr>a&lt;b&gt;&amp;c \x1b[31mred\x1b[0m &lt;/bash-stdout&gt; é\ne1\ntrail\n\n\n</bash-stderr>",
            ]
        );
        assert_eq!(
            messages("echo out; echo err >&2", &run_with("out\nerr\n", 0), false)[2],
            "<bash-stdout>out\nerr</bash-stdout><bash-stderr></bash-stderr>"
        );
        assert_eq!(
            messages("cd sub", &run_with("", 0), false)[2],
            "<bash-stdout>(Bash completed with no output)</bash-stdout><bash-stderr></bash-stderr>"
        );
    }

    #[test]
    fn a_command_claude_replies_to_has_no_caveat() {
        assert_eq!(
            messages("true", &run_with("", 0), true),
            [
                "<bash-input>true</bash-input>",
                "<bash-stdout>(Bash completed with no output)</bash-stdout><bash-stderr></bash-stderr>",
            ]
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
        let run = run(
            "/bin/sh".as_ref(),
            "echo out; echo err >&2; exit 4",
            |command| Ok(command.status()),
        );
        let run = run.unwrap().unwrap();
        assert_eq!(run.output, "out\nerr\n");
        assert_eq!(run.status.code(), Some(4));
    }
}
