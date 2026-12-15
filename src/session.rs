//! The session in its two phases: the conversation, which sends messages and answers to Claude
//! Code, then the ending, while Claude finishes its work.

use std::io;
use std::process::Child;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::claude_input::ClaudeInput;
use crate::input_line::{InputLine, Outcome};
use crate::keys::{Answering, OnEnding, OnMessage, OnQuestion, Stopping, TurnStop, Writing};
use crate::limits;
use crate::log::{self, Record};
use crate::picker::Draft;
use crate::protocol::{Answer, Ask, AskKind, Command};
use crate::questions::{Questions, Sent};
use crate::queue::{Item, Kind};
use crate::shell;
use crate::termination::Termination;
use crate::typed::Ended;
use crate::{Shared, Withdrawn, lock};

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
    /// What waits in the line may go on, as what held it is done.
    Flush,
    /// A shell command ended, as `run` tells.
    ShellEnded {
        item: Item,
        run: shell::Run,
    },
}

/// The session while the user talks with Claude, through Claude Code's input.
pub struct Conversation<'a> {
    session: Session,
    to_claude: ClaudeInput,
    claude: &'a Child,
    request_count: u64,
    /// How a shell command tells the main thread that it ended.
    to_main: Sender<Input>,
    /// The shell command that runs in front of the line, by its id, which a stop stops.
    running: Option<(String, shell::Running)>,
    /// The shell commands that run in the background, which only Ctrl+K stops, by their ids, with
    /// the sign the user wrote them with, `!` or `&`.
    background: Vec<(String, char, shell::Running)>,
}

impl<'a> Conversation<'a> {
    pub fn new(
        input: InputLine,
        shared: Arc<Mutex<Shared>>,
        (to_main, inputs): (Sender<Input>, Receiver<Input>),
        termination: Termination,
        to_claude: ClaudeInput,
        claude: &'a Child,
    ) -> Self {
        Conversation {
            session: Session {
                input,
                shared,
                inputs,
                termination,
            },
            to_claude,
            claude,
            request_count: 0,
            to_main,
            running: None,
            background: Vec::new(),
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
        (self.session.input).show_first(&Writing { waiting: 0 })?;
        // The key that ended the last reading, which the next begins from once the key's
        // effect is done
        let mut ended = None;
        // One loop acts on what Claude Code reports, then on the user's next key, so neither
        // waits for the other, and a reading ends only on a key of the user's
        loop {
            while let Some(input) = self.session.next_input() {
                if !self.act_on_input(input, &mut questions)? {
                    return Ok(None);
                }
            }
            // A pop is done once Claude Code answers it
            if self.session.input.wait_for_pop()? {
                continue;
            }
            if let Some(ended) = ended.take() {
                self.begin_reading(ended, &questions, is_open, &draft)?;
            }
            if is_open {
                let answering = Answering {
                    view: Box::new(questions.view()),
                };
                let Some((outcome, by)) = self.session.input.step_question(&answering)? else {
                    continue;
                };
                match self.act_on_question(outcome, &mut questions)? {
                    Some(still_open) => is_open = still_open,
                    None => return self.end_input(by, &mut questions),
                }
                ended = Some(by);
            } else {
                let writing = Writing {
                    waiting: questions.count(),
                };
                let outcome = (self.session.input).step_message(&writing, questions.asking())?;
                let Some((outcome, by)) = outcome else {
                    continue;
                };
                match self.act_on_message(outcome, &mut questions)? {
                    Some(next) => (draft, is_open) = next,
                    None => return self.end_input(by, &mut questions),
                }
                ended = Some(by);
            }
        }
    }

    /// Begins the reading that comes after the key that `ended` proves ended the last: the
    /// question view, from the draft of the question it shows, or the message, from `draft`.
    fn begin_reading(
        &mut self,
        ended: Ended,
        questions: &Questions,
        is_open: bool,
        draft: &str,
    ) -> Result<(), String> {
        if is_open {
            let answering = Answering {
                view: Box::new(questions.view()),
            };
            (self.session.input).begin_question(ended, &answering, questions.draft())
        } else {
            let writing = Writing {
                waiting: questions.count(),
            };
            (self.session.input).begin_message(ended, &writing, questions.asking(), draft)
        }
    }

    /// Acts on what Claude Code reported, and tells whether the session goes on.
    fn act_on_input(&mut self, input: Input, questions: &mut Questions) -> Result<bool, String> {
        match input {
            Input::Ask(ask) => {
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
            }
            Input::Unsupported {
                request_id,
                subtype,
            } => {
                self.refuse(&request_id, &subtype)?;
            }
            Input::Withdrawn(request_id) => {
                if let Some(ask) = questions.withdraw(&request_id) {
                    let mut shared = lock(&self.session.shared);
                    let shared = &mut *shared;
                    shared.output.show_settled(&shared.work, ask, "withdrawn");
                }
            }
            Input::HeldClear => {
                self.send_clear()?;
            }
            Input::MakeWay(plan) => {
                self.make_way(&plan)?;
            }
            // Claude Code answers these from what it holds, with no request to the API. A
            // turn can be a command, like `/effort` or `/clear`, that changes what they tell
            // Undocumented: [`crate::contract::the_status_requests_stay_local`]
            Input::TurnEnded => {
                self.send(&Command::GetEffort)?;
                self.send(&Command::GetContext)?;
            }
            Input::Closed | Input::Terminated => {
                self.session.close_line()?;
                return Ok(false);
            }
            Input::Incompatible(error) => return Err(error),
            Input::Flush => {
                self.flush()?;
            }
            Input::ShellEnded { item, run } => {
                self.end_shell(&item, run)?;
            }
        }
        Ok(true)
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
            Outcome::Go(text, _) => return Ok(Some((text, false))),
        };
        match confirmed.effect() {
            OnMessage::Send(sending) => {
                self.refuse_questions(questions)?;
                self.submit(Kind::Message, &sending.text)?;
                return Ok(Some((String::new(), false)));
            }
            OnMessage::Release(_) => {
                lock(&self.session.shared).line.release();
                self.flush()?;
            }
            // Claude Code runs a command once the turn that runs ends, and cancels the questions
            // that wait for it
            OnMessage::Run(sending) => {
                self.refuse_questions(questions)?;
                self.run_command(&sending.text)?;
            }
            OnMessage::Stop(stop) => self.stop_turn(stop, questions)?,
            OnMessage::Pop(_) => self.pop()?,
            OnMessage::Background => self.move_shell_to_background()?,
            // Stopping is all a forced clear needs: a held clear goes once its tasks end, and a
            // sent one once the turn ends
            OnMessage::Kill { stop, tasks } | OnMessage::ForceClear { stop, tasks } => {
                if let Some(stop) = stop {
                    self.stop_turn(stop, questions)?;
                }
                for task_id in tasks {
                    if let Some((_, _, running)) =
                        (self.background.iter()).find(|(id, _, _)| id == task_id)
                    {
                        running.stop();
                        continue;
                    }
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
        // Claude Code refuses `/btw` in `claude -p`, but answers its control request,
        // `side_question`, at once, while Claude works too. The answer joins no conversation, so
        // the question skips the line
        if let Some(question) = command.strip_prefix("btw ") {
            let id = Uuid::new_v4().to_string();
            lock(&self.session.shared).ask_side_question(&id, command);
            return self.send(&Command::SideQuestion { id: &id, question });
        }
        if let Some(shell) = command.strip_prefix('&') {
            let item = Item {
                id: Uuid::new_v4().to_string(),
                kind: Kind::Shell,
                text: shell.trim().to_string(),
            };
            self.start_shell(item, Place::Background);
            return Ok(());
        }
        match command.strip_prefix('!') {
            Some(shell) => self.submit(Kind::Shell, shell.trim()),
            None => self.submit(Kind::Command, command),
        }
    }

    /// Puts what the user sent at the back of the line, which hands it on at once unless
    /// something before it holds the line, as `queue.rs` tells.
    fn submit(&mut self, kind: Kind, text: &str) -> Result<(), String> {
        {
            let mut shared = lock(&self.session.shared);
            // Clear the suggestion before sending, so the box, now empty, never shows the old one
            shared.suggestion = None;
            shared.line.push(kind, text);
        }
        self.flush()
    }

    /// Hands on what the line lets go, in order: a message or a command to Claude Code, and a
    /// shell command to the user's shell, which starts it at once. Then makes way for the
    /// messages among it when they wait behind calls that run in the foreground.
    ///
    /// Undocumented: [`crate::contract::a_queued_message_is_told_as_claude_reads_it`]
    fn flush(&mut self) -> Result<(), String> {
        let ready = lock(&self.session.shared).line.take_ready();
        for item in &ready {
            match item.kind {
                Kind::Message => self.send(&Command::Message {
                    id: &item.id,
                    text: &item.text,
                })?,
                Kind::Command => self.send(&Command::Run {
                    id: &item.id,
                    command: &item.text,
                })?,
                Kind::Shell => self.start_shell(item.clone(), Place::Front),
            }
        }
        let plan = lock(&self.session.shared).plan_way();
        match plan {
            Some(plan) => self.make_way(&plan),
            None => Ok(()),
        }
    }

    /// Starts the shell command, which the conversation shows as the user's at once, since
    /// claudio runs it and Claude Code reports nothing of it, and which tells the main thread
    /// once it ends. A command that cannot start ends at once, with the error as its output.
    /// A command with `place` `Background`, sent with `:&`, starts at once, without waiting for the
    /// items in the line, as a command ended by `&` does in a shell.
    fn start_shell(&mut self, item: Item, place: Place) {
        let sign = match place {
            Place::Front => '!',
            Place::Background => '&',
        };
        (lock(&self.session.shared).output).show_shell_start(&format!("{sign}{}", item.text));
        let to_main = self.to_main.clone();
        let text = item.text.clone();
        let ended_item = item.clone();
        let started = shell::start(&shell::user_shell(), &text, move |run| {
            let _ = to_main.send(Input::ShellEnded {
                item: ended_item,
                run,
            });
        });
        match started {
            Ok(running) => match place {
                Place::Front => {
                    self.running = Some((item.id, running));
                    lock(&self.session.shared).shell = Some(text);
                }
                Place::Background => {
                    (lock(&self.session.shared).background_shells).push(item.id.clone());
                    self.background.push((item.id, sign, running));
                }
            },
            Err(error) => {
                let _ = self.to_main.send(Input::ShellEnded {
                    item,
                    run: shell::Run::failed(&error),
                });
            }
        }
    }

    /// Shows how the shell command ended, hands Claude Code the command with its output, as
    /// Claude Code's `!` does once its command ended, and lets the line go on. Claude replies
    /// when the settings ask it to, unless a stop ended the command.
    ///
    /// Seen with Claude Code: Claude reads a command it gets without its output as a request,
    /// and runs it itself, so the command never goes before its output
    fn end_shell(&mut self, item: &Item, run: shell::Run) -> Result<(), String> {
        let was_in_front = (self.running.as_ref()).is_some_and(|(id, _)| *id == item.id);
        if was_in_front {
            self.running = None;
        }
        let sign = (self.background.iter())
            .find(|(id, _, _)| *id == item.id)
            .map_or('!', |(_, sign, _)| *sign);
        self.background.retain(|(id, _, _)| *id != item.id);
        let (texts, replies) = {
            let mut shared = lock(&self.session.shared);
            if was_in_front {
                shared.shell = None;
            }
            shared.background_shells.retain(|id| *id != item.id);
            let replies = shared.replies_to_shell && run.status.code().is_some();
            let mut texts = shell::input_messages(&item.text, replies);
            texts.push(shell::result_message(&run));
            (shared.output).show_shell_run(&format!("{sign}{}", item.text), run);
            shared.line.finish(&item.id, Kind::Shell);
            (texts, replies)
        };
        let id = Uuid::new_v4().to_string();
        self.send(&Command::Append {
            id: &id,
            texts: &texts,
            should_query: replies,
        })?;
        self.flush()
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

    /// Stops Claude as `stop` says: work that waits on questions ends as they are refused, and
    /// other work with an interrupt. The line is held first, since Claude Code takes up what
    /// still waits once Claude stops.
    ///
    /// Undocumented: [`crate::contract::a_refused_calls_result_holds_the_refusal`], where a
    /// refusal with no reason ends the turn
    fn stop_turn(&mut self, stop: &Stopping, questions: &mut Questions) -> Result<(), String> {
        self.hold()?;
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
                        kind: Kind::Message,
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
    fn end_input(
        mut self,
        ended: Ended,
        questions: &mut Questions,
    ) -> Result<Option<Ending<'a>>, String> {
        self.refuse_questions(questions)?;
        if let Some((_, running)) = &self.running {
            running.stop();
        }
        for (_, _, running) in &self.background {
            running.stop();
        }
        let Conversation {
            session,
            to_claude,
            claude,
            ..
        } = self;
        to_claude.close();
        Ok(Some(Ending {
            session,
            claude,
            ended: Some(ended),
        }))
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

    /// Sends the moves of `plan`.
    fn make_way(&mut self, plan: &MakeWay) -> Result<(), String> {
        for command in plan.moves() {
            self.send(&command)?;
        }
        Ok(())
    }

    /// Holds the line, as Ctrl+C does, and stops the shell command that runs: what Claude Code
    /// has not taken up comes back to the line, and Claude Code drops it.
    fn hold(&mut self) -> Result<(), String> {
        let withdrawn = lock(&self.session.shared).line.hold();
        for item in &withdrawn {
            self.send(&Command::Withdraw {
                message_id: &item.id,
            })?;
        }
        if let Some((_, running)) = &self.running {
            running.stop();
        }
        Ok(())
    }

    /// Moves the shell command in front of the line to the background, where it goes on, and
    /// lets what waits behind it go on.
    fn move_shell_to_background(&mut self) -> Result<(), String> {
        let Some((id, running)) = self.running.take() else {
            return Ok(());
        };
        {
            let mut shared = lock(&self.session.shared);
            shared.shell = None;
            shared.background_shells.push(id.clone());
            shared.line.finish(&id, Kind::Shell);
        }
        self.background.push((id, '!', running));
        self.flush()
    }

    /// Takes the newest item back to where the user wrote it, asking Claude Code to drop it when
    /// it holds it.
    fn pop(&mut self) -> Result<(), String> {
        let id = lock(&self.session.shared).pop();
        match id {
            Some(id) => self.send(&Command::Withdraw { message_id: &id }),
            None => Ok(()),
        }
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

/// Where a shell command runs: in front of the line, which waits for it, or in the background,
/// beside it.
#[derive(Clone, Copy)]
enum Place {
    Front,
    Background,
}

/// The session once the user has nothing more to say: Claude Code's input closed, and Claude
/// finishes its work.
pub struct Ending<'a> {
    session: Session,
    /// Claude Code's process, which Ctrl+C interrupts.
    claude: &'a Child,
    /// The key that ended the session's input, which the ending's first reading begins from,
    /// none once `run` began that reading.
    ended: Option<Ended>,
}

impl Ending<'_> {
    /// Shows Claude finish its work, until Claude Code exits once its turn and its background
    /// tasks end. Ctrl+C stops them. Claude Code fails what it asks once its input closed, so
    /// nothing it asks waits for an answer.
    ///
    /// Undocumented: [`crate::contract::a_background_task_outlasts_the_input`], for the exit,
    /// and [`crate::contract::a_permission_after_the_input_closes_fails`], for what it asks
    pub fn run(mut self) -> Result<(), String> {
        let mut ended = self.ended.take();
        loop {
            while let Some(input) = self.session.next_input() {
                match input {
                    Input::Closed | Input::Terminated => return self.session.close_line(),
                    // The ending clears nothing, so a clear that waited has no session left to
                    // clear, and Claude Code's input is closed, so the end of a turn asks it
                    // nothing
                    Input::Ask(_)
                    | Input::Withdrawn(_)
                    | Input::Unsupported { .. }
                    | Input::Incompatible(_)
                    | Input::HeldClear
                    | Input::MakeWay(_)
                    | Input::TurnEnded
                    | Input::Flush
                    | Input::ShellEnded { .. } => {}
                }
            }
            if let Some(ended) = ended.take() {
                self.session.input.begin_ending(ended)?;
            }
            let Some((outcome, by)) = self.session.input.step_ending()? else {
                continue;
            };
            match outcome {
                Outcome::Act(_, confirmed) => match confirmed.effect() {
                    OnEnding::Stop | OnEnding::Kill { .. } => self.interrupt()?,
                },
                // Claude Code fails what it asks once its input closed, and the ending takes no
                // other key
                Outcome::Questions(_) | Outcome::Go(..) => {}
            }
            ended = Some(by);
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
    termination: Termination,
}

impl Session {
    /// What the main thread acts on, if anything waits. A signal that asks claudio to end comes
    /// first, since nothing else is acted on once claudio ends.
    fn next_input(&self) -> Option<Input> {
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
