//! The session in its two phases: the conversation, which sends messages and answers to Claude
//! Code, then the ending, while Claude finishes its work.

use std::io;
use std::process::Child;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::claude_input::ClaudeInput;
use crate::input_line::{InputLine, Outcome};
use crate::keys::{OnEnding, OnMessage, OnQuestion, Stopping, TurnStop};
use crate::limits;
use crate::log::{self, Record};
use crate::picker::Draft;
use crate::protocol::{Answer, Ask, AskKind, Command};
use crate::questions::{Questions, Sent};
use crate::shell;
use crate::termination::Termination;
use crate::{Shared, Withdrawal, Withdrawn, lock};

/// How to make way for a message that waits behind calls that run in the foreground: move the
/// `calls` to the background, where they go on. Claude Code then gives each call a result that
/// says it moved, and Claude reads the message beside that result, in the same turn. A
/// subagent's call gets its result at once, and a command's within a second, as the Bash tool
/// looks for a move once a second.
///
/// claudio sends no send now, the `interrupt` with `send_now: true` of Claude Code's send-now
/// key, though send now can move the calls too. The SDK's types leave send now out, and two of
/// Anthropic's feature flags, `tengu_velvet_panda` and `tengu_bubbly_meteor`, which Claude Code
/// fetches for each account, change what it does:
/// - With both on, send now moves the calls itself, and waits up to 1.6 seconds for their
///   results. For a call it did not move, like one claudio moved, it waits only 0.4 seconds,
///   then ends the turn, and Claude reads the message in a turn of its own.
/// - With either off, send now ends the turn and stops its calls, a command and a subagent
///   alike.
///
/// Read in Claude Code's bundle, and seen with the flags on and off. A move by itself keeps
/// the calls and the turn either way.
///
/// Ref: <https://unpkg.com/@anthropic-ai/claude-agent-sdk@0.3.325/sdk.d.ts>, whose
/// `SDKControlInterruptRequest` has no `send_now`
///
/// Undocumented: [`crate::contract::a_call_moved_to_the_background_is_told`], for a command, and
/// [`crate::contract::a_subagent_moved_by_its_call_goes_on`], for a subagent
pub struct MakeWay {
    pub calls: Vec<String>,
}

impl MakeWay {
    /// The moves of the calls to the background.
    pub fn moves(&self) -> Vec<Command<'_>> {
        (self.calls.iter())
            .map(|call| Command::Background { tool_use_id: call })
            .collect()
    }
}

/// What the main thread acts on: what Claude Code asks, or a signal that asks claudio to end.
pub enum Input {
    Ask(Box<Ask>),
    /// Claude Code no longer waits for the answer to its request of this id.
    Withdrawn(String),
    Unsupported {
        request_id: String,
        subtype: String,
    },
    /// The clear that waited for the tasks in the background goes, since none is left.
    HeldClear,
    /// A message waits behind calls that run in the foreground, which the plan moves.
    MakeWay(MakeWay),
    /// A turn ended, which can be a command, like `/effort` or `/clear`.
    TurnEnded,
    /// Claude Code ended.
    Closed,
    /// A signal asked claudio to end. The session ends as when Claude Code ended.
    Terminated,
    /// Claude Code works in a way claudio was not made for, as this error says, which ends the
    /// session.
    Incompatible(String),
}

/// The session while the user talks with Claude, through Claude Code's input.
pub struct Conversation<'a> {
    session: Session,
    to_claude: ClaudeInput,
    claude: &'a Child,
    request_count: u64,
}

impl<'a> Conversation<'a> {
    pub fn new(
        input: InputLine,
        shared: Arc<Mutex<Shared>>,
        inputs: Receiver<Input>,
        break_signal: Arc<AtomicBool>,
        termination: Termination,
        to_claude: ClaudeInput,
        claude: &'a Child,
    ) -> Self {
        Conversation {
            session: Session {
                input,
                shared,
                inputs,
                break_signal,
                termination,
            },
            to_claude,
            claude,
            request_count: 0,
        }
    }

    /// Runs the conversation, which starts with `command` when the session started with one,
    /// until Claude Code ends, or until the user has nothing more to say, which the ending
    /// follows.
    pub fn run(mut self, command: Option<&str>) -> Result<Option<Ending<'a>>, String> {
        self.send(&Command::Initialize)?;
        self.send(&Command::GetSettings)?;
        self.send(&Command::GetContext)?;
        let (to_claude, shared) = (self.to_claude.clone(), Arc::clone(&self.session.shared));
        limits::keep_current(
            move || to_claude.send(&Command::GetUsage),
            move |session, week, source| lock(&shared).limits.note(session, week, source),
        );
        if let Some(command) = command {
            self.run_command(command)?;
        }
        let mut draft = String::new();
        // What Claude asks waits for the user to open it with Ctrl+Y, so no key typed before a
        // question showed can answer it
        let mut questions = Questions::default();
        // Whether the question view shows
        let mut is_open = false;
        loop {
            match self.session.next_input() {
                Some(Input::Ask(ask)) => {
                    let mut guard = lock(&self.session.shared);
                    let shared = &mut *guard;
                    let agent = (ask.subagent.as_ref()).map(|id| shared.work.name_subagent(id));
                    let full_view_lines = shared.output.show_ask(&shared.work, &ask);
                    let is_clear_pending = shared.is_clear_pending();
                    drop(guard);
                    // The question belongs to the session the clear ends, and its turn would hold
                    // the clear, which Claude Code runs only once the turn ends
                    if is_clear_pending {
                        self.reply(&ask, Answer::Deny)?;
                    } else {
                        questions.add(*ask, agent, full_view_lines);
                    }
                    continue;
                }
                Some(Input::Unsupported {
                    request_id,
                    subtype,
                }) => {
                    self.refuse(&request_id, &subtype)?;
                    continue;
                }
                Some(Input::Withdrawn(request_id)) => {
                    if let Some(ask) = questions.withdraw(&request_id) {
                        let mut shared = lock(&self.session.shared);
                        let shared = &mut *shared;
                        shared.output.show_settled(&shared.work, ask, "withdrawn");
                    }
                    continue;
                }
                Some(Input::HeldClear) => {
                    self.send_clear()?;
                    continue;
                }
                Some(Input::MakeWay(plan)) => {
                    self.make_way(&plan)?;
                    continue;
                }
                // Claude Code answers these from what it holds, with no request to the API. A
                // turn can be a command, like `/effort` or `/clear`, that changes what they tell
                // Undocumented: [`crate::contract::the_status_requests_stay_local`]
                Some(Input::TurnEnded) => {
                    self.send(&Command::GetEffort)?;
                    self.send(&Command::GetContext)?;
                    continue;
                }
                Some(Input::Closed | Input::Terminated) => {
                    self.session.close_line()?;
                    return Ok(None);
                }
                Some(Input::Incompatible(error)) => return Err(error),
                None => {}
            }
            if is_open {
                let view = questions.view();
                let outcome = self.session.input.read_question(view, questions.draft())?;
                match self.act_on_question(outcome, &mut questions)? {
                    Some(still_open) => is_open = still_open,
                    None => return self.end_input(&mut questions),
                }
            } else {
                let outcome =
                    self.session
                        .input
                        .read(questions.count(), questions.asking(), &draft)?;
                match self.act_on_message(outcome, &mut questions)? {
                    Some(next) => (draft, is_open) = next,
                    None => return self.end_input(&mut questions),
                }
            }
        }
    }

    /// Acts on how the user left the message's line, and returns the message's draft and
    /// whether the question view opened, or none once the user ends the session's input. An
    /// effect goes as the key decided it, with no new look at the session's state.
    fn act_on_message(
        &mut self,
        outcome: Outcome<String, OnMessage>,
        questions: &mut Questions,
    ) -> Result<Option<(String, bool)>, String> {
        let (text, confirmed) = match outcome {
            Outcome::Act(text, confirmed) => (text, confirmed),
            Outcome::Questions(text) => return Ok(Some((text, questions.reopen()))),
            // Claude Code asked something, which the next round of the loop shows
            Outcome::Break(text) | Outcome::Go(text, _) => return Ok(Some((text, false))),
        };
        match confirmed.effect() {
            OnMessage::Send(sending) => {
                self.refuse_questions(questions)?;
                self.send_message(&sending.text)?;
                return Ok(Some((String::new(), false)));
            }
            // Claude Code runs a command once the turn that runs ends, and cancels the questions
            // that wait for it
            OnMessage::Run(sending) => {
                self.refuse_questions(questions)?;
                self.run_command(&sending.text)?;
            }
            OnMessage::Stop(stop) => self.stop_turn(stop, questions)?,
            OnMessage::Pop(id) => self.withdraw(slice::from_ref(id), Withdrawal::Pop)?,
            // Stopping is all a forced clear needs: a held clear goes once its tasks end, and a
            // sent one once the turn ends
            OnMessage::Kill { stop, tasks } | OnMessage::ForceClear { stop, tasks } => {
                if let Some(stop) = stop {
                    self.stop_turn(stop, questions)?;
                }
                for task_id in tasks {
                    let request_id = self.next_request_id();
                    self.send(&Command::StopTask {
                        request_id,
                        task_id,
                    })?;
                }
            }
            // The conversation marks the clear once Claude Code tells it
            OnMessage::Clear(stop) => {
                if let Some(stop) = stop {
                    self.stop_turn(stop, questions)?;
                }
                self.clear()?;
            }
            OnMessage::End(_) => return Ok(None),
        }
        Ok(Some((text, false)))
    }

    /// Runs one of Claude Code's commands, written without its `/`, which the conversation
    /// shows as the user's once Claude Code takes it up. A clear waits for the background,
    /// however the user asks for it.
    fn run_command(&mut self, command: &str) -> Result<(), String> {
        let command = command.trim();
        if command == "clear" {
            return self.clear();
        }
        if let Some(shell) = command.strip_prefix('!') {
            return self.run_shell(command, shell.trim());
        }
        let id = Uuid::new_v4().to_string();
        lock(&self.session.shared).queue_command(&id, command);
        // Claude Code refuses `/btw` in `claude -p`, but answers its control request,
        // `side_question`, at once, during a turn too
        match command.strip_prefix("btw ") {
            Some(question) => self.send(&Command::SideQuestion { id: &id, question }),
            None => self.send(&Command::Run { id: &id, command }),
        }
    }

    /// Runs the shell command `shell`, which the user typed as `command`, and hands it to Claude
    /// Code as its own `!` does, in messages that Claude reads with the next one, or as one,
    /// when the settings have Claude reply. The conversation shows the command as it ends,
    /// since Claude Code takes no part in running it.
    fn run_shell(&mut self, command: &str, shell: &str) -> Result<(), String> {
        let Some(run) = self.session.input.run_shell(shell)? else {
            return Ok(());
        };
        let mut guard = lock(&self.session.shared);
        let replies = guard.replies_to_shell;
        let messages = shell::messages(shell, &run, replies);
        guard.output.show_shell_run(command, run);
        drop(guard);
        let last = messages.len() - 1;
        for (index, text) in messages.iter().enumerate() {
            let id = Uuid::new_v4().to_string();
            self.send(&Command::Append {
                id: &id,
                text,
                should_query: replies && index == last,
            })?;
        }
        Ok(())
    }

    /// Clears the context now, or once no task runs in the background, as `Shared::hold_clear`
    /// decides.
    fn clear(&mut self) -> Result<(), String> {
        if lock(&self.session.shared).hold_clear() {
            self.send_clear()?;
        }
        Ok(())
    }

    /// Sends the `/clear`, which the conversation shows by the boundary it marks once Claude
    /// Code tells of the new session, whichever key asked for it.
    fn send_clear(&mut self) -> Result<(), String> {
        let id = Uuid::new_v4().to_string();
        self.send(&Command::Run {
            id: &id,
            command: "clear",
        })
    }

    /// Stops Claude's turn as `stop` says: the turn that waits on questions ends as they are
    /// refused, and another one with an interrupt. The queued messages are taken back first,
    /// since Claude Code reads what still waits once the turn stops.
    ///
    /// Undocumented: [`crate::contract::a_refused_calls_result_holds_the_refusal`], where a
    /// refusal with no reason ends the turn
    fn stop_turn(&mut self, stop: &Stopping, questions: &mut Questions) -> Result<(), String> {
        self.withdraw(&stop.queued, Withdrawal::Stop)?;
        match stop.how {
            TurnStop::Refuse(_) => self.refuse_questions(questions),
            TurnStop::Interrupt => self.interrupt(),
        }
    }

    /// Refuses every question that waits. A message or a command the user sends refuses them
    /// first, so that Enter names its loss, as [`crate::keys::Writing`] says.
    fn refuse_questions(&mut self, questions: &mut Questions) -> Result<(), String> {
        for ask in questions.refuse_waiting() {
            self.reply(&ask, Answer::Deny)?;
        }
        Ok(())
    }

    /// Acts on how the user left the question shown in the question view, and returns whether
    /// the question view still shows, false to go back to the message, or none once the user ends
    /// the session's input.
    fn act_on_question(
        &mut self,
        outcome: Outcome<Draft, OnQuestion>,
        questions: &mut Questions,
    ) -> Result<Option<bool>, String> {
        let (draft, confirmed) = match outcome {
            Outcome::Act(draft, confirmed) => (draft, confirmed),
            Outcome::Questions(draft) => {
                questions.keep_draft(draft);
                return Ok(Some(false));
            }
            Outcome::Go(draft, to) => {
                questions.keep_draft(draft);
                questions.go(to);
                return Ok(Some(true));
            }
            // Claude Code asked something more, which the next round of the loop adds
            Outcome::Break(draft) => {
                questions.keep_draft(draft);
                return Ok(Some(true));
            }
        };
        Ok(Some(match confirmed.effect() {
            OnQuestion::Submit { .. } => match questions.send(draft) {
                Sent::Show => true,
                Sent::Answered { ask, answer } => {
                    self.reply(&ask, answer)?;
                    questions.open()
                }
                Sent::Kept(text) => {
                    (lock(&self.session.shared).withdrawn).push(Withdrawn {
                        text,
                        withdrawal: Withdrawal::Answers,
                    });
                    questions.open()
                }
            },
            // Claude Code takes or refuses a call's questions together
            OnQuestion::Refuse { .. } => {
                let ask = questions.refuse_shown();
                self.reply(&ask, Answer::Deny)?;
                questions.open()
            }
            OnQuestion::Discard { .. } => {
                questions.discard_shown();
                questions.open()
            }
            OnQuestion::End(_) => return Ok(None),
        }))
    }

    /// Refuses what Claude asks, and closes Claude Code's input, as the end of input does a
    /// program's in the terminal, since the user has nothing more to say.
    fn end_input(mut self, questions: &mut Questions) -> Result<Option<Ending<'a>>, String> {
        self.refuse_questions(questions)?;
        let Conversation {
            session,
            to_claude,
            claude,
            request_count: _,
        } = self;
        to_claude.close();
        Ok(Some(Ending { session, claude }))
    }

    /// Tells Claude Code the answer to what it asked, and shows an allowed call.
    fn reply(&mut self, ask: &Ask, answer: Answer) -> Result<(), String> {
        // Claude Code's result of a question or a plan says what the user answered, and that of
        // an allowed call holds only the tool's output
        if matches!(answer, Answer::Allow { .. }) && matches!(ask.kind, AskKind::Permission(_)) {
            let mut guard = lock(&self.session.shared);
            let shared = &mut *guard;
            shared.output.show_settled(&shared.work, ask, "allowed");
        }
        self.send(&Command::Answer(ask, answer))
    }

    /// Sends the message, which waits in Claude Code's queue until Claude reads it, at once
    /// while Claude is idle, and the conversation shows it then, as Claude Code tells it. The
    /// message joins claudio's queue under the lock that notes the tasks, for the reason
    /// `Shared::plan_way` gives, and makes way when it waits behind calls that run in the
    /// foreground.
    ///
    /// Undocumented: [`crate::contract::a_queued_message_is_told_as_claude_reads_it`]
    fn send_message(&mut self, text: &str) -> Result<(), String> {
        let id = Uuid::new_v4().to_string();
        let plan = {
            let mut shared = lock(&self.session.shared);
            // Clear the suggestion before sending, so the box, now empty, never shows the old one
            shared.suggestion = None;
            shared.queue_message(&id, text);
            shared.plan_way()
        };
        self.send(&Command::Message { id: &id, text })?;
        match plan {
            Some(plan) => self.make_way(&plan),
            None => Ok(()),
        }
    }

    /// Sends the moves of `plan`.
    fn make_way(&mut self, plan: &MakeWay) -> Result<(), String> {
        for command in plan.moves() {
            self.send(&command)?;
        }
        Ok(())
    }

    /// Asks Claude Code to take the queued messages `ids` back for the box.
    fn withdraw(&mut self, ids: &[String], withdrawal: Withdrawal) -> Result<(), String> {
        lock(&self.session.shared).ask_back(ids, withdrawal);
        for id in ids {
            self.send(&Command::Withdraw { message_id: id })?;
        }
        Ok(())
    }

    /// Stops Claude's turn. An interrupt cancels a question that waits, so callers refuse every
    /// waiting question first, as the key that stops the turn names that refusal as its loss.
    fn interrupt(&mut self) -> Result<(), String> {
        let request_id = self.next_request_id();
        self.send(&Command::Interrupt { request_id })
    }

    /// An id for a request to Claude Code, which its reply carries back.
    fn next_request_id(&mut self) -> String {
        self.request_count += 1;
        format!("request-{}", self.request_count)
    }

    fn refuse(&mut self, request_id: &str, subtype: &str) -> Result<(), String> {
        lock(&self.session.shared).output.show_error(&format!(
            "refused Claude Code's {subtype} request, which does not work here"
        ));
        self.send(&Command::Refuse {
            request_id,
            subtype,
        })
    }

    /// Sends the command, which Claude Code that already ended never reads. Its reader then
    /// says it closed, and the session's end says how it exited.
    fn send(&mut self, command: &Command) -> Result<(), String> {
        self.to_claude.send(command)
    }
}

/// The session once the user has nothing more to say: Claude Code's input closed, and Claude
/// finishes its work.
pub struct Ending<'a> {
    session: Session,
    /// Claude Code's process, which Ctrl+C interrupts.
    claude: &'a Child,
}

impl Ending<'_> {
    /// Shows Claude finish its work, until Claude Code exits once its turn and its background
    /// tasks end. Ctrl+C stops them. Claude Code fails what it asks once its input closed, so
    /// nothing it asks waits for an answer.
    ///
    /// Undocumented: [`crate::contract::a_background_task_outlasts_the_input`], for the exit,
    /// and [`crate::contract::a_permission_after_the_input_closes_fails`], for what it asks
    pub fn run(mut self) -> Result<(), String> {
        loop {
            match self.session.next_input() {
                Some(Input::Closed | Input::Terminated) => return self.session.close_line(),
                // The ending clears nothing, so a clear that waited has no session left to clear,
                // and Claude Code's input is closed, so the end of a turn asks it nothing
                Some(
                    Input::Ask(_)
                    | Input::Withdrawn(_)
                    | Input::Unsupported { .. }
                    | Input::Incompatible(_)
                    | Input::HeldClear
                    | Input::MakeWay(_)
                    | Input::TurnEnded,
                )
                | None => {}
            }
            match self.session.input.read_ending()? {
                Outcome::Act(_, confirmed) => match confirmed.effect() {
                    OnEnding::Stop | OnEnding::Kill { .. } => self.interrupt()?,
                },
                // Claude Code fails what it asks once its input closed, and the ending takes no
                // other key
                Outcome::Break(_) | Outcome::Questions(_) | Outcome::Go(..) => {}
            }
        }
    }

    /// Stops Claude's turn and its background tasks with SIGINT, as Ctrl+C does a program's
    /// work in the terminal, after which Claude Code exits, its input closed.
    ///
    /// Undocumented: [`crate::contract::sigint_stops_claude_code_after_its_input_closes`]
    fn interrupt(&self) -> Result<(), String> {
        // SAFETY: kill only sends a signal. The id still names Claude Code's process: the system
        // keeps a child's id until its parent waits for it, and waiting needs exclusive access
        // to the child, which this borrow of it rules out
        if unsafe { libc::kill(self.claude.id().cast_signed(), libc::SIGINT) } == -1 {
            return Err(format!(
                "cannot stop claude: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(())
    }
}

/// The terminal's side of the session: the input line, and what it shows of Claude's.
struct Session {
    input: InputLine,
    shared: Arc<Mutex<Shared>>,
    inputs: Receiver<Input>,
    break_signal: Arc<AtomicBool>,
    termination: Termination,
}

impl Session {
    /// What the main thread acts on, if anything waits. A signal that asks claudio to end comes
    /// first, since nothing else is acted on once claudio ends.
    fn next_input(&self) -> Option<Input> {
        // A break signal raised before the line opens has nothing left to break
        self.break_signal.store(false, Ordering::Relaxed);
        let input = if self.termination.signal().is_some() {
            Some(Input::Terminated)
        } else {
            match self.inputs.try_recv() {
                Ok(input) => Some(input),
                Err(TryRecvError::Disconnected) => Some(Input::Closed),
                Err(TryRecvError::Empty) => None,
            }
        };
        if let Some(input) = &input {
            log::record(&Record::Input(input));
        }
        input
    }

    /// Closes the input line once Claude Code ended, so the end of the output takes its place.
    fn close_line(&mut self) -> Result<(), String> {
        self.input.close()
    }
}
