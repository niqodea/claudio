//! Claude Code in plain text: its replies are appended to the terminal, which wraps them, above
//! an input line that stays open for each message, and for each answer when a tool asks for
//! one.
//!
//! Arguments are passed on to `claude`, like `--resume <session>`, except for claudio's
//! subcommands, like `claudio claude install`, which installs the Claude Code that claudio runs.
//!
//! The `claude -p` the client starts is all it knows of Claude Code: what it writes, its error
//! output and its exit. The client reads nothing else of Claude Code's, like its transcript
//! files, which keeps the client small and its assumptions on how Claude Code works few.

mod claude_code;
mod claude_input;
mod climb;
mod code;
mod config;
mod context;
pub mod contract;
mod cut;
mod fake_api;
mod input_line;
mod keys;
mod label;
mod limits;
mod log;
mod markdown;
mod picker;
mod protocol;
mod questions;
mod render;
mod session;
mod status;
mod style;
mod table;
mod terminal;
mod termination;
mod text;
mod vi;
mod word_class;
mod wording;
mod work;
mod wrap;

use std::collections::VecDeque;
use std::env;
use std::io::{BufRead, BufReader};
use std::iter::Peekable;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{self, ChildStderr, ChildStdout, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Instant, SystemTime};

use claude_input::ClaudeInput;
use config::{Config, ProseWrap};
use context::Context;
use input_line::InputLine;
use keys::{Phase, Writing};
use limits::{Limits, Source};
use log::Record;
use protocol::{Event, State, read_events, repeats_a_message};
use render::Output;
use session::{Conversation, Ending, Input, MakeWay};
use terminal::QuietTerminal;
use termination::Termination;
use text::Wrap;
use wording::SessionEnd;
use work::Work;

/// What the threads share, behind one lock, so that no lock waits on another.
struct Shared {
    /// What the user does on the input line, which its label shows.
    phase: Phase,
    output: Output,
    context: Context,
    limits: Limits,
    /// The session's id, once Claude Code tells it.
    session_id: Option<String>,
    /// What only the status shows of how the session runs and of Claude Code.
    facts: status::Facts,
    /// The version of Claude Code, once it tells it.
    claude_code_version: Option<String>,
    /// The names of the commands the session runs, in order, which the command line completes.
    commands: Vec<String>,
    /// The calls, tasks and subagents of the session, which `output` draws.
    work: Work,
    /// The clear the user asked for, which only `hold_clear`, `note_background_tasks` and the
    /// reset of the session change.
    clear: Clear,
    /// What Claude Code predicts the user sends next, which the box shows after the message. It
    /// predicts from the conversation as it stands, so it lasts until the conversation moves on:
    /// a message the user sends, a turn of Claude's, or a clear.
    suggestion: Option<String>,
    /// The messages the user sent while Claude worked that Claude has not read yet, oldest
    /// first. The conversation shows each once Claude reads it, where Claude reads it.
    queue: Vec<Queued>,
    /// The commands the user ran that Claude Code has not taken up yet. The conversation shows
    /// each once Claude Code takes it up, as for a message.
    sent_commands: Vec<SentCommand>,
    /// The keys' requests to take queued messages back, in the order of the keys, until the box
    /// gets their messages.
    asked_back: VecDeque<AskedBack>,
    /// What Claude Code took back out of its queue that the box has not taken yet, a key's worth
    /// each, in the order of the keys.
    withdrawn: Vec<Withdrawn>,
    /// Whether Claude read a message that the user asked back before Claude Code could take it
    /// back, which the label row says until the user's next key.
    is_withdrawal_late: bool,
    /// The way claudio makes for a queued message, from the first move of a call to the
    /// background until Claude Code answered every move. Claude Code answers every request, so
    /// the way ends. Were a move left unanswered, no later message would make way, and each
    /// would wait for the calls to end.
    making_way: Option<MakingWay>,
}

/// The way claudio makes for the queued message `message_id`.
struct MakingWay {
    message_id: String,
    /// The calls whose move to the background Claude Code has yet to answer.
    waiting: Vec<String>,
    /// Claude Code's reason for refusing a move, once it refused one.
    refusal: Option<String>,
}

/// A message that waits in Claude Code's queue, by the id claudio sent it with.
struct Queued {
    id: String,
    text: String,
    /// How the message comes back to the box, none while nobody asked it back.
    back: Option<Back>,
}

/// How a queued message comes back to the box.
#[derive(Clone, Copy, PartialEq)]
enum Back {
    /// A key asked it back, and Claude Code has yet to answer.
    Asked,
    /// Claude Code took it back, and it waits to go to the box with the other messages of its
    /// key, after those of the keys before.
    Taken,
}

/// A key's request that Claude Code take the queued messages `ids` back into the box.
struct AskedBack {
    ids: Vec<String>,
    withdrawal: Withdrawal,
}

/// A command of Claude Code's that the user ran, written without its `/`, by the id claudio sent
/// it with.
struct SentCommand {
    id: String,
    command: String,
}

/// The key that asks Claude Code to take queued messages back into the box, which decides where
/// the box puts the cursor once it gets them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Withdrawal {
    /// Ctrl+Q, which takes the newest message back for the user to go on writing it.
    Pop,
    /// A stop of Claude's turn, which takes every queued message back.
    Stop,
}

/// What Claude Code took back out of its queue for one key, for the box: a popped message, or
/// all the messages a stop took back, oldest first, a line each.
pub struct Withdrawn {
    pub text: String,
    pub withdrawal: Withdrawal,
}

/// Where the clear the user asked for is, from the key to the new session. claudio keeps a model
/// of its own rather than Claude Code's, whose `/clear` runs only once the turn ends, while a
/// message sent meanwhile can join that turn, so the clear pends until Claude Code reports the
/// new session, and the user's text and Claude's questions wait for it.
/// Ref: <https://learn.microsoft.com/en-us/azure/architecture/patterns/anti-corruption-layer>, on
/// translating a subsystem's semantics into one's own at a single layer
#[derive(Clone, Copy, PartialEq)]
enum Clear {
    None,
    /// Held while tasks run in the background, for `hold_clear`'s reason.
    Held,
    /// Sent to Claude Code, which has not reported the new session yet. Claude Code keeps a
    /// queued `/clear` through an interrupt and runs it after, and only a withdrawal, which
    /// claudio never asks for a clear, takes one out of its queue, so the report always comes.
    /// Were Claude Code ever to drop a clear, the session would stay here, taking no message
    /// and refusing every question, until claudio restarts.
    ///
    /// Undocumented: [`crate::contract::a_clear_outlasts_an_interrupt`]
    Sent,
}

impl Shared {
    /// Notes Claude Code's version, and says when it is not the one checked to work. Each
    /// session tells it, which a clear starts anew, so only the first counts.
    fn note_version(&mut self, version: String) {
        if self.claude_code_version.is_some() {
            return;
        }
        if version != claude_code::VERSION {
            self.output.show_unchecked_version(&version);
        }
        self.claude_code_version = Some(version);
    }

    /// Holds a clear while tasks run in the background, so their ends, and Claude's turns on
    /// them, stay in the session that started them, rather than coming in the new one, and
    /// gives whether the clear goes now, with none running. The tasks are noted under the same
    /// lock, so the end of the last one releases the clear, as `note_background_tasks` tells.
    ///
    /// Undocumented: [`crate::contract::a_clear_leaves_a_background_task_running`]
    /// Undocumented: [`crate::contract::a_clear_follows_the_turn_on_the_last_tasks_end`]
    fn hold_clear(&mut self) -> bool {
        let goes = self.work.is_quiet();
        self.clear = if goes { Clear::Sent } else { Clear::Held };
        goes
    }

    /// Notes the tasks that run in the background, and gives whether the clear held for them
    /// goes now, with none left.
    fn note_background_tasks(&mut self, tasks: Vec<protocol::Task>) -> bool {
        self.work.note_listed(tasks);
        let releases = self.clear == Clear::Held && self.work.is_quiet();
        if releases {
            self.clear = Clear::Sent;
        }
        releases
    }

    /// Ends the session that `previous_session` names, which a clear replaced.
    fn note_reset(&mut self, previous_session: &str) {
        self.clear = Clear::None;
        self.suggestion = None;
        self.work.start_session();
        let resume = self.resumable(Some(previous_session));
        self.output.show_session_end(SessionEnd::Cleared, resume);
        self.context.reset();
    }

    /// Shows the compaction of the context from `before` tokens to `after`, which the context
    /// then holds, when Claude Code tells it.
    fn note_compacted(&mut self, before: u64, after: Option<u64>) {
        self.output.show_compacted(before, after);
        if let Some(after) = after {
            self.context.note_compacted(after);
        }
    }

    fn note_state(&mut self, state: State) {
        // A turn Claude Code starts on its own, like for a background task's end, moves the
        // conversation on too
        if matches!(state, State::Running) {
            self.suggestion = None;
        }
        self.output.note_state(state);
    }

    /// Puts the message `id`, which the user sent, in the queue, where it waits until Claude
    /// reads it.
    fn queue_message(&mut self, id: &str, text: &str) {
        self.queue.push(Queued {
            id: id.to_string(),
            text: text.to_string(),
            back: None,
        });
    }

    /// How to make way for the queue, none while no message waits behind a call that runs in
    /// the foreground, which can run for a long time. With no such call, Claude reads the queue
    /// at the next tool result or the turn's end by itself, and send now would stop the turn. A
    /// message that joins the queue and a task that starts each change one side of this, so
    /// each checks it under the lock that notes the change, and the one that comes second sees
    /// the first. The plan moves only the calls that the way being made does not move yet, and
    /// joins them to it.
    fn plan_way(&mut self) -> Option<MakeWay> {
        let oldest = self.queue.iter().find(|queued| queued.back.is_none())?;
        let message_id = oldest.id.clone();
        let calls: Vec<String> = (self.work.foreground_calls().into_iter())
            .filter(|call| (self.making_way.as_ref()).is_none_or(|way| !way.waiting.contains(call)))
            .collect();
        if calls.is_empty() {
            return None;
        }
        let way = self.making_way.get_or_insert_with(|| MakingWay {
            message_id,
            waiting: Vec::new(),
            refusal: None,
        });
        way.waiting.extend(calls.iter().cloned());
        Some(MakeWay { calls })
    }

    /// Notes Claude Code's answer to the move of the call `call`, refused for the reason
    /// `refusal` when it is some. Once every move is answered, the message goes now, or, after
    /// a refusal, waits in the queue, and the conversation says why.
    fn note_moved(&mut self, call: &str, refusal: Option<String>, forward: &dyn Fn(Input)) {
        let Some(way) = &mut self.making_way else {
            return;
        };
        way.waiting.retain(|waiting| waiting != call);
        if way.refusal.is_none() {
            way.refusal = refusal;
        }
        if !way.waiting.is_empty() {
            return;
        }
        let Some(way) = self.making_way.take() else {
            return;
        };
        match way.refusal {
            None => forward(Input::SendNow(way.message_id)),
            Some(reason) => self.output.show_unmoved(&reason),
        }
    }

    /// Takes the message `id` out of the queue, and gives its text, when it waits there.
    fn take_queued(&mut self, id: &str) -> Option<String> {
        let index = self.queue.iter().position(|queued| queued.id == id)?;
        Some(self.queue.remove(index).text)
    }

    /// Puts the command `id`, which the user ran, among those Claude Code has yet to take up.
    fn queue_command(&mut self, id: &str, command: &str) {
        self.sent_commands.push(SentCommand {
            id: id.to_string(),
            command: command.to_string(),
        });
    }

    /// Takes the command `id` out of those Claude Code has yet to take up, and gives it, when it
    /// is there.
    fn take_command(&mut self, id: &str) -> Option<String> {
        let index = self.sent_commands.iter().position(|sent| sent.id == id)?;
        Some(self.sent_commands.remove(index).command)
    }

    /// Shows what the user sent with the id `id`, a message or a command, once Claude Code takes
    /// it up, where it takes it up, as docs/design.md tells.
    fn note_read(&mut self, id: &str) {
        if let Some(text) = self.take_queued(id) {
            self.output.show_message(&text);
        } else if let Some(command) = self.take_command(id) {
            self.output.show_command(&command);
        }
    }

    /// Says that Claude Code dropped what the user sent with the id `id`, a message or a command,
    /// before it took it up. A message the user asked back goes to the box instead, once Claude
    /// Code answers the request.
    fn note_dropped(&mut self, id: &str) {
        let is_asked_back =
            (self.queue.iter()).any(|queued| queued.id == id && queued.back.is_some());
        if is_asked_back {
            return;
        }
        if let Some(text) = self.take_queued(id) {
            self.output.show_dropped_message(&text);
        } else if let Some(command) = self.take_command(id) {
            self.output.show_dropped_message(&format!("/{command}"));
        }
    }

    /// Marks the messages `ids` as asked back by the key that `withdrawal` names.
    fn ask_back(&mut self, ids: &[String], withdrawal: Withdrawal) {
        for queued in &mut self.queue {
            if ids.contains(&queued.id) {
                queued.back = Some(Back::Asked);
            }
        }
        self.asked_back.push_back(AskedBack {
            ids: ids.to_vec(),
            withdrawal,
        });
    }

    /// Notes that Claude Code took the message `id` back out of its queue.
    fn note_withdrawn(&mut self, id: &str) {
        for queued in &mut self.queue {
            if queued.id == id && queued.back == Some(Back::Asked) {
                queued.back = Some(Back::Taken);
            }
        }
        self.release_withdrawn();
    }

    /// Notes that Claude Code kept the message `id`, which Claude read before the request to take
    /// it back, as the conversation showed, or which Claude Code keeps waiting, where it stays.
    fn note_kept(&mut self, id: &str) {
        let mut is_queued = false;
        for queued in &mut self.queue {
            if queued.id == id {
                queued.back = None;
                is_queued = true;
            }
        }
        if !is_queued {
            self.is_withdrawal_late = true;
        }
        self.release_withdrawn();
    }

    /// Gives the box the messages each key took back, as one text in the queue's order, once
    /// Claude Code answered about every message the key asked back, key by key in the order of
    /// the keys. So the box shows the same however Claude Code orders or spaces its answers, and
    /// one undo takes a key's messages out.
    fn release_withdrawn(&mut self) {
        while let Some(key) = self.asked_back.pop_front() {
            let is_waiting = (self.queue.iter())
                .any(|queued| queued.back == Some(Back::Asked) && key.ids.contains(&queued.id));
            if is_waiting {
                self.asked_back.push_front(key);
                return;
            }
            let (taken, rest): (Vec<Queued>, Vec<Queued>) = (std::mem::take(&mut self.queue))
                .into_iter()
                .partition(|queued| {
                    queued.back == Some(Back::Taken) && key.ids.contains(&queued.id)
                });
            self.queue = rest;
            if !taken.is_empty() {
                let texts: Vec<String> = taken.into_iter().map(|queued| queued.text).collect();
                self.withdrawn.push(Withdrawn {
                    text: texts.join("\n"),
                    withdrawal: key.withdrawal,
                });
            }
        }
    }

    /// The ids of the queued messages that nobody asked back yet, oldest first.
    fn queued_ids(&self) -> Vec<String> {
        (self.queue.iter())
            .filter(|queued| queued.back.is_none())
            .map(|queued| queued.id.clone())
            .collect()
    }

    /// Whether a clear the user asked for has not reached the new session yet.
    fn is_clear_pending(&self) -> bool {
        self.clear != Clear::None
    }

    /// `id`, the session's, unless the session is new and had no call, so it holds nothing to
    /// resume, as the status says with `none yet`.
    fn resumable<'a>(&self, id: Option<&'a str>) -> Option<&'a str> {
        id.filter(|_| !self.context.is_new())
    }

    /// Shows what `event` tells, notes what it changes of the work and of the session, and hands
    /// the main thread with `forward` what it has to act on.
    fn note(&mut self, event: Event, forward: &dyn Fn(Input)) {
        match event {
            Event::Text(text) => self.output.show_text(&text),
            Event::TextEnd(text) => self.output.show_text_end(&text),
            Event::Narration(text) => self.output.show_narration(&text),
            Event::Compacted { before, after } => self.note_compacted(before, after),
            Event::Unknown { part, name, line } => {
                self.output.show_unknown(part, &name, &line);
            }
            Event::ApiError(text) => self.output.show_api_error(&text),
            Event::HookFailed {
                hook,
                exit_code,
                stderr,
                is_cancelled,
            } => self
                .output
                .show_hook_failure(&hook, exit_code, &stderr, is_cancelled),
            Event::Notice { text, level } => self.output.show_claude_code_notice(&text, level),
            Event::ToolUse(tool_use) => self.output.show_tool_use(&mut self.work, &tool_use),
            Event::ToolResult(result) => {
                self.output.show_tool_result(&mut self.work, &result);
            }
            Event::MessageRead(id) => self.note_read(&id),
            Event::MessageDropped(id) => self.note_dropped(&id),
            Event::MessageWithdrawn(id) => self.note_withdrawn(&id),
            Event::MessageKept(id) => self.note_kept(&id),
            Event::Moved { call, refusal } => self.note_moved(&call, refusal, forward),
            Event::TurnEnd(end) => {
                self.output.show_turn_end(&end);
                forward(Input::TurnEnded);
            }
            Event::SettingsErrors(errors) => self.output.show_settings_errors(&errors),
            Event::PayingKey(key) => {
                self.output.show_paying_key(&key);
                self.facts.paying_key = Some(key);
            }
            Event::Plan(plan) => self.facts.plan = Some(plan),
            Event::FastMode(state) => self.facts.fast_mode = Some(state),
            Event::PermissionMode(mode) => self.facts.permission_mode = Some(mode),
            Event::Effort(effort) => self.facts.effort = Some(effort),
            Event::McpServers(servers) => self.facts.mcp_servers = Some(servers),
            Event::SessionId(id) => self.session_id = Some(id),
            Event::Version(version) => self.note_version(version),
            Event::Commands(commands) => self.note_commands(commands),
            Event::Reset { previous_session } => self.note_reset(&previous_session),
            Event::State(state) => self.note_state(state),
            Event::Suggestion(suggestion) => self.suggestion = Some(suggestion),
            Event::PermissionCheck {
                tool_use_id,
                is_checking,
            } => self.output.note_permission_check(&tool_use_id, is_checking),
            Event::Limits { session, week } => {
                let arrived_at = SystemTime::now();
                self.limits
                    .note(session, week, Source::Reply { arrived_at });
            }
            Event::BackgroundTasks(tasks) => {
                if self.note_background_tasks(tasks) {
                    forward(Input::HeldClear);
                }
            }
            Event::TaskStarted {
                task_id,
                tool_use_id,
                kind,
                place,
                description,
            } => {
                (self.work).start_task(task_id, tool_use_id.as_deref(), kind, place, &description);
                if let Some(plan) = self.plan_way() {
                    forward(Input::MakeWay(plan));
                }
            }
            Event::TaskBackgrounded { task_id } => {
                self.work.move_to_background(&task_id);
            }
            Event::TaskEnded {
                task_id,
                status,
                summary,
            } => (self.output).show_task_end(&mut self.work, &task_id, status, &summary),
            Event::Call(usage) => {
                self.context.note_call(&usage, Instant::now());
            }
            Event::LastCall(usage) => self.context.note_last_call(usage.as_ref()),
            Event::CountedTokens(tokens) => self.context.note_counted(tokens),
            Event::Model(model) => self.facts.model = Some(model),
            Event::Ceiling(ceiling) => self.context.note_ceiling(ceiling),
            Event::Ask(ask) => forward(Input::Ask(ask)),
            Event::Incompatible(error) => forward(Input::Incompatible(error)),
            Event::Unsupported {
                request_id,
                subtype,
            } => forward(Input::Unsupported {
                request_id,
                subtype,
            }),
        }
    }

    /// Notes the commands the session runs, in order, for the command line to complete.
    fn note_commands(&mut self, mut commands: Vec<String>) {
        commands.sort();
        self.commands = commands;
    }
}

/// Runs claudio, with the arguments it was started with, and ends with the exit code it ends
/// with.
pub fn main() -> ExitCode {
    let end = run();
    // A panic of the main thread skips this record
    log::record(&Record::End(&end));
    match end {
        Ok(Exit::Code(code)) => ExitCode::from(code),
        // run() restored the terminal and removed claudio's files as it returned
        Ok(Exit::Signal { signal, .. }) => termination::end_by(signal),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// The exit codes of success and failure, as C's `EXIT_SUCCESS` and `EXIT_FAILURE`, kept as
/// numbers, which Rust's `ExitCode` does not give back.
const SUCCESS: u8 = 0;
const FAILURE: u8 = 1;

/// How claudio ends.
pub(crate) enum Exit {
    /// With this exit code.
    Code(u8),
    /// By the signal that asked it to end, once it restored the terminal and removed its files.
    /// The session can fail as the signal comes, like on a read from a terminal the signal
    /// closed. `error` holds that error, and claudio does not show it, since the terminal can be
    /// gone.
    Signal {
        signal: std::ffi::c_int,
        error: Option<String>,
    },
}

fn run() -> Result<Exit, String> {
    let mut args = env::args().skip(1).peekable();
    if let Some(code) = run_subcommand(&mut args)? {
        return Ok(Exit::Code(code));
    }
    let Some(start) = parse(args)? else {
        println!("{USAGE}");
        return Ok(Exit::Code(SUCCESS));
    };
    log::open()?;
    let program = claude_code::program()?;
    let config = Config::read()?;
    let break_signal = Arc::new(AtomicBool::new(false));
    // Caught before claudio changes the terminal's settings or creates a file
    let termination = Termination::catch(&break_signal)
        .map_err(|error| format!("cannot catch the signals that end claudio: {error}"))?;
    let mut quiet_terminal = QuietTerminal::new()?;
    let prose_wrap = quiet_terminal.prose_wrap(config.prose_wrap)?;
    // vi when EDITOR is unset or empty, since POSIX requires a vi on every system it covers
    let editor_command = env::var("EDITOR")
        .ok()
        .filter(|editor| !editor.is_empty())
        .unwrap_or_else(|| "vi".to_string());
    let mut claude = spawn_claude(&program, &start.options, prose_wrap)?;
    let to_claude = claude.stdin.take().expect("stdin is piped");
    let from_claude = claude.stdout.take().expect("stdout is piped");
    let errors_from_claude = claude.stderr.take().expect("stderr is piped");

    // Removed when the client ends, also by a signal it catches
    let full_view = tempfile::Builder::new()
        .prefix("claudio-")
        .tempfile()
        .map_err(|error| format!("cannot create the file of the full view: {error}"))?;
    let shared = Arc::new(Mutex::new(Shared {
        phase: Phase::Writing(Writing { waiting: 0 }),
        output: Output::new(
            full_view
                .reopen()
                .map_err(|error| format!("cannot open the file of the full view: {error}"))?,
            config.max_noisy_line_columns,
            config.max_table_columns,
            prose_wrap,
        ),
        context: Context::new(),
        limits: Limits::new(),
        session_id: None,
        facts: status::Facts::default(),
        claude_code_version: None,
        commands: Vec::new(),
        work: Work::default(),
        clear: Clear::None,
        suggestion: None,
        queue: Vec::new(),
        sent_commands: Vec::new(),
        asked_back: VecDeque::new(),
        withdrawn: Vec::new(),
        is_withdrawal_late: false,
        making_way: None,
    }));
    let (input_sender, inputs) = mpsc::channel();

    let reader_shared = Arc::clone(&shared);
    let reader_break_signal = Arc::clone(&break_signal);
    let reader = thread::spawn(move || {
        read_claude(from_claude, &reader_shared, &|input| {
            // The main thread stops reading only on its way out
            let _ = input_sender.send(input);
            reader_break_signal.store(true, Ordering::Relaxed);
        });
    });
    let errors_shared = Arc::clone(&shared);
    let errors_reader = thread::spawn(move || {
        read_claude_errors(errors_from_claude, &errors_shared);
    });

    if config.prose_wrap == ProseWrap::AskSpaces && prose_wrap == Wrap::Edge {
        lock(&shared).output.show_no_wrap_at_spaces();
    }
    let to_claude = ClaudeInput::new(to_claude);
    let input = InputLine::new(
        editor_command,
        full_view.path().to_path_buf(),
        &mut quiet_terminal,
        &config,
        Arc::clone(&break_signal),
        Arc::clone(&shared),
        to_claude.clone(),
    )?;
    let conversation = Conversation::new(
        input,
        Arc::clone(&shared),
        inputs,
        break_signal,
        termination.clone(),
        to_claude,
        &claude,
    );
    let result = conversation
        .run(start.command.as_deref())
        .and_then(|ending| ending.map_or(Ok(()), Ending::run));
    // On a signal, claudio skips the end, which waits for Claude to finish its work, and sends
    // the signal on to Claude Code instead
    if let Some(signal) = termination.signal() {
        termination::relay(signal, &claude);
        let error = result.err();
        return Ok(Exit::Signal { signal, error });
    }
    end(claude, [reader, errors_reader], &shared, result).map(Exit::Code)
}

/// Starts Claude Code, `program`, with `options`, for a session in a terminal that wraps prose
/// as `wrap`.
fn spawn_claude(
    program: &std::path::Path,
    options: &[String],
    wrap: Wrap,
) -> Result<process::Child, String> {
    let claude = claude_code::command(program)
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Its error output reaches the terminal through the output, above the input line
        .stderr(Stdio::piped())
        // The terminal sends the signal of a key, like Ctrl+C while the editor runs, to its
        // foreground process group, which is claudio's, so a group of its own keeps that signal
        // from ending Claude Code's session
        .process_group(0)
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", program.display()))?;
    log::record(&Record::Start {
        claude_code: program,
        claude_code_pid: claude.id(),
        wrap,
    });
    Ok(claude)
}

/// Runs the subcommand of claudio's own that `args` start with, if any, and returns the exit
/// code it ends with.
fn run_subcommand(args: &mut Peekable<impl Iterator<Item = String>>) -> Result<Option<u8>, String> {
    if args.peek().map(String::as_str) != Some(claude_code::GROUP) {
        return Ok(None);
    }
    let group = claude_code::GROUP;
    args.next();
    match args.next().as_deref() {
        Some(claude_code::INSTALL) => {
            if args.next().is_some() {
                return Err(format!(
                    "claudio {group} {} takes no arguments",
                    claude_code::INSTALL
                ));
            }
            claude_code::install()?;
            Ok(Some(SUCCESS))
        }
        Some(CHECK) => {
            let is_paid = match args.next().as_deref() {
                None => false,
                Some("--paid") if args.next().is_none() => true,
                Some(_) => return Err(format!("usage: claudio {group} {CHECK} [--paid]")),
            };
            check_claude_code(is_paid).map(Some)
        }
        Some(claude_code::RUN) => {
            let program = claude_code::program()?;
            Err(claude_code::run(&program, args))
        }
        Some(command) => Err(format!("unknown command {group} {command}\n{USAGE}")),
        None => Err(format!("{group} takes a command\n{USAGE}")),
    }
}

/// How claudio starts the session, by its arguments.
#[derive(Debug, PartialEq)]
struct Start {
    /// The options claudio passes on to Claude Code, each followed by its value.
    options: Vec<String>,
    /// The command the session starts with, written without its `/`, from `--command`, as vim's
    /// `-c` runs a command as vim starts. It has no short form, since `claude -c` continues the
    /// last session.
    command: Option<String>,
}

/// The options of `claude`'s that claudio takes, under the same names, and passes on, each with
/// its value. An option keeps `claude`'s name so that it means what it means in `claude`, and
/// claudio takes only a subset: it adds an option when someone needs it, once checked with the
/// Claude Code it runs, since an option passed on unread could change the format Claude Code
/// answers in, like `--output-format`.
/// Ref: <https://clig.dev/#arguments-and-flags>, which asks to "follow that existing pattern"
/// when another command uses a flag name
/// Ref: <https://docs.astral.sh/uv/pip/compatibility/>, where `uv pip` takes a subset of `pip`'s
/// options and adds the missing ones "based on user demand"
const CLAUDE_OPTIONS: [&str; 3] = ["--resume", "--settings", "--plugin-dir"];

const USAGE: &str = "\
usage: claudio [--resume <id>] [--settings <file>] [--plugin-dir <dir>] [--command <command>]
       claudio claude install
       claudio claude check [--paid]
       claudio claude run [<argument>...]";

/// Reads how to start the session from claudio's arguments, or none when they ask for the usage.
fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Start>, String> {
    let mut start = Start {
        options: Vec::new(),
        command: None,
    };
    while let Some(arg) = args.next() {
        if arg == "-h" || arg == "--help" {
            return Ok(None);
        }
        let is_command = arg == "--command";
        if !is_command && !CLAUDE_OPTIONS.contains(&arg.as_str()) {
            return Err(format!("unknown argument {arg}\n{USAGE}"));
        }
        let value = (args.next())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("{arg} takes a value\n{USAGE}"))?;
        if !is_command {
            start.options.extend([arg, value]);
        } else if start.command.replace(value).is_some() {
            return Err(format!("--command comes at most once\n{USAGE}"));
        }
    }
    Ok(Some(start))
}

/// The subcommand of [`claude_code::GROUP`] that checks what claudio assumes of Claude Code.
const CHECK: &str = "check";

/// Runs the checks of what claudio assumes of Claude Code against the Claude Code it runs, the
/// paid ones only when `is_paid`, and fails when one fails.
fn check_claude_code(is_paid: bool) -> Result<u8, String> {
    let program = claude_code::program()?;
    println!("Checking {}", program.display());
    if is_paid {
        println!(
            "The paid checks call the API with {}, a few cents in all",
            contract::MODEL
        );
    }
    let mut failed = 0;
    let width = (contract::CHECKS.iter())
        .map(|check| check.setup.name().len())
        .max()
        .unwrap_or(0);
    for check in &contract::CHECKS {
        let setup = format!("{:width$}", check.setup.name());
        if check.setup.is_paid() && !is_paid {
            println!("skip  {setup}  {} (--paid runs it)", check.name);
            continue;
        }
        match check.setup.run(&program) {
            Ok(()) => println!("ok    {setup}  {}", check.name),
            Err(error) => {
                failed += 1;
                println!("FAIL  {setup}  {}: {error}", check.name);
            }
        }
    }
    Ok(if failed == 0 { SUCCESS } else { FAILURE })
}

/// Ends the session the user or Claude Code ended, or that failed with `result`'s error, and
/// shows the rest of the output: all Claude Code wrote, how it ended, and the final line. The
/// session is over, so Claude Code's input closed, and Claude Code exits once its work is done.
fn end(
    mut claude: process::Child,
    readers: [JoinHandle<()>; 2],
    shared: &Mutex<Shared>,
    result: Result<(), String>,
) -> Result<u8, String> {
    let status = claude
        .wait()
        .map_err(|error| format!("cannot wait for claude: {error}"))?;
    join(readers);
    log::record(&Record::ClaudeCodeExit(status));
    let shared = &mut lock(shared);
    let session = (shared.resumable(shared.session_id.as_deref())).map(str::to_string);
    let output = &mut shared.output;
    let code = match result {
        Ok(()) => exit_code(status),
        Err(error) => {
            output.show_error(&error);
            FAILURE
        }
    };
    output.show_end(describe_exit(status).as_deref());
    output.show_session_end(SessionEnd::Ended, session.as_deref());
    // The text ends with a line break, since the end ended every line
    print!("{}", output.take_text().to_terminal("\n"));
    Ok(code)
}

/// Waits for the readers of Claude Code's output, which end as it exits, once they took every
/// line it wrote. A reader that panicked already said why.
///
/// Undocumented: [`crate::contract::the_output_closes_as_claude_code_exits`]
fn join(readers: [JoinHandle<()>; 2]) {
    for reader in readers {
        let _ = reader.join();
    }
}

/// How Claude Code exited, none when with status 0.
fn describe_exit(status: ExitStatus) -> Option<String> {
    // Like "exit status: 1", or "signal: 9 (SIGKILL)"
    (!status.success()).then(|| format!("Claude Code ended with {status}"))
}

/// The status a shell gives for a program that ended as Claude Code did, which the client ends
/// with, so it passes Claude Code's on.
fn exit_code(status: ExitStatus) -> u8 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(FAILURE)
}

/// Shows what Claude Code reports, notes what its calls hold in the cache, and hands the main
/// thread what it has to act on.
fn read_claude(from_claude: ChildStdout, shared: &Mutex<Shared>, forward: &dyn Fn(Input)) {
    for line in BufReader::new(from_claude).lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                lock(shared)
                    .output
                    .show_error(&format!("cannot read from claude: {error}"));
                break;
            }
        };
        log::record(&Record::FromClaude(&line));
        let events = match read_events(&line) {
            Ok(events) => events,
            // Claude Code still runs, so a message claudio cannot read ends no session
            Err(error) => {
                lock(shared).output.show_error(&error);
                continue;
            }
        };
        for event in events {
            lock(shared).note(event, forward);
        }
    }
    forward(Input::Closed);
}

/// Shows each line of Claude Code's error output that adds to what its messages show.
fn read_claude_errors(errors_from_claude: ChildStderr, shared: &Mutex<Shared>) {
    for line in BufReader::new(errors_from_claude).lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                lock(shared)
                    .output
                    .show_error(&format!("cannot read the error output of claude: {error}"));
                return;
            }
        };
        log::record(&Record::ClaudeCodeStderr(&line));
        if !repeats_a_message(&line) {
            lock(shared).output.show_stderr(&line);
        }
    }
}

/// Locks a value the threads share. A thread that panicked while holding it ends the program
/// anyway.
fn lock<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::work::{Kind, Place};

    fn shared() -> Shared {
        let full_view = tempfile::tempfile().expect("a file of the full view");
        let config = Config::default();
        Shared {
            phase: Phase::Writing(Writing { waiting: 0 }),
            output: Output::new(
                full_view,
                config.max_noisy_line_columns,
                config.max_table_columns,
                Wrap::Edge,
            ),
            context: Context::new(),
            limits: Limits::new(),
            session_id: None,
            facts: status::Facts::default(),
            claude_code_version: None,
            commands: Vec::new(),
            work: Work::default(),
            clear: Clear::None,
            suggestion: None,
            queue: Vec::new(),
            sent_commands: Vec::new(),
            asked_back: VecDeque::new(),
            withdrawn: Vec::new(),
            is_withdrawal_late: false,
            making_way: None,
        }
    }

    fn queue(shared: &mut Shared, id: &str, text: &str) {
        shared.queue.push(Queued {
            id: id.to_string(),
            text: text.to_string(),
            back: None,
        });
    }

    /// How many times `events` ask the main thread to make way for the queue.
    fn note_all(shared: &mut Shared, events: Vec<Event>) -> usize {
        let make_ways = RefCell::new(0);
        for event in events {
            shared.note(event, &|input| {
                if matches!(input, Input::MakeWay(_)) {
                    *make_ways.borrow_mut() += 1;
                }
            });
        }
        make_ways.into_inner()
    }

    #[test]
    fn a_queued_message_shows_where_claude_reads_it() {
        let mut shared = shared();
        let [first, second] = contract::QUEUED_MESSAGE_IDS;
        queue(&mut shared, first, "first");
        queue(&mut shared, second, "second");
        let events = (contract::queued_messages().iter())
            .flat_map(|line| read_events(line).expect("a readable line"))
            .collect();
        note_all(&mut shared, events);
        assert!(shared.queue.is_empty());
        let lines: Vec<String> = (shared.output.take_lines().iter())
            .map(text::Line::text)
            .filter(|line| !line.is_empty())
            .collect();
        assert_eq!(
            lines,
            ["‹‹", "slowly", "››", "first", "››", "second", "‹‹", "ok"]
        );
    }

    #[test]
    fn a_task_in_the_foreground_makes_way_only_for_a_message_that_waits() {
        let started = || {
            vec![
                Event::ToolUse(protocol::ToolUse {
                    id: "c".to_string(),
                    name: "Bash".to_string(),
                    input: serde_json::Map::new(),
                    subagent: None,
                }),
                Event::TaskStarted {
                    task_id: "t".to_string(),
                    tool_use_id: Some("c".to_string()),
                    kind: Kind::Command,
                    place: Place::Foreground,
                    description: "Run sleep 4".to_string(),
                },
            ]
        };
        let mut shared = shared();
        assert_eq!(note_all(&mut shared, started()), 0);
        queue(&mut shared, "m", "hello");
        assert_eq!(note_all(&mut shared, started()), 1);
        // A message the user asked back is on its way to the box
        shared.ask_back(&["m".to_string()], Withdrawal::Pop);
        assert_eq!(note_all(&mut shared, started()), 0);
    }

    /// `shared` with the message `m` queued behind the calls `a` and `b`, whose moves wait for
    /// Claude Code's answers.
    fn making_way() -> Shared {
        let mut shared = shared();
        for (call, task) in [("a", "t1"), ("b", "t2")] {
            note_all(
                &mut shared,
                vec![
                    Event::ToolUse(protocol::ToolUse {
                        id: call.to_string(),
                        name: "Bash".to_string(),
                        input: serde_json::Map::new(),
                        subagent: None,
                    }),
                    Event::TaskStarted {
                        task_id: task.to_string(),
                        tool_use_id: Some(call.to_string()),
                        kind: Kind::Command,
                        place: Place::Foreground,
                        description: "Run sleep 4".to_string(),
                    },
                ],
            );
        }
        queue(&mut shared, "m", "hello");
        let mut calls = shared.plan_way().expect("a plan").calls;
        calls.sort();
        assert_eq!(calls, ["a", "b"]);
        shared
    }

    /// The messages that `events` ask the main thread to send now.
    fn sent_now(shared: &mut Shared, events: Vec<Event>) -> Vec<String> {
        let sent = RefCell::new(Vec::new());
        for event in events {
            shared.note(event, &|input| {
                if let Input::SendNow(id) = input {
                    sent.borrow_mut().push(id);
                }
            });
        }
        sent.into_inner()
    }

    fn moved(call: &str, refusal: Option<&str>) -> Event {
        Event::Moved {
            call: call.to_string(),
            refusal: refusal.map(str::to_string),
        }
    }

    #[test]
    fn a_message_goes_now_once_claude_code_moved_every_call() {
        let mut shared = making_way();
        assert_eq!(
            sent_now(&mut shared, vec![moved("a", None)]),
            Vec::<String>::new()
        );
        assert_eq!(sent_now(&mut shared, vec![moved("b", None)]), ["m"]);
        assert!(shared.making_way.is_none());
    }

    #[test]
    fn a_refused_move_leaves_the_message_in_the_queue_and_says_why() {
        let mut shared = making_way();
        shared.output.take_lines();
        let refusal = "Background tasks are disabled in this session.";
        let events = vec![moved("a", Some(refusal)), moved("b", None)];
        assert_eq!(sent_now(&mut shared, events), Vec::<String>::new());
        assert_eq!(shared.queued_ids(), ["m"]);
        let lines: Vec<String> = (shared.output.take_lines().iter())
            .map(text::Line::text)
            .collect();
        assert!(lines.iter().any(|line| line.contains(refusal)));
        assert!(shared.making_way.is_none());
    }

    #[test]
    fn a_withdrawn_message_goes_to_the_box_and_a_read_one_to_the_conversation() {
        let mut shared = shared();
        let [first, second] = contract::QUEUED_MESSAGE_IDS;
        queue(&mut shared, first, "first");
        queue(&mut shared, second, "second");
        shared.ask_back(&[second.to_string()], Withdrawal::Pop);
        assert_eq!(shared.queued_ids(), [first]);
        shared.ask_back(&[first.to_string()], Withdrawal::Pop);
        let events = (contract::withdrawn_messages().iter())
            .flat_map(|line| read_events(line).expect("a readable line"))
            .collect();
        note_all(&mut shared, events);
        let withdrawn: Vec<(&str, Withdrawal)> = (shared.withdrawn.iter())
            .map(|message| (message.text.as_str(), message.withdrawal))
            .collect();
        assert_eq!(withdrawn, [("second", Withdrawal::Pop)]);
        assert!(shared.is_withdrawal_late);
        assert!(shared.queue.is_empty());
        let lines: Vec<String> = (shared.output.take_lines().iter())
            .map(text::Line::text)
            .filter(|line| !line.is_empty())
            .collect();
        assert_eq!(lines, ["››", "first"]);
    }

    #[test]
    fn a_stop_gives_the_box_its_messages_as_one_once_each_is_answered() {
        let mut shared = shared();
        queue(&mut shared, "a", "first");
        queue(&mut shared, "b", "second");
        shared.ask_back(&["a".to_string(), "b".to_string()], Withdrawal::Stop);
        note_all(&mut shared, vec![Event::MessageWithdrawn("b".to_string())]);
        assert!(shared.withdrawn.is_empty());
        note_all(&mut shared, vec![Event::MessageWithdrawn("a".to_string())]);
        let withdrawn: Vec<(&str, Withdrawal)> = (shared.withdrawn.iter())
            .map(|message| (message.text.as_str(), message.withdrawal))
            .collect();
        assert_eq!(withdrawn, [("first\nsecond", Withdrawal::Stop)]);
    }

    #[test]
    fn the_box_gets_each_keys_messages_in_the_order_of_the_keys_whatever_order_the_answers_come_in()
    {
        let mut shared = shared();
        queue(&mut shared, "a", "first");
        queue(&mut shared, "b", "second");
        queue(&mut shared, "c", "third");
        shared.ask_back(&["c".to_string()], Withdrawal::Pop);
        shared.ask_back(&["a".to_string(), "b".to_string()], Withdrawal::Stop);
        let withdrawn = |id: &str| Event::MessageWithdrawn(id.to_string());
        note_all(&mut shared, vec![withdrawn("b"), withdrawn("a")]);
        assert!(shared.withdrawn.is_empty());
        note_all(&mut shared, vec![withdrawn("c")]);
        let withdrawn: Vec<(&str, Withdrawal)> = (shared.withdrawn.iter())
            .map(|message| (message.text.as_str(), message.withdrawal))
            .collect();
        assert_eq!(
            withdrawn,
            [
                ("third", Withdrawal::Pop),
                ("first\nsecond", Withdrawal::Stop)
            ]
        );
    }

    #[test]
    fn a_message_claude_code_keeps_waiting_is_not_already_sent() {
        let mut shared = shared();
        queue(&mut shared, "a", "first");
        shared.ask_back(&["a".to_string()], Withdrawal::Pop);
        note_all(&mut shared, vec![Event::MessageKept("a".to_string())]);
        assert!(!shared.is_withdrawal_late);
        assert_eq!(shared.queued_ids(), ["a"]);
    }

    #[test]
    fn a_command_shows_once_claude_code_takes_it_up() {
        let mut shared = shared();
        shared.queue_command("c", "cost");
        assert_eq!(shared.output.take_lines(), Vec::new());
        note_all(&mut shared, vec![Event::MessageRead("c".to_string())]);
        let lines: Vec<String> = (shared.output.take_lines().iter())
            .map(text::Line::text)
            .collect();
        assert!(lines.iter().any(|line| line == "›› /cost"));
        assert!(shared.sent_commands.is_empty());
    }

    #[test]
    fn a_dropped_message_says_so_only_while_it_waits() {
        let mut shared = shared();
        queue(&mut shared, "m", "hello");
        note_all(
            &mut shared,
            vec![Event::MessageDropped("other".to_string())],
        );
        assert_eq!(shared.output.take_lines(), Vec::new());
        note_all(&mut shared, vec![Event::MessageDropped("m".to_string())]);
        let lines: Vec<String> = (shared.output.take_lines().iter())
            .map(text::Line::text)
            .collect();
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Claude Code dropped your message"))
        );
        assert!(lines.iter().any(|line| line.contains("hello")));
        assert!(shared.queue.is_empty());
    }

    #[test]
    fn the_guide_shows_the_usage() {
        assert!(include_str!("../docs/guide.md").contains(USAGE));
    }

    fn parse_args(args: &[&str]) -> Result<Option<Start>, String> {
        parse(args.iter().map(ToString::to_string))
    }

    #[test]
    fn options_pass_on_and_the_command_stays_in_any_order() {
        assert_eq!(
            parse_args(&[
                "--command",
                "loop 30m",
                "--settings",
                "a.json",
                "--plugin-dir",
                "mod"
            ]),
            Ok(Some(Start {
                options: ["--settings", "a.json", "--plugin-dir", "mod"]
                    .map(String::from)
                    .to_vec(),
                command: Some("loop 30m".into()),
            }))
        );
    }

    #[test]
    fn an_argument_claudio_does_not_take_fails_with_the_usage() {
        for args in [&["--model", "opus"][..], &["hello"], &["--resume=abc"]] {
            let error = parse_args(args).expect_err("an unknown argument");
            assert!(error.starts_with(&format!("unknown argument {}\n", args[0])));
            assert!(error.ends_with(USAGE));
        }
    }

    #[test]
    fn an_option_without_its_value_fails() {
        for args in [&["--resume"][..], &["--command", ""]] {
            let error = parse_args(args).expect_err("a missing value");
            assert!(error.starts_with(&format!("{} takes a value\n", args[0])));
        }
    }

    #[test]
    fn the_group_of_claude_code_needs_a_command_it_knows() {
        for (args, start) in [
            (&["claude"][..], "claude takes a command\n"),
            (&["claude", "update"], "unknown command claude update\n"),
        ] {
            let mut args = args.iter().map(ToString::to_string).peekable();
            let error = run_subcommand(&mut args).expect_err("no command it knows");
            assert!(error.starts_with(start));
            assert!(error.ends_with(USAGE));
        }
    }

    #[test]
    fn a_second_command_fails() {
        let error = parse_args(&["--command", "a", "--command", "b"]).expect_err("two commands");
        assert!(error.starts_with("--command comes at most once\n"));
    }

    #[test]
    fn help_asks_for_the_usage() {
        assert_eq!(parse_args(&["--help"]), Ok(None));
        assert_eq!(parse_args(&["--resume", "abc", "-h"]), Ok(None));
    }
}
