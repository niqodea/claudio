//! The debug log: a file the user names in `CLAUDIO_LOG` to see where a session that hangs or
//! misbehaves went wrong, without adding a log to the code first. A variable that names a file
//! turns it on, as `GIT_TRACE` does git's trace, so the terminal, which claudio draws on, stays
//! clear.
//! Ref: <https://git-scm.com/docs/git#Documentation/git.txt-GITTRACE>
//!
//! # What it holds
//!
//! What claudio exchanges with Claude Code and the terminal, since all claudio does follows from
//! those: the lines to and from Claude Code, its error output, what the terminal sends, and the
//! few facts no line tells, like how the session started and ended. [`Record`] lists them all,
//! and nothing else reaches the file. A line from Claude Code stays whole, so a session that
//! went wrong can be played back.
//!
//! Each run ends with one `end` record, written where `main` takes the run's outcome, so no
//! way the run ends can skip it. A run that gets as far as starting Claude Code also starts with
//! one `start` record, and one that fails before tells why in its `end`. A panic of the main
//! thread skips `end`, so each panic gets a `panic` record of its own. A log without an `end`
//! and without a `panic` means a signal claudio does not catch ended it, like SIGKILL, SIGQUIT
//! or SIGSEGV. OpenTelemetry asks the same of a span, which is ended on every path, and git's
//! trace2 ends each run with an `exit` event, or a `signal` event when a signal kills it.
//! Ref: <https://opentelemetry.io/docs/specs/otel/trace/api/#end>
//! Ref: <https://git-scm.com/docs/api-trace2>
//!
//! The log has no levels, since it is turned on to see everything, as Dave Cheney argues that
//! few levels are of use.
//! Ref: <https://dave.cheney.net/2015/11/05/lets-talk-about-logging>
//!
//! # How a record reads
//!
//! A record is a line of JSON, as JSON Lines asks, that starts with its `time`, in RFC 3339 UTC,
//! its `run`, and its `event`, as OpenTelemetry's log data model names them, then the event's
//! own fields.
//! Ref: <https://jsonlines.org/>
//! Ref: <https://opentelemetry.io/docs/specs/otel/logs/data-model/>
//!
//! The run is a random UUID made as claudio starts, so the runs that add to one file stay apart.
//! A process id could name two runs, since the system reuses it, so it shows only in `start`,
//! for a debugger to attach, as OpenTelemetry's `service.instance.id`, systemd's
//! `_SYSTEMD_INVOCATION_ID` and git's trace2 `sid` name a run apart from its process. It is not
//! called a session, which is Claude Code's, and which a clear replaces within a run.
//! Ref: <https://opentelemetry.io/docs/specs/semconv/resource/service/>
//! Ref: <https://www.freedesktop.org/software/systemd/man/latest/systemd.journal-fields.html>
//! Ref: <https://git-scm.com/docs/api-trace2>
//!
//! The log holds the whole conversation and every key typed, so its file is the user's alone to
//! read, as OWASP asks of logs that hold what is sensitive.
//! Ref: <https://cheatsheetseries.owasp.org/cheatsheets/Logging_Cheat_Sheet.html>
//!
//! # Why it cannot change how claudio runs
//!
//! claudio hands values to the log, and nothing the log does changes claudio's state, as
//! OpenTelemetry's rules on errors ask: telemetry must never make the application fail. The
//! types make this so, rather than a check at each call:
//!
//! - A [`Record`] only borrows claudio's values, shared, so the log reads them and changes none,
//!   and it is built from them only when the log writes, so it costs nothing while off.
//! - [`record`] returns nothing, so no code of claudio's can branch on the log.
//! - The log returns none of its errors to claudio and never panics.
//! - The log waits on nothing but its own lock and file: the file is opened nonblocking, so a
//!   write that would wait, like to a pipe whose reader stopped, fails instead, and no other
//!   lock is taken while the log's lock is held, so the log's lock is in no deadlock.
//!
//! The log shows one line in the conversation, on purpose: a write that fails stops the log,
//! rather than leave a gap that would look like a time when nothing happened, and the
//! conversation says so once. git does the same with its trace, since a write that failed is
//! not likely to succeed next.
//! Ref: <https://opentelemetry.io/docs/specs/otel/error-handling/>
//! Ref: <https://code.googlesource.com/git/+/46ac74b71681f1d2ff29615236193e651dcdd9fe>, "trace:
//! disable key after write error"
//!
//! Writing a record takes time, so a bug that depends on how the threads interleave can stop
//! showing while the log is on. Each record reaches the file at once, without a buffer, so it is
//! there even when claudio hangs or is killed next.
//!
//! A disk that fills in the middle of a record leaves the record's start as the last line, which
//! is not whole JSON, so `jq` reads every record before it, then fails on it. The conversation
//! says the log stopped, so the line is left as it is, rather than checked for room before each
//! write.

use std::env;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitStatus};
use std::sync::{Mutex, OnceLock, TryLockError};
use std::thread;

use serde_json::{Map, Value, json};

use crate::keys::Phase;
use crate::session::Input;
use crate::text::Wrap;
use crate::{Exit, lock};

/// The environment variable that names the file of the log, which an empty one leaves off.
const VARIABLE: &str = "CLAUDIO_LOG";

/// A record the log writes, one variant for each event.
pub enum Record<'a> {
    /// The session starts, with Claude Code at `claude_code`, which runs as `claude_code_pid`,
    /// and the terminal wrapping prose as `wrap`.
    Start {
        claude_code: &'a Path,
        claude_code_pid: u32,
        wrap: Wrap,
    },
    /// A line Claude Code writes.
    FromClaude(&'a str),
    /// A line of Claude Code's error output.
    ClaudeCodeStderr(&'a str),
    /// A line claudio sends Claude Code.
    ToClaude(&'a str),
    /// An event read from the terminal, or the error reading it.
    Terminal(&'a io::Result<termina::Event>),
    /// The input line reads keys for `Phase`. Only a change is recorded, since a repeat tells
    /// nothing new.
    Phase(&'a Phase),
    /// What the session acts on.
    Input(&'a Input),
    /// A program claudio ran in the terminal, like the editor, ended with `status`.
    Program {
        command: &'a Command,
        status: &'a io::Result<ExitStatus>,
    },
    /// An error claudio shows.
    Error(&'a str),
    /// Claude Code exited.
    ClaudeCodeExit(ExitStatus),
    /// claudio ends: with an exit code, by a signal, or with an error.
    End(&'a Result<Exit, String>),
    /// A thread panicked.
    Panic(&'a PanicHookInfo<'a>),
}

/// The log, once `open` opened it, for every thread.
static LOG: OnceLock<Log> = OnceLock::new();

/// Opens the log that `CLAUDIO_LOG` names, if any, adding to the end of the file, as git's
/// trace does, so a log already there stays.
pub fn open() -> Result<(), String> {
    let Some(path) = env::var_os(VARIABLE).filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    let path = PathBuf::from(path);
    let log = Log::open(path.clone()).map_err(|error| {
        format!(
            "cannot open the debug log {}, which {VARIABLE} names: {error}",
            path.display()
        )
    })?;
    // A log already open stays, and this one closes
    if LOG.set(log).is_ok() {
        record_panics();
    }
    Ok(())
}

/// Records each panic, of any thread, before Rust's own panic hook reports it, since a panic can
/// end claudio before it writes `end`. Rust runs the panic hook before it unwinds.
/// Ref: <https://doc.rust-lang.org/std/panic/fn.set_hook.html>
fn record_panics() {
    let report = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if let Some(log) = LOG.get() {
            // The panicking thread can already hold the log's lock, and locking it again would wait
            // forever
            let state = match log.state.try_lock() {
                Ok(state) => Some(state),
                Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
                Err(TryLockError::WouldBlock) => None,
            };
            if let Some(mut state) = state {
                log.write(&mut state, &jiff::Timestamp::now(), &Record::Panic(info));
            }
        }
        report(info);
    }));
}

/// Writes `record` to the log, if the log is on.
pub fn record(record: &Record) {
    if let Some(log) = LOG.get() {
        log.write(&mut lock(&log.state), &jiff::Timestamp::now(), record);
    }
}

/// The error that stopped the log, the first time it is asked for, and none after. The write
/// that failed cannot show the error itself: it holds the log's lock, under which no other lock
/// is taken, and showing an error takes the output's lock.
pub fn take_failure() -> Option<String> {
    LOG.get()?.take_failure()
}

struct Log {
    path: PathBuf,
    /// The id of the run, on each of its records.
    run: String,
    /// What the log holds, behind its lock, under which no other lock is taken.
    state: Mutex<State>,
}

/// The log goes from `Open` to `Stopped`, and never back.
enum State {
    Open {
        file: File,
        /// The phase the last `Phase` record told, none before the first.
        phase: Option<&'static str>,
    },
    /// A write failed, with its error until `take_failure` takes it.
    Stopped { error: Option<String> },
}

impl Log {
    fn open(path: PathBuf) -> io::Result<Self> {
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            // Read and write for the user alone, since the log holds the conversation and the keys
            .mode(0o600)
            // A write that would wait fails instead, which ends the log
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)?;
        Ok(Log {
            path,
            run: uuid::Uuid::new_v4().to_string(),
            state: Mutex::new(State::Open { file, phase: None }),
        })
    }

    fn write(&self, state: &mut State, time: &jiff::Timestamp, record: &Record) {
        let State::Open { file, phase } = state else {
            return;
        };
        if let Record::Phase(new) = record {
            let new = phase_name(new);
            if phase.replace(new) == Some(new) {
                return;
            }
        }
        let (event, fields) = describe(record);
        let line = format_line(time, &self.run, event, fields);
        // A file opened to append moves to its end before each write, with no other write in
        // between, as POSIX asks, and a record is one write unless the disk fills, so the
        // records of two runs on one file never mix within a line
        // Ref: <https://pubs.opengroup.org/onlinepubs/9799919799/functions/write.html>
        if let Err(error) = file.write_all(line.as_bytes()) {
            let error = format!(
                "the debug log stopped: cannot write to {}: {error}",
                self.path.display()
            );
            *state = State::Stopped { error: Some(error) };
        }
    }

    fn take_failure(&self) -> Option<String> {
        match &mut *lock(&self.state) {
            State::Stopped { error } => error.take(),
            State::Open { .. } => None,
        }
    }
}

/// The event `record` tells, and its fields.
fn describe(record: &Record) -> (&'static str, Value) {
    match record {
        Record::Start {
            claude_code,
            claude_code_pid,
            wrap,
        } => (
            "start",
            json!({
                "version": env!("CARGO_PKG_VERSION"),
                "pid": process::id(),
                "args": env::args().skip(1).collect::<Vec<_>>(),
                "claude_code": claude_code.to_string_lossy(),
                "claude_code_pid": claude_code_pid,
                // TERM names the terminal's type, and TERM_PROGRAM and TERM_PROGRAM_VERSION the
                // terminal and its version, which tmux, iTerm2 and VS Code set, among others
                "term": env::var("TERM").ok(),
                "term_program": env::var("TERM_PROGRAM").ok(),
                "term_program_version": env::var("TERM_PROGRAM_VERSION").ok(),
                "wrap": format!("{wrap:?}"),
            }),
        ),
        Record::FromClaude(line) => ("from_claude", json!({"body": json_or_text(line)})),
        Record::ClaudeCodeStderr(line) => ("claude_code_stderr", json!({"line": line})),
        // Parsed back from the line claudio wrote, so the log holds what Claude Code reads
        Record::ToClaude(line) => ("to_claude", json!({"body": json_or_text(line)})),
        // As termina's Debug writes it, which leaves out no field of the event
        Record::Terminal(Ok(event)) => ("terminal", json!({"read": format!("{event:?}")})),
        Record::Terminal(Err(error)) => ("terminal", json!({"error": error.to_string()})),
        Record::Phase(phase) => ("phase", json!({"phase": phase_name(phase)})),
        Record::Input(input) => ("input", describe_input(input)),
        Record::Program { command, status } => (
            "program",
            json!({
                "command": format!("{command:?}"),
                "status": match status {
                    Ok(status) => status.to_string(),
                    Err(error) => error.to_string(),
                },
            }),
        ),
        Record::Error(text) => ("error", json!({"text": text})),
        Record::ClaudeCodeExit(status) => {
            ("claude_code_exit", json!({"status": status.to_string()}))
        }
        Record::End(Ok(Exit::Code(code))) => ("end", json!({"code": code})),
        Record::End(Ok(Exit::Signal { signal, error })) => {
            ("end", json!({"signal": signal, "error": error}))
        }
        Record::End(Err(error)) => ("end", json!({"error": error})),
        Record::Panic(info) => (
            "panic",
            json!({"thread": thread::current().name(), "message": info.to_string()}),
        ),
    }
}

fn phase_name(phase: &Phase) -> &'static str {
    match phase {
        Phase::Writing(_) => "writing",
        Phase::Answering(_) => "answering",
        Phase::Ending(_) => "ending",
    }
}

/// The fields of an input's record, which name it and what it is about.
fn describe_input(input: &Input) -> Value {
    match input {
        Input::Ask(ask) => json!({
            "input": "ask",
            "tool_name": ask.tool_name,
            "tool_use_id": ask.tool_use_id,
        }),
        Input::Unsupported { subtype, .. } => json!({"input": "unsupported", "subtype": subtype}),
        Input::Withdrawn(request_id) => json!({"input": "withdrawn", "request_id": request_id}),
        Input::HeldClear => json!({"input": "held_clear"}),
        Input::MakeWay(_) => json!({"input": "make_way"}),
        Input::TurnEnded => json!({"input": "turn_ended"}),
        Input::Closed => json!({"input": "closed"}),
        Input::Terminated => json!({"input": "terminated"}),
        Input::Incompatible(error) => json!({"input": "incompatible", "error": error}),
        Input::Flush => json!({"input": "flush"}),
        Input::ShellEnded { item, run } => {
            json!({"input": "shell_ended", "id": item.id, "code": run.status.code()})
        }
    }
}

/// The line of a record of `event`, at `time`, in `run`, with the fields of `fields`, an object.
fn format_line(time: &jiff::Timestamp, run: &str, event: &str, fields: Value) -> String {
    let mut record = Map::new();
    // To the microsecond, since the threads write records within the same millisecond
    record.insert("time".into(), format!("{time:.6}").into());
    record.insert("run".into(), run.into());
    record.insert("event".into(), event.into());
    if let Value::Object(fields) = fields {
        record.extend(fields);
    }
    let mut line = Value::Object(record).to_string();
    line.push('\n');
    line
}

/// `line` parsed as JSON, so a record nests it as JSON, or as a string when it is not JSON.
fn json_or_text(line: &str) -> Value {
    serde_json::from_str(line).unwrap_or_else(|_| line.into())
}

#[cfg(test)]
mod tests {
    use crate::keys::Writing;

    use super::*;

    fn time() -> jiff::Timestamp {
        "2026-11-28T10:15:02.123456789Z".parse().unwrap()
    }

    fn put(log: &Log, record: &Record) {
        log.write(&mut lock(&log.state), &time(), record);
    }

    fn log_at(path: &Path) -> Log {
        Log::open(path.to_path_buf()).unwrap()
    }

    fn lines(path: &Path) -> Vec<Value> {
        let text = std::fs::read_to_string(path).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn a_record_is_one_line_of_its_time_run_and_event_then_its_fields() {
        let line = format_line(
            &time(),
            "a1",
            "to_claude",
            json!({"body": {"type": "user"}}),
        );
        assert_eq!(
            line,
            "{\"time\":\"2026-11-28T10:15:02.123456Z\",\"run\":\"a1\",\"event\":\"to_claude\",\
             \"body\":{\"type\":\"user\"}}\n"
        );
    }

    #[test]
    fn a_line_of_claude_code_stays_json_and_one_that_holds_none_a_string() {
        let (_, fields) = describe(&Record::FromClaude(r#"{"type":"user"}"#));
        assert_eq!(fields, json!({"body": {"type": "user"}}));
        let (_, fields) = describe(&Record::FromClaude("{\"type\":"));
        assert_eq!(fields, json!({"body": "{\"type\":"}));
    }

    #[test]
    fn the_end_tells_the_code_or_the_signal_with_the_error_or_the_error() {
        let ends = [
            Ok(Exit::Code(3)),
            Ok(Exit::Signal {
                signal: 1,
                error: Some("e".into()),
            }),
            Err("e".into()),
        ];
        let fields: Vec<_> = (ends.iter())
            .map(|end| describe(&Record::End(end)))
            .collect();
        assert_eq!(
            fields,
            [
                ("end", json!({"code": 3})),
                ("end", json!({"signal": 1, "error": "e"})),
                ("end", json!({"error": "e"})),
            ]
        );
    }

    #[test]
    fn a_phase_is_recorded_only_as_it_changes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let log = log_at(file.path());
        let writing = Phase::Writing(Writing { waiting: 0 });
        put(&log, &Record::Phase(&writing));
        put(
            &log,
            &Record::Phase(&Phase::Writing(Writing { waiting: 2 })),
        );
        put(&log, &Record::Error("e"));
        put(&log, &Record::Phase(&writing));
        let events: Vec<_> = (lines(file.path()).iter())
            .map(|line| line["event"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(events, ["phase", "error"]);
    }

    #[test]
    fn each_record_of_a_run_names_the_same_run_and_another_run_another() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let (first, second) = (log_at(file.path()), log_at(file.path()));
        put(&first, &Record::Error("a"));
        put(&second, &Record::Error("b"));
        put(&first, &Record::Error("c"));
        let runs: Vec<_> = (lines(file.path()).iter())
            .map(|line| line["run"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(runs[0], runs[2]);
        assert_ne!(runs[0], runs[1]);
    }

    #[test]
    fn a_write_that_fails_stops_the_log_and_tells_it_once() {
        let directory = tempfile::tempdir().unwrap();
        let pipe = pipe_in(directory.path());
        let reader = (OpenOptions::new().read(true))
            .custom_flags(libc::O_NONBLOCK)
            .open(&pipe)
            .unwrap();
        let log = log_at(&pipe);
        // Every write to a pipe whose last reader closed fails
        drop(reader);
        assert_eq!(log.take_failure(), None);
        put(&log, &Record::Error("a"));
        let failure = log.take_failure().expect("the failure");
        let expected = format!(
            "the debug log stopped: cannot write to {}: ",
            pipe.display()
        );
        assert!(failure.starts_with(&expected));
        put(&log, &Record::Error("b"));
        assert_eq!(log.take_failure(), None);
    }

    #[test]
    fn a_pipe_that_no_one_reads_fails_to_open_rather_than_waiting() {
        let directory = tempfile::tempdir().unwrap();
        let error = Log::open(pipe_in(directory.path()))
            .err()
            .expect("an error");
        assert_eq!(error.raw_os_error(), Some(libc::ENXIO));
    }

    fn pipe_in(directory: &Path) -> PathBuf {
        let pipe = directory.join("pipe");
        let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
        pipe
    }
}
