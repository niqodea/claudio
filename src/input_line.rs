//! The bottom of the terminal: the label row, which shows the context, the usage limits and what
//! Claude does, and below it the input box, where the user types with vi keys. The conversation
//! scrolls above them, so the lines that leave the screen reach the terminal's scrollback whole.
//!
//! The label row and the box follow the conversation's end, as a shell's prompt follows the output,
//! down to the bottom of the terminal, where they stay once the conversation fills the rows above.
//! The box has a fixed number of rows and scrolls its text to keep the cursor in view, so it never
//! grows over the conversation.
//!
//! The conversation is only ever appended to, a whole line at a time. The line Claude is still
//! writing shows above the label row until it ends, and together they are the live rows, which
//! each frame erases and draws again, after climbing back to the first of them as `climb` tells.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::num::{NonZeroU16, NonZeroUsize};
use std::path::PathBuf;
use std::process::{self, ExitStatus};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use termina::escape::csi::{
    self, Csi, Cursor as CsiCursor, DecPrivateMode, DecPrivateModeCode, Edit, EraseInDisplay,
};
use termina::event::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use termina::style::CursorStyle;
use termina::{Event, OneBased};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::claude_input::ClaudeInput;
use crate::climb::{self, Climb};
use crate::config::{Config, Stream};
use crate::context::COLD_COLOR;
use crate::cut::{self, ScreenRow, Whole, cut, cut_before_hidden, cut_path};
use crate::keys::{
    self, Action, Answering, BLOCK_ROWS, Confirmed, Effect, Ending, Field, Gate, Mark, OnEnding,
    OnMessage, OnQuestion, PREVIEWED_QUESTION_ROWS, Phase, Reading, SessionKey, Settled, Standing,
    TextKey, Tone, View, Wait, Withdrawn, Writing,
};
use crate::label::{KeyState, MainLabel, Progress, QuestionLabel};
use crate::limits::{Level, limit_level};
use crate::log::{self, Record};
use crate::picker::{self, Cursor, Draft, Form, Move, Pick, question_name, request_name};
use crate::protocol::Command;
use crate::queue::Kind as ItemKind;
use crate::render::{Output, Status};
use crate::status;
use crate::style::{
    ATTENTION, AWAITS_YOU, DONE_OR_ADDED, FAILED_OR_REMOVED, MARK, PLAIN, STRONG, SUBDUED,
    SUBDUED_ON_BAR, Style, YOURS,
};
use crate::terminal::{Events, QuietTerminal, Settings, run_in_terminal};
use crate::text::{Line, Span, Text, expand_tabs};
use crate::typed::{Arrived, ByKey, Ended, Keypress};
use crate::vi::{Editor, Mode};
use crate::wording::{
    EMPTY, GROUP, Hint, PART, claude_marks, command_text, parts, user_marks, with_hint,
};
use crate::work::{Kind, Work};
use crate::wrap;
use crate::{Shared, lock};

/// The rows the conversation keeps at least, above the label row and the box.
const MIN_CONVERSATION_ROWS: u16 = 1;

/// How long the input waits for a key before it looks again for output and a changed label.
const TICK: Duration = Duration::from_millis(25);

/// The rows of a screen of its own for the screen's columns and rows, each a `ScreenRow`, so the
/// screen takes as many rows of the terminal as it lays out.
type ScreenRows = Box<dyn Fn(NonZeroUsize, usize) -> Vec<ScreenRow>>;

/// What a screen of its own asks Claude Code for as it opens, then every `ASK_EVERY` while it
/// stays open, so it shows what Claude Code tells only when asked, and a screen opened before
/// Claude Code loaded something fills it in.
/// Ref: <https://www.nngroup.com/articles/visibility-system-status/>, which asks to keep users
/// informed "within a reasonable amount of time"
type Refresh = Box<dyn Fn() -> Result<(), String>>;

/// How often an open screen asks again. Claude Code answers from what it holds, with no
/// request to the API.
///
/// Undocumented: [`crate::contract::the_status_requests_stay_local`]
const ASK_EVERY: Duration = Duration::from_secs(1);

// The terminal shows a frame between the two at once
const BEGIN_FRAME: &str = "\x1b[?2026h";
const END_FRAME: &str = "\x1b[?2026l";

/// Writes escape sequences to `out`, a frame in memory.
macro_rules! put {
    ($out:expr, $($sequence:expr),+ $(,)?) => {
        $($out.extend($sequence.to_string().as_bytes());)+
    };
}

const SHOW_CURSOR: Csi = set_mode(DecPrivateModeCode::ShowCursor);
const HIDE_CURSOR: Csi = reset_mode(DecPrivateModeCode::ShowCursor);
const ENTER_ALTERNATE_SCREEN: Csi = set_mode(DecPrivateModeCode::ClearAndEnableAlternateScreen);
const LEAVE_ALTERNATE_SCREEN: Csi = reset_mode(DecPrivateModeCode::ClearAndEnableAlternateScreen);
const ENABLE_BRACKETED_PASTE: Csi = set_mode(DecPrivateModeCode::BracketedPaste);
const DISABLE_BRACKETED_PASTE: Csi = reset_mode(DecPrivateModeCode::BracketedPaste);
const CLEAR_SCREEN: Csi = Csi::Edit(Edit::EraseInDisplay(EraseInDisplay::EraseDisplay));

/// Turns on the terminal's DEC private mode `code`.
const fn set_mode(code: DecPrivateModeCode) -> Csi {
    Csi::Mode(csi::Mode::SetDecPrivateMode(DecPrivateMode::Code(code)))
}

/// Turns off the terminal's DEC private mode `code`.
const fn reset_mode(code: DecPrivateModeCode) -> Csi {
    Csi::Mode(csi::Mode::ResetDecPrivateMode(DecPrivateMode::Code(code)))
}

/// Moves the cursor to `column` and `row`, from 0.
const fn move_to(column: u16, row: u16) -> Csi {
    Csi::Cursor(CsiCursor::Position {
        line: OneBased::from_zero_based(row),
        col: OneBased::from_zero_based(column),
    })
}

const fn cursor_style(style: CursorStyle) -> Csi {
    Csi::Cursor(CsiCursor::CursorStyle(style))
}

/// How reading the input line ended, with `D`, the draft: the text on the line, or the pick of
/// the question the question view shows.
pub enum Outcome<D, E> {
    /// The key's effect on the session, which the gate let through, with the draft.
    Act(D, Confirmed<E>),
    /// The user opens the questions that wait, or goes back from them to the message, with the
    /// draft of what the user leaves.
    Questions(D),
    /// The user moves to another question, with the draft of the question left.
    Go(D, Move),
}

impl<E> Outcome<(), E> {
    /// The same outcome, with `draft`.
    fn with<D>(self, draft: D) -> Outcome<D, E> {
        match self {
            Outcome::Act((), confirmed) => Outcome::Act(draft, confirmed),
            Outcome::Questions(()) => Outcome::Questions(draft),
            Outcome::Go((), to) => Outcome::Go(draft, to),
        }
    }
}

/// A step of a reading: none while it goes on, and the outcome of the key that ended it, with
/// the proof that a key did, which the next reading begins from.
pub type Step<D, E> = Option<(Outcome<D, E>, Ended)>;

/// How a reading's keys act: on the input line, and on the session through the gate, with the
/// effects the reading decides.
trait Keys: Reading {
    /// Acts on `key`, of `action`, in `line`, as `by` proves the user pressed it, with an
    /// outcome for one that ends the reading.
    fn key(
        &self,
        line: &mut InputLine,
        by: &Keypress,
        key: KeyEvent,
        action: Action,
    ) -> Result<Option<Outcome<(), Self::Effect>>, String> {
        line.pass_reading(by, self, key, action)
    }
}

impl Keys for Writing {}

impl Keys for Ending {}

impl Keys for Answering {
    /// Enter and the keys that edit and move act through the pick, and the other keys as on a
    /// message.
    fn key(
        &self,
        line: &mut InputLine,
        by: &Keypress,
        key: KeyEvent,
        action: Action,
    ) -> Result<Option<Outcome<(), OnQuestion>>, String> {
        let before = (*line.pick).clone();
        match line.press_pick(by, &self.view, &key, action) {
            Some(effect) => Ok(line.pass_pick(by, &self.view, &key, effect, before)),
            None => line.pass_reading(by, self, key, action),
        }
    }
}

/// The bottom of the terminal, and where the conversation above it ends.
pub struct InputLine {
    shared: Arc<Mutex<Shared>>,
    to_claude: ClaudeInput,
    editor_command: String,
    /// The file of the full view, which the output writes to.
    full_view: PathBuf,
    /// The terminal's settings from before the client changed them, for the programs the
    /// client runs in it.
    original_settings: Settings,
    /// What the terminal sends.
    events: Events,
    /// The rows the user chose for the input box, which a short screen gives fewer.
    input_rows: NonZeroU16,
    /// Whether the line Claude still writes shows among the live rows, or waits until it ends.
    stream: Stream,
    editor: ByKey<Editor>,
    /// The field of the command of Claude Code's that the user writes after `:`, without its
    /// `/`, while the message waits in the box, none while the command line is closed. It is a
    /// field in insert mode, as the box can be, with no normal mode to leave to, so Esc closes it.
    command_line: ByKey<Option<Editor>>,
    /// The completion Tab goes through on the command line, none once another key changes it.
    completion: ByKey<Option<Completion>>,
    /// What the user picks on the question the question view shows.
    pick: ByKey<Pick>,
    /// Whether the last key's answer answered nothing, so the question view held it back, which
    /// the label row says.
    is_empty_warned: bool,
    /// What Claude does while the oldest request waits, which the label row says while the user
    /// writes, none while none waits.
    asking: Option<Asking>,
    /// The confirmation every key passes, which holds the key pressed once that waits for its
    /// second press in a row, which the label row says.
    gate: ByKey<Gate>,
    /// Whether what the key that waits for its second press loses went away, which hides the
    /// wait from the label row. Claude Code's reports change this, and never the gate itself.
    armed_loss: ArmedLoss,
    layout: Layout,
    /// The first row of the text the box shows.
    scroll: u16,
    /// The conversation's text not printed yet: whole lines, which wait for the main screen and
    /// for a screen with rows to show them, then the line Claude still writes, which shows among
    /// the live rows until it ends, when the user streams by chunk.
    pending: Text,
    /// How each frame gets back to the first live row.
    climb: Climb,
    /// Where the last frame left the cursor among the live rows.
    drawn: Drawn,
    /// The label last drawn, which the input line redraws when it changes.
    label: Line,
    /// Whether the question view shows. It shows on the alternate screen, which keeps it out of
    /// the scrollback, since a question matters only while it is answered, and the
    /// conversation's new lines wait for the main screen to come back.
    in_view: bool,
    /// The screen of the input line's own that shows until the user's next key, if one does.
    screen: ByKey<Option<Screen>>,
    /// How the open screen was last drawn and asked for, which its steps change.
    screen_drawn: ScreenDrawn,
    is_closed: bool,
}

impl InputLine {
    /// The label row and the box, from the row the cursor is on, where the conversation starts,
    /// or the row below when the cursor is past the row's start. A screen with too few rows below
    /// that row scrolls up to make them. Then it checks how frames can climb back to the live
    /// rows, and warns when they can only count their way back.
    pub fn new(
        editor_command: String,
        full_view: PathBuf,
        terminal: &mut QuietTerminal,
        config: &Config,
        shared: Arc<Mutex<Shared>>,
        to_claude: ClaudeInput,
    ) -> Result<Self, String> {
        let (width, height) = terminal.size()?;
        let (column, row) = terminal.cursor_position()?;
        let row = if column > 0 {
            write_out(b"\r\n")?;
            terminal.cursor_position()?.1
        } else {
            row
        };
        let layout = Layout::new(width, height, config.input_rows);
        let mut out = Vec::new();
        let lowest = layout.lowest_label_row();
        if row > lowest {
            scroll_screen(&mut out, layout, row - lowest);
        }
        put!(out, move_to(0, row.min(lowest)), ENABLE_BRACKETED_PASTE);
        write_out(&out)?;
        // The check needs a row below the cursor, which a screen of one row lacks
        let climb = if height >= 2 {
            climb::check(terminal)?
        } else {
            Climb::Counted
        };
        if climb == Climb::Counted {
            let output = &mut lock(&shared).output;
            if climb::keeps_prompt_rows(terminal.name()) {
                output.show_inexact_unfinished_line();
            } else {
                output.show_inexact_redraw();
            }
        }
        Ok(InputLine {
            shared,
            to_claude,
            editor_command,
            full_view,
            original_settings: terminal.original(),
            events: terminal.events(),
            input_rows: config.input_rows,
            stream: config.stream,
            editor: ByKey::new(Editor::new("")),
            command_line: ByKey::new(None),
            completion: ByKey::new(None),
            pick: ByKey::new(Draft::new().pick),
            is_empty_warned: false,
            asking: None,
            gate: ByKey::new(Gate::default()),
            armed_loss: ArmedLoss::Stays,
            layout,
            scroll: 0,
            pending: Text::default(),
            climb,
            // No live rows yet: the cursor is where the first one goes
            drawn: Drawn {
                lines_above_cursor: 0,
                width: layout.width,
            },
            label: Line::default(),
            in_view: false,
            screen: ByKey::new(None),
            screen_drawn: ScreenDrawn::default(),
            is_closed: false,
        })
    }

    /// Shows the first reading, writing a message for `writing`, which nothing began before.
    pub fn show_first(&mut self, writing: &Writing) -> Result<(), String> {
        self.show(writing)
    }

    /// Begins writing a message, from `draft`, for `writing`, with `asking` what the label row
    /// says of the questions that wait and how many more the question view holds, after the
    /// key that `ended` proves ended the last reading. What that key took back goes back where
    /// the user wrote it: a message onto the lines above the box's text, and a command onto
    /// the command line.
    pub fn begin_message(
        &mut self,
        ended: Ended,
        writing: &Writing,
        asking: Option<(String, usize)>,
        draft: &str,
    ) -> Result<(), String> {
        self.asking = asking.map(|(text, more)| Asking { text, more });
        self.begin_text(&ended, draft);
        let withdrawn = std::mem::take(&mut lock(&self.shared).withdrawn);
        for item in withdrawn {
            match item.kind {
                ItemKind::Message => self.editor.begin(&ended).put_above(&item.text),
                ItemKind::Command => {
                    *self.command_line.begin(&ended) = Some(Editor::new(&item.text));
                }
                ItemKind::Shell => {
                    *self.command_line.begin(&ended) =
                        Some(Editor::new(&format!("!{}", item.text)));
                }
            }
        }
        // Drop `ended` so that only the user's next key can begin the next reading
        drop(ended);
        self.show(writing)
    }

    /// Begins the session's end, whose box stays empty, while Claude finishes its work, after
    /// the key that `ended` proves ended the last reading.
    pub fn begin_ending(&mut self, ended: Ended) -> Result<(), String> {
        self.begin_text(&ended, "");
        drop(ended);
        self.show(&Ending)
    }

    /// Begins the box from `draft`, after the key that `ended` proves ended the last reading.
    fn begin_text(&mut self, ended: &Ended, draft: &str) {
        // The box held an answer in the question view, whose mode and cursor are the answer's,
        // and else keeps the message as the user left it
        if self.in_view || self.text() != draft {
            self.editor.begin(ended).replace(draft);
        }
        self.reset(ended);
    }

    /// Begins answering the question that `answering` shows, from `draft`, after the key that
    /// `ended` proves ended the last reading.
    pub fn begin_question(
        &mut self,
        ended: Ended,
        answering: &Answering,
        draft: Draft,
    ) -> Result<(), String> {
        self.editor.begin(&ended).replace(&draft.text);
        // The box waits in normal mode while the cursor is on the list
        if draft.pick.cursor != Cursor::Writing {
            self.editor.begin(&ended).press(&escape());
        }
        *self.pick.begin(&ended) = draft.pick;
        self.reset(&ended);
        drop(ended);
        self.show(answering)
    }

    /// Resets what the user began in the reading that the key `ended` proves ended, which has
    /// nothing left to act on: a vi command, the command line and a key that waits for its
    /// second press.
    fn reset(&mut self, ended: &Ended) {
        self.editor.begin(ended).cancel();
        *self.command_line.begin(ended) = None;
        self.gate.begin(ended).reset();
        self.armed_loss = ArmedLoss::Stays;
    }

    /// Shows `reading`.
    fn show<R: Keys>(&mut self, reading: &R) -> Result<(), String> {
        let answers = self.note_phase(reading);
        if answers != self.in_view {
            self.switch_screen()?;
        }
        self.update_suggestion();
        self.draw()
    }

    /// Takes the next step of writing a message for `writing`, with `asking` as for
    /// `begin_message`, with an outcome once a key of the user's ends it, and the proof that it
    /// did, which the next reading begins from.
    pub fn step_message(
        &mut self,
        writing: &Writing,
        asking: Option<(String, usize)>,
    ) -> Result<Step<String, OnMessage>, String> {
        self.asking = asking.map(|(text, more)| Asking { text, more });
        let outcome = self.step(writing)?;
        Ok(outcome.map(|(outcome, ended)| (outcome.with(self.text()), ended)))
    }

    /// Takes the next step of the session's end, with an outcome once a key of the user's ends
    /// it, and the proof that it did.
    pub fn step_ending(&mut self) -> Result<Step<String, OnEnding>, String> {
        let outcome = self.step(&Ending)?;
        Ok(outcome.map(|(outcome, ended)| (outcome.with(self.text()), ended)))
    }

    /// Takes the next step of answering the question that `answering` shows, with an outcome
    /// once a key of the user's ends it, and the proof that it did.
    pub fn step_question(
        &mut self,
        answering: &Answering,
    ) -> Result<Step<Draft, OnQuestion>, String> {
        let outcome = self.step(answering)?;
        Ok(outcome.map(|(outcome, ended)| {
            let draft = Draft {
                pick: (*self.pick).clone(),
                text: self.text(),
            };
            (outcome.with(draft), ended)
        }))
    }

    /// Shows what changed since the last step of `reading`, and acts on what the terminal sent
    /// within a `TICK`, if anything, with an outcome once a key ends the reading. What Claude
    /// Code reports shows here around what the user writes, which only the user's input
    /// changes, as the `typed` module makes sure.
    fn step<R: Keys>(&mut self, reading: &R) -> Result<Step<(), R::Effect>, String> {
        if self.screen.is_some() {
            return self.step_screen().map(|()| None);
        }
        // What the reading tells the label row can change between keys, like how many
        // questions wait
        self.note_phase(reading);
        self.print_output()?;
        self.note_armed_loss();
        if self.update_suggestion() || self.make_label() != self.label {
            self.draw()?;
        }
        if !self.poll_event()? {
            return Ok(None);
        }
        let arrived =
            Arrived::read(&mut self.events).map_err(|error| cannot_read_terminal(&error))?;
        arrived.act(|event, by| {
            match event {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    let action = self.begin_key(by, &key);
                    if let Some(outcome) = reading.key(self, by, key, action)? {
                        return Ok(Some((outcome, Ended::by(by))));
                    }
                }
                Event::Paste(text) if lock(&self.shared).phase.takes_text() => {
                    self.paste(by, &text);
                }
                Event::WindowResized(size) => self.resize(size.cols, size.rows),
                _ => return Ok(None),
            }
            // A key can open a screen of the input line's own, which the box waits under
            if self.screen.is_none() {
                self.draw()?;
            }
            Ok(None)
        })
    }

    /// Takes a step of the wait for Claude Code's answer to a pop, while there is one, and
    /// tells whether there is. What the terminal sends meanwhile waits in order, to act once
    /// the popped item is back, where it would have acted had the item come back at the key,
    /// as a shell reads the keys typed while a command ran once it ends. Ctrl+C stops the
    /// wait, and a resize acts at once.
    pub fn wait_for_pop(&mut self) -> Result<bool, String> {
        if !lock(&self.shared).is_taking_back() {
            return Ok(false);
        }
        self.print_output()?;
        if self.make_label() != self.label {
            self.draw()?;
        }
        let stop = SessionKey::Stop.key();
        let is_stop = |event: &Event| {
            matches!(event, Event::Key(key) if key.kind == KeyEventKind::Press
                && (key.code, key.modifiers) == (stop.code, stop.modifiers))
        };
        let acts_now = |event: &Event| is_stop(event) || matches!(event, Event::WindowResized(_));
        match (self.events.hold_new(TICK, acts_now))
            .map_err(|error| cannot_read_terminal(&error))?
        {
            Some(Event::WindowResized(size)) => self.resize(size.cols, size.rows),
            Some(_) => lock(&self.shared).stop_taking_back(),
            None => {}
        }
        Ok(true)
    }

    /// Tells the session the phase of `reading`, which the label row and the keys' effects
    /// read, and whether it answers a question.
    fn note_phase<R: Keys>(&self, reading: &R) -> bool {
        let phase = reading.phase();
        let answers = matches!(phase, Phase::Answering(_));
        log::record(&Record::Phase(&phase));
        lock(&self.shared).phase = phase;
        answers
    }

    /// Gives the box what Claude Code suggests the user sends next, which shows only while the
    /// user writes a message, and tells whether what the box shows of it changed.
    fn update_suggestion(&mut self) -> bool {
        let suggestion = {
            let shared = lock(&self.shared);
            match &shared.phase {
                Phase::Writing(_) => shared.suggestion.clone().unwrap_or_default(),
                Phase::Answering(_) | Phase::Ending(_) => String::new(),
            }
        };
        let shown = self.editor.suggested();
        self.editor.suggest(&suggestion);
        self.editor.suggested() != shown
    }

    /// Whether the terminal sent something within a `TICK`.
    fn poll_event(&self) -> Result<bool, String> {
        (self.events.poll(TICK)).map_err(|error| cannot_read_terminal(&error))
    }

    /// Takes the bottom of the terminal away, once the session ended, and prints the rest of the
    /// conversation. It leaves the cursor where the conversation goes on: at the end of the line
    /// Claude was writing, if any, and else at the start of the row below the last line.
    pub fn close(&mut self) -> Result<(), String> {
        if self.is_closed {
            return Ok(());
        }
        self.is_closed = true;
        if self.in_view {
            self.switch_screen()?;
        }
        let mut out = Vec::new();
        climb::write(
            &mut out,
            self.climb,
            self.drawn.lines_above_cursor,
            self.drawn.width,
        );
        out.extend(climb::ERASE_DOWN.as_bytes());
        put!(
            out,
            cursor_style(CursorStyle::Default),
            DISABLE_BRACKETED_PASTE
        );
        let pending = std::mem::take(&mut self.pending);
        out.extend(pending.to_terminal("\r\n").as_bytes());
        if self.climb == Climb::Exact {
            out.extend(climb::BACKSPACE_WRAPS_OFF.as_bytes());
        }
        put!(out, SHOW_CURSOR);
        write_out(&out)
    }

    fn text(&self) -> String {
        self.editor.text()
    }

    /// Goes to the question view's screen, or back from it to the conversation's, which comes
    /// back as it was, with the cursor where it was, and draws itself again for any resize
    /// meanwhile.
    fn switch_screen(&mut self) -> Result<(), String> {
        let mut out = Vec::new();
        if self.in_view {
            put!(out, LEAVE_ALTERNATE_SCREEN);
        } else {
            put!(out, ENTER_ALTERNATE_SCREEN);
        }
        write_out(&out)?;
        self.in_view = !self.in_view;
        Ok(())
    }

    /// What `key` does, in the phase the label row shows. Any key ends the note that Claude read
    /// a message before Claude Code could take it back. Any key other than an edit cancels the
    /// half-typed vi command, and the warning of an empty answer.
    fn begin_key(&mut self, by: &Keypress, key: &KeyEvent) -> Action {
        let phase = {
            let mut shared = lock(&self.shared);
            shared.is_withdrawal_late = false;
            shared.phase.clone()
        };
        self.is_empty_warned = false;
        let action = keys::action(&phase, key, self.input());
        if action != Action::Edit {
            self.editor.change(by).cancel();
        }
        // A key whose loss went away waits no more, so its next press is a first one
        if std::mem::replace(&mut self.armed_loss, ArmedLoss::Stays) == ArmedLoss::Gone {
            self.gate.change(by).reset();
        }
        action
    }

    /// Passes `key`, of `action`, through the gate with the effect that `reading` decides for it.
    fn pass_reading<R: Reading>(
        &mut self,
        by: &Keypress,
        reading: &R,
        key: KeyEvent,
        action: Action,
    ) -> Result<Option<Outcome<(), R::Effect>>, String> {
        let text = self.sent_text();
        let (background, queued) = (self.background(), lock(&self.shared).queued_ids());
        let shells = lock(&self.shared).background_shells.clone();
        let effect = reading.effect(action, self.stakes(&text, &background, &queued, &shells));
        self.pass(by, key, action, effect)
    }

    /// Passes `key`, of `action`, through the gate with its `effect` on the session, which goes
    /// to the session once the gate lets it through. A key with none acts on the input line, and
    /// ends the wait of the key before.
    fn pass<E: Effect>(
        &mut self,
        by: &Keypress,
        key: KeyEvent,
        action: Action,
        effect: Option<E>,
    ) -> Result<Option<Outcome<(), E>>, String> {
        let Some(effect) = effect else {
            self.gate.change(by).reset();
            self.close_command_line(by, action);
            return self.act_on_line(by, key, action);
        };
        // The label row names what the second press loses
        let Some(confirmed) = self.gate.change(by).pass(&key, Some(action), effect) else {
            return Ok(None);
        };
        self.close_command_line(by, action);
        Ok(Some(Outcome::Act((), confirmed)))
    }

    /// Closes the command line for a session key, which acts on the session, and for the
    /// command it runs.
    fn close_command_line(&mut self, by: &Keypress, action: Action) {
        if matches!(action, Action::Session(_) | Action::Run) {
            *self.command_line.change(by) = None;
        }
    }

    /// Acts on the input line for `key`, of `action`, which has no effect on the session, with
    /// an outcome for one that ends the reading.
    fn act_on_line<E>(
        &mut self,
        by: &Keypress,
        key: KeyEvent,
        action: Action,
    ) -> Result<Option<Outcome<(), E>>, String> {
        let phase = lock(&self.shared).phase.clone();
        if !matches!(action, Action::Complete { .. }) {
            *self.completion.change(by) = None;
        }
        match action {
            Action::CommandLine => *self.command_line.change(by) = Some(Editor::new("")),
            Action::Complete { is_backward } => self.complete(by, is_backward),
            Action::Session(SessionKey::Questions) => return Ok(Some(Outcome::Questions(()))),
            Action::Session(SessionKey::ShowFullView) => self.show_full_view(by)?,
            Action::Session(SessionKey::ShowStatus) => self.show_status(by)?,
            // The question view's text is the user's own answer, which the box holds only while
            // the cursor is on it
            Action::Session(SessionKey::Edit) => match &phase {
                Phase::Answering(Answering { view })
                    if view.is_submitted || self.pick.cursor != Cursor::Writing => {}
                _ => self.edit_in_editor(by)?,
            },
            Action::Edit if self.command_line.is_some() && key.code == KeyCode::Escape => {
                *self.command_line.change(by) = None;
            }
            Action::Edit => match self.command_line.change(by) {
                Some(line) => line.press(&key),
                None => self.editor.change(by).press(&key),
            },
            // A key with nothing to act on, like Ctrl+C with nothing to stop or Enter on an empty
            // box, does nothing
            Action::Session(
                SessionKey::Stop
                | SessionKey::Kill
                | SessionKey::End
                | SessionKey::Clear
                | SessionKey::Down
                | SessionKey::Up
                | SessionKey::Pop
                | SessionKey::Background,
            )
            | Action::Send
            | Action::Run
            | Action::Ignore => {}
        }
        Ok(None)
    }

    /// Completes the command's name on the command line with the next command it starts, or
    /// with the one before for `is_backward`, in their order, and after the last, with what the
    /// user typed, as vim's command line does. A line with a space has its name whole already,
    /// and one no command starts stays as it is.
    fn complete(&mut self, by: &Keypress, is_backward: bool) {
        let Some(line) = self.command_line.change(by) else {
            return;
        };
        let completion = (self.completion.change(by).take()).unwrap_or_else(|| Completion {
            typed: line.text(),
            shown: None,
        });
        if completion.typed.contains(char::is_whitespace) {
            return;
        }
        let commands = lock(&self.shared).commands.clone();
        let matches: Vec<&String> = (commands.iter())
            .filter(|command| command.starts_with(&completion.typed))
            .collect();
        if matches.is_empty() {
            return;
        }
        let shown = next_match(completion.shown, matches.len(), is_backward);
        line.replace(shown.map_or(completion.typed.as_str(), |index| matches[index]));
        *self.completion.change(by) = Some(Completion {
            shown,
            ..completion
        });
    }

    /// What the keys depend on in the input line.
    fn input(&self) -> keys::Input {
        keys::Input {
            is_idle: self.editor.mode() == Mode::Normal && self.editor.pending().is_empty(),
            is_empty: self.text().trim().is_empty(),
            is_commanding: self.command_line.is_some(),
        }
    }

    /// What Enter sends or runs: the command line's text while it is open, and else the box's.
    fn sent_text(&self) -> String {
        (self.command_line.as_ref()).map_or_else(|| self.text(), Editor::text)
    }

    /// What the session holds that a press can lose, with `text` that Enter sends, the tasks in
    /// the `background`, the `queued` messages and the user's shell commands in the background,
    /// `shells`.
    fn stakes<'a>(
        &self,
        text: &'a str,
        background: &'a [String],
        queued: &'a [String],
        shells: &'a [String],
    ) -> keys::Stakes<'a> {
        let shared = lock(&self.shared);
        keys::Stakes {
            text,
            held: shared.context.held(Instant::now()),
            // Ctrl+C stops a running shell command too, so it counts as work
            is_working: shared.output.status() != Status::Idle || shared.shell.is_some(),
            background,
            queued,
            is_clear_pending: shared.is_clear_pending(),
            held_items: shared.line.held(),
            is_shell_running: shared.shell.is_some(),
            background_shells: shells,
        }
    }

    /// The ids of the tasks that run in the background, as Claude Code last listed them.
    fn background(&self) -> Vec<String> {
        let shared = lock(&self.shared);
        let tasks = shared.work.listed();
        tasks.iter().map(|task| task.id.clone()).collect()
    }

    /// The key that waits for its second press, while what it loses is still there.
    fn armed_hint(&self) -> Option<Hint<'_>> {
        (self.gate.hint()).filter(|_| self.armed_loss == ArmedLoss::Stays)
    }

    /// Notes whether the loss of the key that waits for its second press went away, so the
    /// label row never asks for a press that loses nothing. The gate stays as the user left
    /// it until the user's next key, which ends the wait, as a key whose loss changed must
    /// name the new loss before it goes ahead.
    fn note_armed_loss(&mut self) {
        let phase = lock(&self.shared).phase.clone();
        let text = self.sent_text();
        let (background, queued) = (self.background(), lock(&self.shared).queued_ids());
        let shells = lock(&self.shared).background_shells.clone();
        let stakes = self.stakes(&text, &background, &queued, &shells);
        if self.gate.is_loss_gone(&phase, stakes) {
            self.armed_loss = ArmedLoss::Gone;
        }
    }

    /// Presses `key` of `action` on the pick of the question that `view` shows, for Enter, an
    /// edit and a move among the options, and returns what else it does, or none for a key the
    /// pick does not take.
    fn press_pick(
        &mut self,
        by: &Keypress,
        view: &View,
        key: &KeyEvent,
        action: Action,
    ) -> Option<picker::Effect> {
        let choices = view.choices.len();
        // A withdrawn request answers nothing: Enter takes what the user picked and wrote on it
        // toward the box, and only the keys that move among the questions and the requests act
        if is_inert(view) {
            return match action {
                Action::Send if view.withdrawn == Some(Withdrawn::Empty) => {
                    Some(picker::Effect::Stay)
                }
                Action::Send => Some(picker::Effect::Submit),
                Action::Edit => {
                    // The pick of an inert request stays: only its moves act
                    let mut pick = (*self.pick).clone();
                    let effect = pick.press(key, &view.choices, view.form, self.input());
                    Some(match effect {
                        picker::Effect::Go(_) | picker::Effect::Back => effect,
                        _ => picker::Effect::Stay,
                    })
                }
                _ => None,
            };
        }
        match action {
            Action::Send | Action::Edit if view.is_submitted => Some(Pick::press_submitted(key)),
            Action::Send | Action::Edit => {
                let input = self.input();
                Some((self.pick.change(by)).press(key, &view.choices, view.form, input))
            }
            Action::Session(SessionKey::Down) if !view.is_submitted => {
                Some(self.pick.change(by).move_down(choices, view.form))
            }
            Action::Session(SessionKey::Up) if !view.is_submitted => {
                Some(self.pick.change(by).move_up(choices))
            }
            _ => None,
        }
    }

    /// Carries out the pick's `effect` of `key`, besides changing the pick: Enter's submit passes
    /// the gate, and every other effect ends the wait of the key before.
    fn pass_pick(
        &mut self,
        by: &Keypress,
        view: &View,
        key: &KeyEvent,
        effect: picker::Effect,
        before: Pick,
    ) -> Option<Outcome<(), OnQuestion>> {
        let outcome = match effect {
            picker::Effect::Submit => return self.pass_submit(by, view, key, before),
            picker::Effect::Stay => None,
            picker::Effect::Type => {
                self.editor.change(by).press(key);
                None
            }
            picker::Effect::StartWriting => {
                self.enter_box(by);
                None
            }
            picker::Effect::StopWriting => {
                if self.editor.mode() != Mode::Normal {
                    self.editor.change(by).press(&escape());
                }
                None
            }
            picker::Effect::Back => Some(Outcome::Questions(())),
            picker::Effect::Go(to) => Some(Outcome::Go((), to)),
        };
        self.gate.change(by).reset();
        outcome
    }

    /// Passes the submit of `key` through the gate. A submit that answers nothing, or that the
    /// gate holds back, leaves the pick as it was `before`.
    fn pass_submit(
        &mut self,
        by: &Keypress,
        view: &View,
        key: &KeyEvent,
        before: Pick,
    ) -> Option<Outcome<(), OnQuestion>> {
        let submit = if view.withdrawn == Some(Withdrawn::Holding) {
            OnQuestion::Submit {
                risk: Some("drafts a message from your answers".to_string()),
                leaves_out_own: false,
            }
        } else if view.is_submitted || view.form == Form::Review {
            OnQuestion::Submit {
                risk: None,
                leaves_out_own: false,
            }
        } else {
            let text = self.text();
            let chosen = self.pick.chosen(view.form, &text);
            if chosen.is_empty() {
                self.gate.change(by).reset();
                *self.pick.change(by) = before;
                self.is_empty_warned = true;
                return None;
            }
            let risk = (chosen.options.iter()).find_map(|index| {
                view.choices
                    .get(*index)
                    .and_then(|choice| choice.risk.clone())
            });
            OnQuestion::Submit {
                risk,
                leaves_out_own: self.pick.leaves_out(view.form, &text),
            }
        };
        let confirmed = self.gate.change(by).pass(key, None, submit);
        if confirmed.is_none() {
            *self.pick.change(by) = before;
        }
        confirmed.map(|confirmed| Outcome::Act((), confirmed))
    }

    /// Puts the box in insert mode, at the end of its text, as vi's `A` on the last line.
    fn enter_box(&mut self, by: &Keypress) {
        let text = self.text();
        self.editor.change(by).replace(&text);
    }

    /// Pastes `text` into the box, which the question view takes the cursor into first, on a
    /// question open to answers.
    fn paste(&mut self, by: &Keypress, text: &str) {
        self.gate.change(by).reset();
        *self.completion.change(by) = None;
        // The command line holds one line
        if let Some(line) = self.command_line.change(by) {
            line.paste(&text.replace(|c: char| c.is_control(), " "));
            return;
        }
        let view = match &lock(&self.shared).phase {
            Phase::Answering(Answering { view }) => Some(view.clone()),
            _ => None,
        };
        if let Some(view) = &view
            && (view.is_submitted || view.form == Form::Review || view.withdrawn.is_some())
        {
            return;
        }
        if view.is_some() && self.pick.cursor != Cursor::Writing {
            self.pick.change(by).start_writing();
            self.enter_box(by);
        }
        self.editor.change(by).paste(text);
    }

    /// Opens the text in the user's editor, and takes back what it saved, to add to or send.
    fn edit_in_editor(&mut self, by: &Keypress) -> Result<(), String> {
        let path = env::temp_dir().join(format!("claudio-{}.md", process::id()));
        fs::write(&path, self.text())
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        let status =
            match self.run_program(process::Command::new(&self.editor_command).arg(&path))? {
                Ok(status) => status,
                // The draft stays on the line, and the session goes on
                Err(error) => {
                    let _ = fs::remove_file(&path);
                    let error = format!("cannot run {}: {error}", self.editor_command);
                    return self.show_error(by, &error);
                }
            };
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        // The file goes with the draft, which the input line now holds
        let _ = fs::remove_file(&path);
        if status.success() {
            // Editors end a file with a line break, which the message does not have
            let text = text.strip_suffix('\n').unwrap_or(&text);
            self.editor.change(by).replace(text);
        }
        Ok(())
    }

    /// Shows the status of the session as it stands, at the bottom of the terminal's alternate
    /// screen, until the next key, which only closes it. The conversation stays as it was on the
    /// main screen, and its new lines wait for the status to close. A resize meanwhile moves the
    /// status to the new bottom.
    ///
    /// The status shows the session as it stands while it is open. Claude Code lists its MCP
    /// servers only once it loaded them, a second or so after it starts, and tells nothing as
    /// they connect, so the open status asks for them again.
    fn show_status(&mut self, by: &Keypress) -> Result<(), String> {
        let shared = Arc::clone(&self.shared);
        let to_claude = self.to_claude.clone();
        self.show_screen(
            by,
            Box::new(move |columns, rows| {
                let lines = {
                    let shared = lock(&shared);
                    status::lines(
                        &shared.facts,
                        shared.session_id.as_deref(),
                        shared.claude_code_version.as_deref(),
                        &shared.limits,
                        &shared.context,
                        Instant::now(),
                        SystemTime::now(),
                    )
                };
                status::screen_rows(&lines, columns, rows)
            }),
            Box::new(move || to_claude.send(&Command::GetMcpStatus)),
        )
    }

    /// Shows `error` on a screen of its own, like a program the input line runs, since it
    /// concerns the input line rather than the conversation. The error stays whole, wrapped onto
    /// as many rows as it takes. An error takes fewer rows than the screen has, as one of a
    /// program's or a file's does, and a longer one shows from where the screen's top cuts it.
    fn show_error(&mut self, by: &Keypress, error: &str) -> Result<(), String> {
        let error = error.to_string();
        self.show_screen(
            by,
            Box::new(move |columns, _| {
                let wrapped = wrap::wrap(&error, "", 0, None, columns.get());
                (wrapped.rows.iter())
                    .map(|row| ScreenRow::cut(&row.text, columns))
                    .collect()
            }),
            Box::new(|| Ok(())),
        )
    }

    /// Opens a screen of the input line's own, with the rows that `rows` lays out for the
    /// screen's columns and rows, at the bottom of the terminal's alternate screen, until the
    /// user's next key closes it. It is drawn again whenever its rows change, with what
    /// `refresh` asks Claude Code for, or with the screen's size. The conversation stays as it
    /// was on the main screen, which comes back once it closes.
    fn show_screen(
        &mut self,
        by: &Keypress,
        rows: ScreenRows,
        refresh: Refresh,
    ) -> Result<(), String> {
        // The question view is on the alternate screen already, and draws itself again after
        let mut out = Vec::new();
        if !self.in_view {
            put!(out, ENTER_ALTERNATE_SCREEN);
        }
        put!(out, HIDE_CURSOR);
        write_out(&out)?;
        *self.screen.change(by) = Some(Screen { rows, refresh });
        self.screen_drawn = ScreenDrawn::default();
        Ok(())
    }

    /// Takes the next step of the open screen: asks with its `refresh` as it opens and every
    /// `ASK_EVERY`, draws it when it changed, and closes it on the user's next key.
    fn step_screen(&mut self) -> Result<(), String> {
        let Some(screen) = &*self.screen else {
            return Ok(());
        };
        let drawn = &mut self.screen_drawn;
        if drawn.asked_at.is_none_or(|at| at.elapsed() >= ASK_EVERY) {
            (screen.refresh)()?;
            drawn.asked_at = Some(Instant::now());
        }
        let (width, height) = (self.layout.width, self.layout.height);
        let columns = NonZeroUsize::new(usize::from(width)).unwrap_or(NonZeroUsize::MIN);
        let shown: Vec<String> = ((screen.rows)(columns, usize::from(height)).iter())
            .map(ScreenRow::to_terminal)
            .collect();
        let top = height.saturating_sub(u16::try_from(shown.len()).unwrap_or(u16::MAX));
        let mut frame = Vec::new();
        put!(frame, CLEAR_SCREEN, move_to(0, top));
        frame.extend(shown.join("\r\n").as_bytes());
        if frame != drawn.drawn {
            write_out(&frame)?;
            drawn.drawn = frame;
        }
        if !self.poll_event()? {
            return Ok(());
        }
        let arrived =
            Arrived::read(&mut self.events).map_err(|error| cannot_read_terminal(&error))?;
        arrived.act(|event, by| match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => self.close_screen(by),
            Event::WindowResized(size) => {
                self.resize(size.cols, size.rows);
                Ok(())
            }
            _ => Ok(()),
        })
    }

    /// Closes the open screen, and shows again what it covered.
    fn close_screen(&mut self, by: &Keypress) -> Result<(), String> {
        *self.screen.change(by) = None;
        let mut out = Vec::new();
        if !self.in_view {
            put!(out, LEAVE_ALTERNATE_SCREEN);
        }
        write_out(&out)?;
        self.draw()
    }

    /// Shows the full view in less, from its end, where `F` follows the lines that keep coming
    /// until Ctrl+C, or from the request the question view shows, which reads in full there
    /// with less's own keys and then answers on `q`. The request's line shows a quarter down the
    /// screen, under what led to it, and the prompt names the view, rather than the path of its
    /// temporary file, in each of less's three prompts, which `LESS` may pick. less keeps the
    /// colors, draws on a screen of its own, which leaves the conversation's rows as they were,
    /// and stays open on a view shorter than a screen, whatever `LESS` says. It reads the file as
    /// the UTF-8 the output writes, whatever the locale. Each of these takes a flag of less's own,
    /// which another pager has no use for, so the view runs less whatever `PAGER` says.
    fn show_full_view(&mut self, by: &Keypress) -> Result<(), String> {
        let start = match &lock(&self.shared).phase {
            Phase::Answering(Answering { view }) => format!("+{}g", view.full_view_line),
            _ => "+G".to_string(),
        };
        let status = self.run_program(
            process::Command::new("less")
                .args(["-R", "-+X", "-+F", "-j.25", &start])
                .args(["s", "m", "M"].map(|style| format!("-P{style}full view?e (END).")))
                .env("LESSCHARSET", "utf-8")
                .arg(&self.full_view),
        )?;
        match status {
            Ok(_) => Ok(()),
            Err(error) => self.show_error(by, &format!("cannot show the full view: {error}")),
        }
    }

    /// Runs `command` in the terminal, handed over with paste mode off and the cursor in the
    /// user's own shape. Paste mode comes back on once the command ends. Writing to the terminal
    /// fails the outer result, and running the command the inner one.
    fn run_program(
        &self,
        command: &mut process::Command,
    ) -> Result<io::Result<ExitStatus>, String> {
        let mut out = Vec::new();
        put!(
            out,
            DISABLE_BRACKETED_PASTE,
            cursor_style(CursorStyle::Default)
        );
        write_out(&out)?;
        let status = run_in_terminal(self.original_settings, command);
        log::record(&Record::Program {
            command,
            status: &status,
        });
        let mut out = Vec::new();
        // A program that draws on the alternate screen leaves it as it ends
        if self.in_view {
            put!(out, ENTER_ALTERNATE_SCREEN);
        }
        put!(out, ENABLE_BRACKETED_PASTE);
        write_out(&out)?;
        Ok(status)
    }

    /// Takes the conversation's new text, and draws the frame that prints it, once the main
    /// screen shows.
    fn print_output(&mut self) -> Result<(), String> {
        let text = lock(&self.shared).output.take_text();
        if text.is_empty() {
            return Ok(());
        }
        self.pending.append(text);
        if self.in_view {
            return Ok(());
        }
        self.draw()
    }

    /// Draws the screen the user is on: the question view, or the main screen.
    fn draw(&mut self) -> Result<(), String> {
        self.label = self.make_label();
        let view = match &lock(&self.shared).phase {
            Phase::Answering(Answering { view }) if self.in_view => Some(view.clone()),
            _ => None,
        };
        match view {
            Some(view) => self.draw_view(&view),
            None => self.draw_main(),
        }
    }

    /// Draws a frame of the main screen. It climbs back to the first live row and erases from
    /// there down, prints the conversation's whole lines that wait, then draws the live rows,
    /// each as a line of its own, as `climb` needs: the line Claude still writes, the label row
    /// and the box. Each is a `ScreenRow`, so the live rows take as many rows of the terminal as
    /// the layout gives them, and never push the screen's top into the scrollback. Last, it climbs
    /// from the end of the last live row to the cursor's row, and moves along it to the cursor.
    /// No step names a row by its number, so the frame lands where it should even when a resize
    /// reaches the terminal first.
    fn draw_main(&mut self) -> Result<(), String> {
        let layout = self.layout;
        let mut out = Vec::new();
        out.extend(BEGIN_FRAME.as_bytes());
        put!(out, HIDE_CURSOR);
        climb::write(
            &mut out,
            self.climb,
            self.drawn.lines_above_cursor,
            self.drawn.width,
        );
        out.extend(climb::ERASE_DOWN.as_bytes());
        // Each whole line ends with its line break, so the live rows start on a line of their own
        let shows_conversation = layout.shows_conversation();
        if shows_conversation {
            for line in self.pending.take_ended() {
                out.extend(line.to_terminal().as_bytes());
                out.extend(b"\r\n");
            }
        }
        let columns = self.columns();
        // Once the session ends, it takes no text, so the box goes, and the cursor and the mode's
        // letter with it
        let takes_text = lock(&self.shared).phase.takes_text();
        let label_row = (layout.label_rows > 0).then(|| self.label_row(takes_text));
        let label_height = usize::from(label_row.is_some());
        let input_rows = if takes_text { layout.input_rows } else { 0 };
        // The command line takes the box's last rows, as many as it fills, and the message keeps
        // the rows above it
        let command = (self.command_line.as_ref())
            .filter(|_| takes_text)
            .map(|line| {
                command_rows(
                    &line.text(),
                    line.cursor(),
                    columns,
                    usize::from(input_rows),
                )
            });
        let command_height = command.as_ref().map_or(0, |(rows, ..)| rows.len());
        let message_rows = input_rows - u16::try_from(command_height).unwrap_or(0);
        let (mut box_rows, cursor_row_in_box, cursor_column_in_box) = if message_rows > 0 {
            self.box_rows(message_rows)
        } else {
            (Vec::new(), 0, 0)
        };
        let message_height = box_rows.len();
        let (cursor_row_in_box, cursor_column_in_box) = match command {
            Some((rows, row, column)) => {
                box_rows.extend(rows);
                (message_height + row, column)
            }
            None => (cursor_row_in_box, cursor_column_in_box),
        };
        let open_rows = if shows_conversation && self.stream == Stream::Chunk {
            let room = usize::from(layout.height).saturating_sub(label_height + box_rows.len());
            open_line_rows(self.pending.open(), columns, room)
        } else {
            Vec::new()
        };
        let to_u16 = |index: usize| u16::try_from(index).unwrap_or(u16::MAX);
        // The next frame climbs from the cursor's row, so with no box the hidden cursor stays on
        // the last live row
        let (cursor_line, cursor_column) = if takes_text {
            let line = open_rows.len() + label_height + cursor_row_in_box;
            (line, cursor_column_in_box)
        } else {
            let live_rows = open_rows.len() + label_height + box_rows.len();
            (live_rows.saturating_sub(1), 0)
        };
        let open_count = open_rows.len();
        let box_count = box_rows.len();
        let lines: Vec<ScreenRow> = (open_rows.into_iter())
            .chain(label_row)
            .chain(box_rows)
            .collect();
        let mut text: Vec<String> = lines.iter().map(ScreenRow::to_terminal).collect();
        mark_prompt(&mut text, open_count, label_height, box_count);
        out.extend(text.join("\r\n").as_bytes());
        let lines_below_cursor = lines.len().saturating_sub(cursor_line + 1);
        climb::write(
            &mut out,
            self.climb,
            to_u16(lines_below_cursor),
            layout.width,
        );
        if cursor_column > 0 {
            put!(out, Csi::Cursor(CsiCursor::Right(u32::from(cursor_column))));
        }
        self.drawn = Drawn {
            lines_above_cursor: to_u16(cursor_line),
            width: layout.width,
        };
        if takes_text {
            put!(out, cursor_style(self.cursor_shape()), SHOW_CURSOR);
        }
        out.extend(END_FRAME.as_bytes());
        write_out(&out)
    }

    /// Draws the question view on the alternate screen, which has no scrollback and keeps its
    /// rows as they are on a resize, so it places its parts at fixed rows: the question above the
    /// label row, the options between the label row and the box, where the options' pointer
    /// stands for the cursor while it is on them, and the box at the bottom.
    fn draw_view(&mut self, view: &View) -> Result<(), String> {
        let layout = self.layout;
        let mut out = Vec::new();
        out.extend(BEGIN_FRAME.as_bytes());
        put!(out, HIDE_CURSOR);
        let rows = ViewRows::new(layout.height, self.input_rows.get(), view.choices.len());
        self.draw_question(&mut out, view, rows);
        if layout.label_rows > 0 {
            put_bar_line(&mut out, rows.label, self.question_label_row(view));
        }
        let (box_rows, cursor_row_in_box, cursor_column) = self.box_rows(rows.box_rows);
        for (row, line) in (rows.box_top..layout.height).zip(&box_rows) {
            put_line(&mut out, row, line);
        }
        // The cursor shows only while the user writes in the box
        if self.pick.cursor == Cursor::Writing && !view.is_submitted {
            let row = (rows.box_top + u16::try_from(cursor_row_in_box).unwrap_or(u16::MAX))
                .min(layout.height.saturating_sub(1));
            put!(
                out,
                move_to(cursor_column, row),
                cursor_style(self.cursor_shape()),
                SHOW_CURSOR
            );
        }
        out.extend(END_FRAME.as_bytes());
        write_out(&out)
    }

    /// The box's rows, on the bar, with the row and the column of the cursor among them. The box
    /// scrolls as little as keeps the cursor in it, and shows no empty rows below the text that
    /// the text above could fill. It takes `rows` rows.
    fn box_rows(&mut self, rows: u16) -> (Vec<ScreenRow>, usize, u16) {
        let columns = self.columns();
        let wrapped = wrap::wrap(
            &self.text(),
            &self.editor.suggested(),
            self.editor.cursor(),
            self.editor.selection(),
            usize::from(self.layout.width),
        );
        let to_u16 = |index: usize| u16::try_from(index).unwrap_or(u16::MAX);
        let cursor_y = to_u16(wrapped.cursor_row);
        let used_rows = to_u16(wrapped.rows.len());
        self.scroll = self
            .scroll
            .min(used_rows.max(cursor_y + 1).saturating_sub(rows))
            .min(cursor_y)
            .max((cursor_y + 1).saturating_sub(rows));
        let lines = (0..rows)
            .map(|y| {
                let row = wrapped.rows.get(usize::from(self.scroll + y));
                box_line(row.map(|row| &row.text), columns)
            })
            .collect();
        (
            lines,
            usize::from(cursor_y - self.scroll),
            to_u16(wrapped.cursor_column),
        )
    }

    /// The cursor's shape: a bar to insert text, as in the command line, and a block for vi's
    /// other modes.
    fn cursor_shape(&self) -> CursorStyle {
        match self.editor.mode() {
            _ if self.command_line.is_some() => CursorStyle::SteadyBar,
            Mode::Insert => CursorStyle::SteadyBar,
            Mode::Normal | Mode::Visual | Mode::VisualLine => CursorStyle::SteadyBlock,
        }
    }

    /// The label row: the label, and at its end where the keys go, on the bar, in one row, laid
    /// out by `MainLabel`, so a half-typed command moves nothing.
    fn label_row(&self, takes_text: bool) -> ScreenRow {
        let columns = self.columns();
        let key_state = takes_text.then(|| self.key_state());
        MainLabel::new(columns)
            .row(&self.label, key_state.as_ref())
            .on(YOURS)
    }

    /// The question view's label row: the label, and at its end the progress through the batch
    /// and the requests and where the keys go, while the cursor is in the box, laid out by
    /// `QuestionLabel`, so no part moves when another changes.
    fn question_label_row(&self, view: &View) -> ScreenRow {
        let progress = Progress {
            questions: names(
                &view.progress,
                view.index,
                question_name,
                picker::QUESTION_KEYS.len(),
            ),
            requests: request_names(view),
            key_state: (self.pick.cursor == Cursor::Writing).then(|| self.key_state()),
        };
        QuestionLabel::new(self.columns(), QUESTION_LABEL_COLUMNS).row(&self.label, &progress)
    }

    /// Where the keys go, for the label row's right end: the keys of a half-typed vi command,
    /// where vim's `showcmd` shows them, then a letter for the mode, the box's vi mode or the
    /// command line, which takes the keys from the box while it is open: `N` for normal, `I` for
    /// insert, `V` for both visual modes and `C` for the command line, as vim's status lines show
    /// its command-line mode among the others, but in one letter like the label row's other
    /// indicators. The letter takes the edge, so it stays in place, and the keys fill their
    /// columns from their start, so none moves as the next comes. The letter tells the mode
    /// in a character where the cursor's shape alone did not, which some terminals do not show.
    fn key_state(&self) -> KeyState {
        let mode = match self.editor.mode() {
            _ if self.command_line.is_some() => 'C',
            Mode::Normal => 'N',
            Mode::Insert => 'I',
            Mode::Visual | Mode::VisualLine => 'V',
        };
        KeyState {
            pending: self.editor.pending(),
            mode,
        }
    }

    /// The screen's width.
    fn columns(&self) -> NonZeroUsize {
        NonZeroUsize::new(usize::from(self.layout.width)).unwrap_or(NonZeroUsize::MIN)
    }

    /// Draws the question of `view` in `rows`: the stack of the request's title and the block
    /// under it, right above the label row, and below the label row the options, on the bar,
    /// and the user's own answer right above the box. On a question whose options have previews,
    /// the block's last field is the preview of the option the cursor is on, quoted by a bar in
    /// its margin with the option's key in front of its first row, so only the preview changes as
    /// the cursor moves. Each option and preview line takes one row, and loses its end to `…`
    /// when it is wider than the screen, since a line that wrapped would push the rows below it
    /// out of place. When there are more options than rows, they scroll to keep the cursor in view.
    fn draw_question(&self, out: &mut Vec<u8>, view: &View, rows: ViewRows) {
        put!(out, CLEAR_SCREEN);
        let columns = self.columns();
        let mut fields = view.fields.clone();
        // A withdrawn request is grey, except for the title's mark, since nothing on it answers
        if is_inert(view) {
            for field in &mut fields {
                field.tone = Tone::Note;
            }
        }
        if let Some(preview) = picker::preview(&view.choices, &self.pick) {
            fields.push(Field {
                mark: Mark::Quote(preview.key),
                value: preview.markdown,
                is_path: false,
                tone: Tone::Plain,
                rows: BLOCK_ROWS - PREVIEWED_QUESTION_ROWS,
            });
        }
        let place = request_place(view);
        let title = Title {
            kind: &view.title,
            mark: title_mark(view),
            place: place.as_deref(),
        };
        let stack = stack_lines(&title, &fields, usize::from(rows.stack), columns);
        for (row, line) in (rows.stack_top..).zip(stack) {
            put_line(out, row, &line);
        }
        let submitted = view
            .is_submitted
            .then(|| self.pick.chosen(view.form, &self.text()));
        let (mut options, mut own) = picker::lines(
            &view.choices,
            &view.own_label,
            view.form,
            &self.pick,
            submitted.as_ref(),
        );
        if is_inert(view) {
            let grey = |line: &Line| Line::from(Span::new(line.text(), SUBDUED_ON_BAR));
            options = options.iter().map(grey).collect();
            own = grey(&own);
        }
        // The first option shown: the first, or else as few after it as keeps the cursor in view
        let shown_rows = usize::from(rows.option_rows);
        let first = match self.pick.cursor {
            Cursor::Option(index) => (index + 1).saturating_sub(shown_rows),
            Cursor::Own | Cursor::Writing => 0,
        };
        // The rows the options leave empty stay on the bar, above the user's own answer
        let mut options = options.iter().skip(first);
        for row in rows.options..rows.own {
            let line = options
                .next()
                .map_or_else(ScreenRow::empty, |line| ScreenRow::cut(line, columns));
            put_bar_line(out, row, line);
        }
        put_bar_line(out, rows.own, ScreenRow::cut(&own, columns));
    }

    /// Lays the screen out for its new size, which the frame after it draws. The main screen
    /// needs nothing else, since a frame finds the live rows wherever the resize moved them.
    fn resize(&mut self, width: u16, height: u16) {
        self.layout = Layout::new(width, height, self.input_rows);
    }

    /// What the label row says while a key waits for its second press, in the color of a
    /// warning.
    fn confirmation(&self) -> Option<Span> {
        (self.armed_hint()).map(|hint| Span::new(hint.to_string(), ATTENTION))
    }

    /// What the label row says on the question screen, after the request's label: a key that
    /// waits for its second press, a warning, or what the keys do.
    fn answering_hint(&self, view: &View) -> Line {
        if let Some(confirmation) = self.confirmation() {
            Line::from(confirmation)
        } else if let Some(settled) = view.settled {
            Line::from(Span::new(settled.word(), settled_color(settled)))
        } else if let Some(withdrawn) = &view.withdrawn {
            let discards = Hint::new(SessionKey::Stop.key(), "discards").to_string();
            let enter = |what: &str| Hint::new(TextKey::Enter.key(), what).to_string();
            let keys = match withdrawn {
                Withdrawn::Empty => discards,
                Withdrawn::Holding => parts(&[enter("drafts a message"), discards]),
                // The title says it is withdrawn, and the label row needs the room for the keys
                Withdrawn::Reviewing => {
                    let keys = ["Space unticks".to_string(), enter("drafts it"), discards];
                    return Line::from(Span::new(parts(&keys), SUBDUED_ON_BAR));
                }
            };
            Line::from([
                Span::new("withdrawn", ATTENTION),
                Span::new(format!("{PART}{keys}"), SUBDUED_ON_BAR),
            ])
        } else if self.is_empty_warned {
            let text = match view.form {
                Form::One => with_hint("write your answer", &picker::GO_BACK),
                _ => "Space ticks one or more".to_string(),
            };
            Line::from(Span::new(text, ATTENTION))
        } else if view.is_submitted {
            let edit = Hint::new(TextKey::Enter.key(), "edits");
            Line::from([
                Span::new("submitted", DONE_OR_ADDED),
                Span::new(format!("{PART}{edit}"), SUBDUED_ON_BAR),
            ])
        } else {
            let hint = picker::hint(
                view.form,
                &self.pick,
                view.choices.len(),
                view.sends_at_once,
            );
            Line::from(Span::new(hint, SUBDUED_ON_BAR))
        }
    }

    /// The label row: for a message and at the end, `››` with the budgets, then the activity,
    /// as `main_label` lays them out, and for an answer, the question.
    fn make_label(&self) -> Line {
        let shared = lock(&self.shared);
        match &shared.phase {
            Phase::Writing(_) => {
                let held = shared.is_clear_pending().then(|| Held {
                    action: HeldAction::Clear,
                    wait: wait(&shared),
                });
                self.main_label(&shared, held)
            }
            Phase::Answering(Answering { view }) => {
                let hint = self.answering_hint(view);
                Line::from([
                    user_marks(),
                    " ".into(),
                    Span::new(header(&view.label), STRONG),
                    Span::new(GROUP, SUBDUED_ON_BAR),
                ])
                .with_line(hint)
            }
            Phase::Ending(Ending) => {
                let held = Held {
                    action: HeldAction::End,
                    wait: wait(&shared),
                };
                self.main_label(&shared, Some(held))
            }
        }
    }

    /// The main screen's label row: the budgets, then the activity, each a group set apart by
    /// `│`, since items close together read as one. Within a group, what needs the user goes
    /// first, and among the budgets the narrowest, since attention leans left. What holds for the
    /// whole session is on the left, and what holds for the moment, like where the keys go, at
    /// the right end. Each indicator keeps a fixed width, one character for a count, and text of
    /// varying width goes last, so a change moves nothing the eye learned to find. The budgets
    /// are the context's level, marked and red on a cold cache, and the levels of the plan's
    /// usage limits. The activity is the subagents that run and the tasks that run in the
    /// background, and then what the session waits on, the user or Claude, so the user always
    /// sees whether it is their turn. The counts of subagents and tasks always show, even at
    /// none, in a fixed slot: a task like a server can run for the whole session, and its count
    /// then stays two grey characters, where text at the row's end would spell it out on every
    /// row.
    /// Ref: <https://www.nngroup.com/articles/gestalt-proximity/>
    /// Ref: <https://www.nngroup.com/articles/visibility-system-status/>
    /// Ref: <https://www.nngroup.com/articles/horizontal-attention-leans-left/>
    /// Ref: <https://code.visualstudio.com/api/ux-guidelines/status-bar>, which puts what holds
    /// for the workspace on the left and what holds for the moment on the right
    /// Ref: <https://web.dev/articles/cls>, which counts a layout shift only when "existing
    /// elements change their start position"
    fn main_label(&self, shared: &Shared, held: Option<Held>) -> Line {
        let (now, wall_now) = (Instant::now(), SystemTime::now());
        let level = shared.context.level();
        let is_cold = shared.context.is_cold(now);
        // On a cold cache, the space in front of T becomes *, which shows the cold cache
        // without color and keeps the label's width
        let (cold_mark, level_color) = if is_cold {
            ("*", COLD_COLOR)
        } else {
            (" ", SUBDUED_ON_BAR)
        };
        let budgets = Line::from([
            Span::new(format!("{cold_mark}T{}", show_level(level)), level_color),
            " ".into(),
            limit_indicator('S', shared.limits.session(wall_now).map(limit_level)),
            " ".into(),
            limit_indicator('W', shared.limits.week(wall_now).map(limit_level)),
        ]);
        // A subagent counts in A alone, as it runs in the background or not
        let commands = (shared.work.listed().iter())
            .filter(|task| task.kind() == Kind::Command)
            .count();
        let activity = Line::from([
            running_indicator('A', shared.work.running_subagents(None)),
            " ".into(),
            running_indicator('B', commands + shared.background_shells.len()),
        ]);
        let waits_on = waits_on(
            shared.is_taking_back(),
            self.armed_hint(),
            held,
            self.asking.clone(),
            describe_work(
                &shared.output,
                &shared.work,
                shared.shell.as_deref(),
                shared.queued_ids().len(),
                shared.line.held(),
            ),
        );
        let label = Line::from(waits_on.marks())
            .with_line(budgets)
            .with(Span::new(GROUP, SUBDUED_ON_BAR))
            .with_line(activity)
            .with(Span::new(GROUP, SUBDUED_ON_BAR))
            .with(waits_on.span());
        // Until the user's next key, never for a set time, as docs/design.md tells
        if shared.is_withdrawal_late {
            label.with(Span::new(format!("{PART}already sent"), ATTENTION))
        } else {
            label
        }
    }
}

/// A screen of the input line's own, like the status, at the bottom of the terminal's alternate
/// screen, which shows until the user's next key.
struct Screen {
    rows: ScreenRows,
    refresh: Refresh,
}

/// Whether what the key that waits for its second press loses is still there, or went away
/// since, after which its next press is a first one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArmedLoss {
    Stays,
    Gone,
}

/// How the open screen was last drawn and asked for.
#[derive(Default)]
struct ScreenDrawn {
    /// When the screen last asked Claude Code with `refresh`, none before it first did.
    asked_at: Option<Instant>,
    /// What the screen shows, written again only when it changes.
    drawn: Vec<u8>,
}

impl Drop for InputLine {
    /// Gives the terminal back as it was, for a session that ended without closing the input
    /// line, on an error.
    fn drop(&mut self) {
        // The terminal is being left, with nowhere left to tell a failure
        let _ = self.close();
    }
}

/// Where the parts of the screen are, for a terminal of `width` and `height`.
#[derive(Clone, Copy)]
struct Layout {
    width: u16,
    height: u16,
    /// One for the label row, none on a screen of one row, which only the row typed in fits.
    label_rows: u16,
    input_rows: u16,
}

impl Layout {
    /// The layout of a screen `width` columns wide and `height` rows high, with an input box of
    /// `input_rows` rows when the screen has them.
    fn new(width: u16, height: u16, input_rows: NonZeroU16) -> Self {
        // A short screen keeps a row to type in first, then the label row, then the
        // conversation's rows, and takes the rest from the box
        let label_rows = u16::from(height >= 2);
        let input_rows = input_rows
            .get()
            .min(height.saturating_sub(MIN_CONVERSATION_ROWS + label_rows))
            .max(1);
        Layout {
            width: width.max(1),
            height,
            label_rows,
            input_rows,
        }
    }

    /// The rows above the lowest label row, where the conversation scrolls.
    fn conversation_rows(self) -> u16 {
        self.height
            .saturating_sub(self.input_rows + self.label_rows)
    }

    /// The row of the label once the conversation reaches the bottom of the terminal, with the
    /// box below it.
    fn lowest_label_row(self) -> u16 {
        self.conversation_rows()
    }

    /// Whether the conversation has the rows to scroll in. On a shorter screen its lines wait.
    fn shows_conversation(self) -> bool {
        self.conversation_rows() >= MIN_CONVERSATION_ROWS
    }
}

/// Where the last frame left the cursor among the live rows, which the next frame climbs from.
struct Drawn {
    /// The live rows above the cursor's.
    lines_above_cursor: u16,
    /// The screen's width then, which no live row was wider than.
    width: u16,
}

/// What starts the command line, a word rather than vim's lone `:`, so the row says what it holds
/// whatever the box holds, as Emacs's `M-x` does.
const COMMAND_PROMPT: &str = "command: ";

/// The command line's rows, on the bar, as vim's command line at the screen's bottom: the prompt
/// and the command `text` without its `/`, wrapped at `columns`, at most `rows` of them, those
/// around the `cursor`, with the row and the column of the cursor among them.
fn command_rows(
    text: &str,
    cursor: usize,
    columns: NonZeroUsize,
    rows: usize,
) -> (Vec<ScreenRow>, usize, u16) {
    let prompt_length = COMMAND_PROMPT.chars().count();
    let wrapped = wrap::wrap(
        &format!("{COMMAND_PROMPT}{text}"),
        "",
        prompt_length + cursor,
        None,
        columns.get(),
    );
    let rows = rows.min(wrapped.rows.len());
    let first = (wrapped.cursor_row + 1).saturating_sub(rows);
    let prompt = COMMAND_PROMPT.trim_end();
    let lines = wrapped.rows[first..first + rows]
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let text = if first + index == 0 {
                // The prompt starts the first row, before any character the user typed
                let rest = row.text.characters().skip(prompt.chars().count());
                Line::from(Span::new(prompt, MARK)).with_line(rest.collect())
            } else {
                row.text.clone()
            };
            ScreenRow::cut(&text, columns).on(YOURS)
        })
        .collect();
    (
        lines,
        wrapped.cursor_row - first,
        u16::try_from(wrapped.cursor_column).unwrap_or(u16::MAX),
    )
}

/// The rows of `open`, the line Claude still writes, as the terminal will wrap it on a screen
/// `width` wide once it ends, so it moves to the conversation as it shows. At most `room` rows
/// show: a taller line shows its end, after a row that says its start is cut, and shows whole
/// once it ends.
fn open_line_rows(open: &Line, columns: NonZeroUsize, room: usize) -> Vec<ScreenRow> {
    if open.is_empty() || room == 0 {
        return Vec::new();
    }
    let rows = terminal_rows(open, columns.get());
    let (cut, shown) = if rows.len() <= room {
        (None, &rows[..])
    } else {
        let cut = Line::from(Span::new("… its start shows once it ends", SUBDUED_ON_BAR));
        (Some(cut), &rows[rows.len() - (room - 1)..])
    };
    (cut.iter().chain(shown))
        .map(|row| ScreenRow::cut(row, columns))
        .collect()
}

/// The rows the terminal wraps `line` onto at `width` columns, each in the styles of its own
/// characters, so that printed on rows of their own they show as the line would. A character
/// too wide for the rest of a row starts the next row.
///
/// Assumes the terminal gives each character the width unicode-width gives it, and that the
/// line holds no tab, which moves the cursor to a tab stop. A character the terminal gives
/// another width, or a tab, ends a row elsewhere, which the terminal then wraps.
fn terminal_rows(line: &Line, width: usize) -> Vec<Line> {
    let width = width.max(1);
    let mut rows = vec![Line::default()];
    let mut column = 0;
    for (character, style) in line.characters() {
        let character_width = character.width().unwrap_or(0);
        if column + character_width > width && column > 0 {
            rows.push(Line::default());
            column = 0;
        }
        column += character_width;
        let row = rows.last_mut().expect("rows start with one");
        row.push(Span::new(character, style));
    }
    rows
}

/// Scrolls the whole screen up by `rows`, which sends its top rows to the scrollback.
fn scroll_screen(out: &mut Vec<u8>, layout: Layout, rows: u16) {
    put!(out, move_to(0, layout.height.saturating_sub(1)));
    for _ in 0..rows {
        out.extend(b"\n");
    }
}

pub(crate) fn write_out(out: &[u8]) -> Result<(), String> {
    let mut stdout = io::stdout();
    stdout
        .write_all(out)
        .and_then(|()| stdout.flush())
        .map_err(|error| format!("cannot write to the terminal: {error}"))
}

pub(crate) fn cannot_read_terminal(error: &io::Error) -> String {
    format!("cannot read the terminal: {error}")
}

/// A level, with ? for one not known yet.
fn show_level(level: Option<usize>) -> String {
    level.map_or_else(|| "?".to_string(), |level| level.to_string())
}

/// The letter of a usage limit and its level, in the level's color, so the color only repeats
/// what the level says.
fn limit_indicator(letter: char, level: Option<Level>) -> Span {
    let color = level.and_then(Level::color).unwrap_or(SUBDUED_ON_BAR);
    Span::new(
        format!("{letter}{}", show_level(level.map(Level::to_number))),
        color,
    )
}

/// The names of the requests that have a key, as for the questions of a batch, even for a
/// single request, so the part next to where the keys go is always there. The names are keys,
/// so a request after the fourth, which `}` reaches, shows none, and the title gives its place.
fn request_names(view: &View) -> Line {
    let keyed = view.requests.len().min(picker::REQUEST_KEYS.len());
    let name = |index| request_name(index).expect("a named request");
    let colors: Vec<Style> = (view.requests[..keyed].iter())
        .map(|standing| match standing {
            Standing::Open => SUBDUED_ON_BAR,
            Standing::Submitted => DONE_OR_ADDED,
            Standing::Withdrawn => ATTENTION,
            Standing::Settled(settled) => settled_color(*settled),
        })
        .collect();
    name_row(
        &colors,
        view.request_index,
        name,
        picker::REQUEST_KEYS.len(),
    )
}

/// Where Tab is among the commands that what the user typed on the command line starts.
struct Completion {
    typed: String,
    /// The index of the command the line shows among those `typed` starts, none for `typed`.
    shown: Option<usize>,
}

/// The match after `shown` among `count`, or the one before it for `is_backward`, with none,
/// the text the user typed, between the last and the first, so the user can get back to it.
fn next_match(shown: Option<usize>, count: usize, is_backward: bool) -> Option<usize> {
    match (shown, is_backward) {
        (None, false) => Some(0),
        (None, true) => count.checked_sub(1),
        (Some(index), false) => Some(index + 1).filter(|&next| next < count),
        (Some(index), true) => index.checked_sub(1),
    }
}

/// A row of the box, on the bar: a row of the text, or past the text's end, a dim `~`, as vim
/// marks the rows past a buffer's end, so an empty line of the text shows apart from no line.
fn box_line(text: Option<&Line>, columns: NonZeroUsize) -> ScreenRow {
    let text = text.map_or_else(|| Line::from(Span::new("~", SUBDUED_ON_BAR)), Line::clone);
    ScreenRow::cut(&text, columns).on(YOURS)
}

/// The place of the request shown among those that wait, like `2/7`, when more than one waits,
/// each number counted up to 9 and then +, like `2/+` and `+/+`, so the place
/// always takes 3 columns. It goes in the title rather than on the label row, which shows only
/// names that are keys, and no key reaches a place.
fn request_place(view: &View) -> Option<String> {
    let count = view.requests.len();
    (count > 1).then(|| {
        let shown = show_count(view.request_index + 1);
        format!("{shown}/{}", show_count(count))
    })
}

/// The names of the items of one level of the question view, like the questions of a batch:
/// each item's name, which is its key, green once `done`, with the one `shown` in reverse video.
/// A withdrawn request's name is orange, as [`request_names`] colors it.
/// Letters keep the marks the same size, and set them apart from the options' numbers. A dim
/// `EMPTY` stands for each name of the `room` the level has that it lacks, like `a s - -`, so the
/// level shows how much room it has, in the columns it always takes. A level of one item has
/// nothing to move to, so it shows no names, nor marks.
fn names(done: &[bool], shown: usize, name: fn(usize) -> char, room: usize) -> Option<Line> {
    let colors: Vec<Style> = (done.iter())
        .map(|&is_done| {
            if is_done {
                DONE_OR_ADDED
            } else {
                SUBDUED_ON_BAR
            }
        })
        .collect();
    (done.len() > 1).then(|| name_row(&colors, shown, name, room))
}

/// The names of items in `colors`, as `names` shows them, however many they are.
fn name_row(colors: &[Style], shown: usize, name: fn(usize) -> char, room: usize) -> Line {
    let empty = (colors.len()..room).map(|_| Span::new(EMPTY, SUBDUED_ON_BAR));
    let names = colors.iter().enumerate().map(|(index, &color)| {
        let style = if index == shown {
            color.reversed()
        } else {
            color
        };
        Span::new(name(index), style)
    });
    let mut row = Line::default();
    for (index, item) in names.chain(empty).enumerate() {
        if index > 0 {
            row.push(Span::new(" ", SUBDUED_ON_BAR));
        }
        row.push(item);
    }
    row
}

/// The letter of what runs and how many run, as `show_count` shows it, with `EMPTY` for none, as
/// financial reports print a zero, so a count of some stands out by its shape from none. It is in
/// the bar's grey however many run, since what runs needs nothing from the user. A level keeps
/// its 0, as `show_level` shows it, since a level of 0 is a reading on its scale, where a count
/// of none is the absence of what it counts.
/// Ref: <https://learn.microsoft.com/en-us/archive/blogs/dynamics_financial_reporting/displaying-zeros-as-dashes-in-management-reporter>
fn running_indicator(letter: char, count: usize) -> Span {
    let count = if count == 0 {
        EMPTY.to_string()
    } else {
        show_count(count)
    };
    Span::new(format!("{letter}{count}"), SUBDUED_ON_BAR)
}

/// What the session waits on, which the label row names at its end, so its width varies at the
/// row's end and moves nothing else. The row names one item, the first of the variants that
/// holds, in their order: the user's own action, since it is tied to what they just did, then
/// their answer, which Claude waits for, then Claude. The order between the action and the
/// answer is claudio's own. The row starts with the marks of whose turn it is, in a fixed place,
/// so the text at its end stays in the bar's grey, except what waits on the user.
/// Ref: <https://www.nngroup.com/articles/indicators-validations-notifications/>, whose
/// validations are "tied to a user's action or input" and whose action-required notifications
/// "are often urgent"
/// Ref: <https://code.visualstudio.com/api/ux-guidelines/status-bar>, which asks not to "Add more
/// than one item (unless necessary)"
/// Ref: <https://developer.dynatrace.com/design/status-and-health>, whose indicators pair a
/// shape with a label that "doesn't usually adopt the indicator color to prevent visual overload"
#[derive(Debug, PartialEq)]
enum WaitsOn<'a> {
    /// Ctrl+Q, for Claude Code to drop what it popped, while the keys wait.
    Pop,
    /// A key that waits for its second press.
    SecondPress(Hint<'a>),
    /// A clear or the end that waits for Claude's work.
    Held(Held),
    /// The oldest request of Claude's that waits.
    Request(Asking),
    /// What Claude does, like `running Bash #03`.
    Work(String),
    /// The user's next message.
    Idle,
}

impl WaitsOn<'_> {
    /// Whether the next move is the user's. A held action waits on the user only while its wait
    /// may never end without the user's key.
    fn is_yours(&self) -> bool {
        match self {
            WaitsOn::SecondPress(_) | WaitsOn::Request(_) | WaitsOn::Idle => true,
            WaitsOn::Held(held) => held.wait.may_never_end(),
            WaitsOn::Pop | WaitsOn::Work(_) => false,
        }
    }

    /// The marks of whose turn it is: `user_marks` once the next move is the user's, as a shell
    /// shows its prompt once it can read a command, and `claude_marks` while Claude works.
    /// Ref: <https://man7.org/linux/man-pages/man1/bash.1.html#PROMPTING>: bash "displays the
    /// primary prompt PS1 when it is ready to read a command"
    fn marks(&self) -> Span {
        if self.is_yours() {
            user_marks()
        } else {
            claude_marks()
        }
    }

    /// The text, a verb first and what varies, like a tool's name, last, then, when it waits on
    /// the user, the key that moves it on. The user's own action is in the color of a warning,
    /// since only the user finishes it, and a request in `AWAITS_YOU`.
    fn span(self) -> Span {
        let style = match &self {
            WaitsOn::Request(_) => AWAITS_YOU,
            WaitsOn::SecondPress(_) | WaitsOn::Held(_) if self.is_yours() => ATTENTION,
            WaitsOn::Pop
            | WaitsOn::SecondPress(_)
            | WaitsOn::Held(_)
            | WaitsOn::Work(_)
            | WaitsOn::Idle => SUBDUED_ON_BAR,
        };
        let stops = Hint::new(SessionKey::Stop.key(), "stops");
        let opens = Hint::new(SessionKey::Questions.key(), "opens");
        let text = match self {
            WaitsOn::Pop => with_hint("pop waits for Claude Code", &stops),
            WaitsOn::SecondPress(hint) => hint.to_string(),
            WaitsOn::Held(held) => with_hint(&held.text(), &stops),
            WaitsOn::Request(Asking { text, more: 0 }) => with_hint(&text, &opens),
            WaitsOn::Request(Asking { text, more }) => {
                parts(&[text, format!("{more} more"), opens.to_string()])
            }
            WaitsOn::Work(text) => text,
            WaitsOn::Idle => "idle".to_string(),
        };
        Span::new(text, style)
    }
}

/// The oldest request of Claude's that waits, as its text, like `asking to run Bash`, and how
/// many more wait after it.
#[derive(Clone, Debug, PartialEq)]
struct Asking {
    text: String,
    more: usize,
}

/// An action of the user's, a clear or the end, that waits for Claude's work, `wait`, before it
/// goes through.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
    action: HeldAction,
    wait: Wait,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum HeldAction {
    Clear,
    End,
}

impl Held {
    /// What the action waits for, like `clear waits for background tasks`. B and A count the
    /// tasks, so the text holds no count and keeps its width.
    fn text(self) -> String {
        let action = match self.action {
            HeldAction::Clear => "clear",
            HeldAction::End => "end",
        };
        let work = self.wait.work().unwrap_or("Claude Code");
        format!("{action} waits for {work}")
    }
}

/// What the session waits on: the first of `WaitsOn`'s variants that holds, in their order. A
/// key that waits for its second press, `second_press`, comes before a `held` action, since the
/// key is the user's latest. `asking` is the oldest request that waits, and `work` what Claude
/// does, none while it is idle.
fn waits_on(
    is_taking_back: bool,
    second_press: Option<Hint<'_>>,
    held: Option<Held>,
    asking: Option<Asking>,
    work: Option<String>,
) -> WaitsOn<'_> {
    (is_taking_back.then_some(WaitsOn::Pop))
        .or_else(|| second_press.map(WaitsOn::SecondPress))
        .or_else(|| held.map(WaitsOn::Held))
        .or_else(|| asking.map(WaitsOn::Request))
        .or_else(|| work.map(WaitsOn::Work))
        .unwrap_or(WaitsOn::Idle)
}

/// A count up to 9, and + for more, which keeps one character for the count, so the label's
/// width stays.
fn show_count(count: usize) -> String {
    if count > 9 {
        "+".to_string()
    } else {
        count.to_string()
    }
}

/// The columns a field's name takes at most, cut at its end when longer.
const NAME_WIDTH: usize = 10;

/// The columns of a field's name, the `:` and the space after it, so that every value shown by
/// name starts in the same column.
const NAME_COLUMNS: usize = NAME_WIDTH + ": ".len();

/// The columns of a question's header, as Claude Code limits it, which a call's tool takes too.
/// Ref: `AskUserQuestionInput` in `sdk-tools.d.ts` of the npm package
/// @anthropic-ai/claude-agent-sdk, which asks Claude for a header of at most 12 characters
const HEADER_COLUMNS: usize = 12;

/// The columns the question view's label row keeps for its label before the right end gives up
/// parts: the marks, the header, and the start of the hint after it.
const QUESTION_LABEL_COLUMNS: usize = 3 + HEADER_COLUMNS + 3 + 12;

/// `label`, a question's header or a call's tool, in `HEADER_COLUMNS` columns: padded when
/// shorter, and cut at its end when longer, since Claude can write a longer one, so the hint
/// after it starts in the same column on every request.
fn header(label: &str) -> String {
    let columns = NonZeroUsize::new(HEADER_COLUMNS).unwrap_or(NonZeroUsize::MIN);
    let label = cut(&Line::from(label), columns);
    let pad = " ".repeat(HEADER_COLUMNS.saturating_sub(label.width()));
    format!("{}{pad}", label.text())
}

/// The columns a field's mark takes in front of its value: 2 for a sign, `NAME_COLUMNS` for a
/// name, none for no mark, and for a quote, whose lines are cut rather than wrapped, its margin.
fn mark_columns(mark: &Mark) -> usize {
    match mark {
        Mark::None => 0,
        Mark::Quote(key) => quote_margin(key.as_deref(), true).1,
        Mark::Sign { .. } => 2,
        Mark::Name(_) => NAME_COLUMNS,
    }
}

/// The title above a request: its kind, and its place among the requests that wait, when more
/// than one waits.
struct Title<'a> {
    kind: &'a str,
    /// The word after the kind, as [`title_mark`] gives it.
    mark: Option<Span>,
    place: Option<&'a str>,
}

/// Whether the view shows a request whose options answer nothing: a settled one, or a withdrawn
/// one on every screen of it but the review of what it holds.
fn is_inert(view: &View) -> bool {
    view.settled.is_some() || matches!(view.withdrawn, Some(Withdrawn::Empty | Withdrawn::Holding))
}

/// The word after the kind in the title of a request that no longer waits as it arrived, in the
/// color its key has: how the user settled it, or that Claude Code withdrew it.
fn title_mark(view: &View) -> Option<Span> {
    match (view.settled, &view.withdrawn) {
        (Some(settled), _) => Some(Span::new(settled.word(), settled_color(settled))),
        (None, Some(_)) => Some(Span::new("withdrawn", ATTENTION)),
        (None, None) => None,
    }
}

/// The color of a settled request: green for an answer that went on, to Claude or to the box,
/// and red for one that went nowhere.
fn settled_color(settled: Settled) -> Style {
    match settled {
        Settled::Answered | Settled::Drafted => DONE_OR_ADDED,
        Settled::Refused | Settled::Discarded => FAILED_OR_REMOVED,
    }
}

/// A title across a screen `width` wide: the kind between two dashes, then dashes, then the
/// place between two dashes at the edge, as fzf labels its preview window. A screen too narrow
/// for both whole keeps the kind alone.
fn title_line(title: &Title, width: NonZeroUsize) -> Line {
    let frame = "──  ".width();
    let mut kind = Line::from(Span::new(title.kind, STRONG));
    if let Some(mark) = &title.mark {
        kind.push(Span::new(" · ", SUBDUED));
        kind.push(mark.clone());
    }
    let end = (title.place)
        .map(|place| format!(" {place} ──"))
        .filter(|end| frame + kind.width() + end.width() < width.get())
        .unwrap_or_default();
    let room = width.get().saturating_sub(frame + end.width());
    let room = NonZeroUsize::new(room).unwrap_or(NonZeroUsize::MIN);
    let kind = cut(&kind, room);
    let fill = "─".repeat(
        width
            .get()
            .saturating_sub(frame + kind.width() + end.width()),
    );
    Line::from(Span::new("── ", SUBDUED))
        .with_line(kind)
        .with(Span::new(format!(" {fill}{end}"), SUBDUED))
}

/// The rows of a field on a screen `columns` wide that its value takes, as `block_lines` shows
/// it: none for an empty value, its lines for a quote, and its rows wrapped for any other.
fn used_rows(field: &Field, columns: NonZeroUsize) -> usize {
    match &field.mark {
        _ if field.value.is_empty() => 0,
        Mark::Quote(_) => picker::preview_rows(&field.value),
        _ if field.rows == 1 => 1,
        mark => word_rows(
            field.value.trim_end_matches('\n'),
            columns.get().saturating_sub(mark_columns(mark)),
        )
        .len(),
    }
}

/// The margin of a quote's row and its width: the key of the option the quote previews in
/// front of the first row, which takes the style of the key under the cursor in the options, and
/// on every row a bar, which stays in the same column on each, as `2▎ `.
fn quote_margin(key: Option<&str>, is_first: bool) -> (Line, usize) {
    let key_width = key.map_or(1, |key| key.width().max(1));
    let key = match key {
        Some(key) if is_first => Span::new(key, STRONG),
        _ => Span::from(" ".repeat(key_width)),
    };
    let margin = Line::from([key, Span::new("▎", SUBDUED), " ".into()]);
    (margin, key_width + 2)
}

/// The `field.rows` rows of a quote, the preview of an option: its lines, each cut to a row, with
/// a bar in their margin, as a long value does, ending in a row that counts the lines left out.
/// On one row, which has no room to count, its first line ends in `…`, as a value of one row
/// does, which says more is hidden.
fn quoted_lines(key: Option<&str>, field: &Field, columns: NonZeroUsize) -> Vec<Line> {
    let content = picker::preview_lines(&field.value);
    let rows = field.rows;
    let (_, margin_width) = quote_margin(key, true);
    let room =
        NonZeroUsize::new(columns.get().saturating_sub(margin_width)).unwrap_or(NonZeroUsize::MIN);
    let cut_rows: Vec<Line> = if rows == 1 && content.len() > 1 {
        vec![cut_before_hidden(&content[0], room)]
    } else if content.len() > rows {
        let shown = rows - 1;
        let more = cut::more_lines(content.len() - shown, Whole::FullView);
        (content[..shown].iter())
            .map(|line| cut(line, room))
            .chain([cut(&Line::from(Span::new(more, SUBDUED)), room)])
            .collect()
    } else {
        content.iter().map(|line| cut(line, room)).collect()
    };
    let mut lines: Vec<Line> = (cut_rows.into_iter().enumerate())
        .map(|(index, row)| quote_margin(key, index == 0).0.with_line(row))
        .collect();
    lines.resize(rows, Line::default());
    lines
}

/// The rows of the stack above the label row, `rows` of them: the request's title, then the
/// block of `fields` under it, whose last row swallows what does not fit, by `cut::fit`. The
/// title goes last, as the top of the stack: on one row, the row swallows it too, and says so.
fn stack_lines(
    title: &Title,
    fields: &[Field],
    rows: usize,
    columns: NonZeroUsize,
) -> Vec<ScreenRow> {
    let lines = match rows {
        0 => Vec::new(),
        1 => vec![Line::from(Span::new(
            cut::the_request(Whole::FullView),
            SUBDUED,
        ))],
        _ => {
            let mut lines = vec![title_line(title, columns)];
            lines.extend(block_lines(fields, rows - 1, columns));
            lines
        }
    };
    (lines.iter())
        .map(|line| ScreenRow::cut(line, columns))
        .collect()
}

/// The `rows` rows of the block under the title, `fields` fitted in them by `cut::fit`: each
/// field's mark, then its value from the column `mark_columns` gives, so that a value starts in
/// the same column on every call of a tool, in the rows the field takes. A value of one row
/// shows its line breaks as `↵`, and when it is too wide, loses its end to `…`, or its middle if
/// it is a path. A value of more rows wraps, and when it still does not fit, its last row counts
/// the rows left out. A quote shows its lines by `quoted_lines`. Rows a value leaves empty stay
/// empty, so the block always takes `rows` rows.
fn block_lines(fields: &[Field], rows: usize, columns: NonZeroUsize) -> Vec<Line> {
    let fields = cut::fit(fields, rows, |field| used_rows(field, columns));
    let mut lines = Vec::new();
    for field in &fields {
        if let Mark::Quote(key) = &field.mark {
            lines.extend(quoted_lines(key.as_deref(), field, columns));
            continue;
        }
        let tone = match field.tone {
            Tone::Plain => PLAIN,
            Tone::Bold => STRONG,
            Tone::Note | Tone::Comment => SUBDUED,
            Tone::Removed => FAILED_OR_REMOVED,
            Tone::Added => DONE_OR_ADDED,
        };
        // The mark of the first row, and of each row of the value on `every_row`
        let (mark, every_row) = match &field.mark {
            Mark::None => (Line::default(), false),
            Mark::Sign {
                sign,
                every_row,
                tone,
            } => {
                let color = match tone {
                    Tone::Removed => FAILED_OR_REMOVED,
                    Tone::Added => DONE_OR_ADDED,
                    _ => SUBDUED,
                };
                (
                    Line::from([Span::new(*sign, color), " ".into()]),
                    *every_row,
                )
            }
            Mark::Name(name) if name.is_empty() => (Line::from(" ".repeat(NAME_COLUMNS)), false),
            Mark::Quote(_) => unreachable!("a quote shows its own rows"),
            Mark::Name(name) => {
                let width = NonZeroUsize::new(NAME_WIDTH).unwrap_or(NonZeroUsize::MIN);
                let name = cut(&Line::from(Span::new(name.as_str(), SUBDUED)), width)
                    .with(Span::new(":", SUBDUED));
                let pad = " ".repeat(NAME_COLUMNS.saturating_sub(name.width()));
                (name.with(pad), false)
            }
        };
        let indent = mark.width();
        let value_columns =
            NonZeroUsize::new(columns.get().saturating_sub(indent)).unwrap_or(NonZeroUsize::MIN);
        let value = field.value.trim_end_matches('\n');
        // Each row, and whether it shows the value, rather than counting the rows left out
        let rows: Vec<(Line, bool)> = if field.rows == 1 {
            let line = Line::from(Span::new(value.replace('\n', "↵"), tone));
            let line = if field.is_path {
                cut_path(&line, value_columns)
            } else {
                cut(&line, value_columns)
            };
            vec![(line, true)]
        } else {
            let wrapped = word_rows(value, value_columns.get());
            if wrapped.len() <= field.rows {
                (wrapped.into_iter())
                    .map(|row| (Line::from(Span::new(row, tone)), true))
                    .collect()
            } else {
                let shown = field.rows - 1;
                let more = cut::more_lines(wrapped.len() - shown, Whole::FullView);
                let mut rows: Vec<(Line, bool)> = (wrapped.into_iter().take(shown))
                    .map(|row| (Line::from(Span::new(row, tone)), true))
                    .collect();
                rows.push((
                    cut(&Line::from(Span::new(more, SUBDUED)), value_columns),
                    false,
                ));
                rows
            }
        };
        for (number, row) in
            (0..field.rows).zip(rows.into_iter().map(Some).chain(std::iter::repeat(None)))
        {
            let line = match row {
                Some((row, is_value)) if number == 0 || (every_row && is_value) => {
                    mark.clone().with_line(row)
                }
                Some((row, _)) => Line::from(" ".repeat(indent)).with_line(row),
                None => Line::default(),
            };
            lines.push(line);
        }
    }
    lines.resize(rows, Line::default());
    lines
}

/// `text` wrapped at `width` columns between words, as prose reads, and within a word only when
/// it is wider than a row, like a long path. Each line break starts a row, which keeps the line's
/// indent, and a row that a wrap starts drops the spaces it starts with.
fn word_rows(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let line = expand_tabs(line);
        // Each word with the spaces before it
        let mut words: Vec<&str> = Vec::new();
        let mut start = 0;
        let mut was_space = true;
        for (index, character) in line.char_indices() {
            let is_space = character == ' ';
            if is_space && !was_space {
                words.push(&line[start..index]);
                start = index;
            }
            was_space = is_space;
        }
        words.push(&line[start..]);
        let mut row = String::new();
        let mut row_width = 0;
        for word in words {
            let mut word = word;
            if row_width > 0 && row_width + UnicodeWidthStr::width(word) > width {
                rows.push(std::mem::take(&mut row));
                row_width = 0;
                word = word.trim_start();
            }
            for character in word.chars() {
                let character_width = character.width().unwrap_or(0);
                if row_width > 0 && row_width + character_width > width {
                    rows.push(std::mem::take(&mut row));
                    row_width = 0;
                }
                row.push(character);
                row_width += character_width;
            }
        }
        rows.push(row);
    }
    rows
}

/// Writes `line` on `row`, from its start.
fn put_line(out: &mut Vec<u8>, row: u16, line: &ScreenRow) {
    put!(out, move_to(0, row));
    out.extend(line.to_terminal().as_bytes());
}

/// Writes `line` on `row` on the bar, like `put_line`.
fn put_bar_line(out: &mut Vec<u8>, row: u16, line: ScreenRow) {
    put_line(out, row, &line.on(YOURS));
}

/// The most rows of the stack above the label row: the request's title and the block under it.
const STACK_ROWS: usize = 1 + BLOCK_ROWS;

/// The rows of the question view, from the bottom of the screen up: the input box, the user's own
/// answer right above it, the options above that, the label row above them, and the stack of the
/// title and the block above it all. The rows of each part depend on the screen's height alone,
/// so no part moves from one question to the next.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ViewRows {
    /// The first row of the stack, and how many it takes.
    stack_top: u16,
    stack: u16,
    label: u16,
    /// The first row of the options, and how many they take.
    options: u16,
    option_rows: u16,
    own: u16,
    box_top: u16,
    box_rows: u16,
}

impl ViewRows {
    /// The rows of the question view of a question of `choices` options, on a screen `height`
    /// rows high, with an input box of at most `box_rows` rows. A screen too short for all of it
    /// takes rows first from the box, down to 1, then from the stack, which `cut::fit` cuts
    /// with a sign, down to 1, then from the options, which scroll to keep the cursor in view,
    /// down to 1. The label row, the user's own answer and a row of the box stay to the last,
    /// since the user answers with them.
    /// Ref: fzf's `src/terminal.go`, where the preview gives up its rows before the list
    /// Ref: <https://www.w3.org/WAI/WCAG22/Understanding/focus-not-obscured-minimum.html>, which
    /// keeps the item under the cursor in view
    fn new(height: u16, box_rows: u16, choices: usize) -> Self {
        let mut left = height;
        let mut take = |wanted: u16| {
            let taken = wanted.min(left);
            left -= taken;
            taken
        };
        // The parts in the order they get their rows, the reverse of the one they give them up in
        let label = take(1);
        let own = take(1);
        let first_box_row = take(1);
        let first_option_row = take(1);
        let first_stack_row = take(1);
        let option_rows = first_option_row + take(picker::option_rows(choices).saturating_sub(1));
        let stack = first_stack_row + take(u16::try_from(STACK_ROWS - 1).unwrap_or(u16::MAX));
        let box_rows = first_box_row + take(box_rows.saturating_sub(1));
        let box_top = height - box_rows;
        let own_row = box_top.saturating_sub(own);
        let options = own_row.saturating_sub(option_rows);
        let label_row = options.saturating_sub(label);
        ViewRows {
            stack_top: label_row.saturating_sub(stack),
            stack,
            label: label_row,
            options,
            option_rows,
            own: own_row,
            box_top,
            box_rows,
        }
    }
}

/// The Esc key, which takes the box to normal mode.
fn escape() -> KeyEvent {
    KeyEvent::new(KeyCode::Escape, Modifiers::NONE)
}

/// What a clear or the end waits for, as Claude works and tasks run.
fn wait(shared: &Shared) -> Wait {
    Wait::of(
        shared.output.status() != Status::Idle,
        !shared.work.listed().is_empty(),
    )
}

/// What runs and what waits, each followed by the key that acts on it, so a hint need not
/// name what it acts on: what Claude does, none while it waits for the user, which names a call
/// by `work`, then the user's `shell` command that runs in front of the line, by its first word,
/// then how many items wait in the line, only while some do, since none wait nearly always. A line that a
/// stop `held` says so alone, with how to let it go on, since nothing the user sends goes until
/// they do.
/// Ref: <https://www.nngroup.com/articles/gestalt-proximity/>, on items close together read as
/// belonging together
fn describe_work(
    output: &Output,
    work: &Work,
    shell: Option<&str>,
    queued: usize,
    held: usize,
) -> Option<String> {
    let pops = Hint::new(SessionKey::Pop.key(), "pops").to_string();
    if held > 0 {
        return Some(parts(&[
            format!("{held} held"),
            "Enter on empty box sends".to_string(),
            pops,
        ]));
    }
    let claude = match output.status() {
        Status::Idle => None,
        Status::Working => Some("working".to_string()),
        Status::Writing if output.has_waiting_stderr() => {
            Some("writing, stderr waiting".to_string())
        }
        Status::Writing => Some("writing".to_string()),
        Status::Running { tool, call } => Some(format!("running {}", work.name_call(&tool, &call))),
        Status::Checking { tool, call } => {
            Some(format!("checking {}", work.name_call(&tool, &call)))
        }
    };
    let shell = shell.map(|shell| {
        let name = shell.split_whitespace().next().unwrap_or_default();
        let backgrounds = Hint::new(SessionKey::Background.key(), "backgrounds");
        parts(&[
            format!("running {}", command_text(&format!("!{name}"))),
            backgrounds.to_string(),
        ])
    });
    let queue = (queued > 0).then(|| parts(&[format!("{queued} queued"), pops]));
    let described: Vec<String> = [claude, shell, queue].into_iter().flatten().collect();
    (!described.is_empty()).then(|| parts(&described))
}

/// Marks the live rows below the line Claude still writes, its `open_count` rows, as a prompt:
/// the prompt starts at the label row, `label_height` rows, or at the box without one, and the
/// input at the box, `box_count` rows.
/// The input is marked first, so that without a label row the prompt's start goes in front of it.
fn mark_prompt(text: &mut [String], open_count: usize, label_height: usize, box_count: usize) {
    if box_count > 0 {
        text[open_count + label_height].insert_str(0, climb::INPUT_START);
    }
    if let Some(row) = text.get_mut(open_count) {
        row.insert_str(0, climb::PROMPT_START);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_row_starts_a_prompt_and_the_box_its_input() {
        let rows = |open: &[&str], label: &[&str], input: &[&str]| {
            let mut text: Vec<String> = [open, label, input]
                .concat()
                .iter()
                .map(|row| (*row).to_string())
                .collect();
            mark_prompt(&mut text, open.len(), label.len(), input.len());
            text
        };
        let (a, b) = (climb::PROMPT_START, climb::INPUT_START);
        assert_eq!(
            rows(&["Claude writes"], &["›› label"], &["box", "more"]),
            [
                "Claude writes".to_string(),
                format!("{a}›› label"),
                format!("{b}box"),
                "more".to_string()
            ]
        );
        assert_eq!(rows(&[], &[], &["box"]), [format!("{a}{b}box")]);
        assert_eq!(rows(&[], &["›› label"], &[]), [format!("{a}›› label")]);
    }

    #[test]
    fn the_queue_follows_what_claude_does_while_messages_wait() {
        let full_view = tempfile::tempfile().expect("a file of the full view");
        let config = Config::default();
        let mut output = Output::new(
            full_view,
            config.max_noisy_line_columns,
            config.max_table_columns,
            crate::text::Wrap::Edge,
        );
        let work = Work::default();
        assert_eq!(describe_work(&output, &work, None, 0, 0), None);
        assert_eq!(
            describe_work(&output, &work, Some("npm test"), 1, 0).as_deref(),
            Some("running :!npm · Ctrl+Z backgrounds · 1 queued · Ctrl+Q pops")
        );
        output.show_message("hello");
        assert_eq!(
            describe_work(&output, &work, None, 0, 0).as_deref(),
            Some("working")
        );
        assert_eq!(
            describe_work(&output, &work, None, 2, 0).as_deref(),
            Some("working · 2 queued · Ctrl+Q pops")
        );
        assert_eq!(
            describe_work(&output, &work, None, 3, 3).as_deref(),
            Some("3 held · Enter on empty box sends · Ctrl+Q pops")
        );
    }

    #[test]
    fn the_session_waits_on_the_users_action_then_their_answer_then_claude() {
        let press = || Hint::again(SessionKey::Clear.key(), "clears the context");
        let clear = || Some(held(HeldAction::Clear, Wait::BackgroundTasks));
        let oldest = || Some(asking("asking to run Bash", 0));
        let work = || Some("running Bash #03".to_string());
        assert_eq!(
            waits_on(true, Some(press()), clear(), oldest(), work()),
            WaitsOn::Pop
        );
        assert_eq!(
            waits_on(false, Some(press()), clear(), oldest(), work()),
            WaitsOn::SecondPress(press())
        );
        assert_eq!(
            waits_on(false, None, clear(), oldest(), work()),
            WaitsOn::Held(held(HeldAction::Clear, Wait::BackgroundTasks))
        );
        assert_eq!(
            waits_on(false, None, None, oldest(), work()),
            WaitsOn::Request(asking("asking to run Bash", 0))
        );
        assert_eq!(
            waits_on(false, None, None, None, work()),
            WaitsOn::Work("running Bash #03".to_string())
        );
        assert_eq!(waits_on(false, None, None, None, None), WaitsOn::Idle);
    }

    #[test]
    fn the_row_starts_with_whose_turn_it_is_and_ends_with_what_waits() {
        let row = |waits_on: WaitsOn| {
            let marks = Line::from(waits_on.marks()).text();
            (marks, waits_on.span())
        };
        let shows = |marks: &str, text: &str, style| (marks.to_string(), Span::new(text, style));
        let press = Hint::again(SessionKey::Kill.key(), "stops 1 background task");
        assert_eq!(
            row(WaitsOn::SecondPress(press)),
            shows("››", "Ctrl+K again stops 1 background task", ATTENTION)
        );
        assert_eq!(
            row(WaitsOn::Pop),
            shows(
                "‹‹",
                "pop waits for Claude Code · Ctrl+C stops",
                SUBDUED_ON_BAR
            )
        );
        let held_on = |action, wait| row(WaitsOn::Held(held(action, wait)));
        assert_eq!(
            held_on(HeldAction::End, Wait::BackgroundTasks),
            shows(
                "››",
                "end waits for background tasks · Ctrl+C stops",
                ATTENTION
            )
        );
        assert_eq!(
            held_on(HeldAction::Clear, Wait::Turn),
            shows(
                "‹‹",
                "clear waits for Claude's reply · Ctrl+C stops",
                SUBDUED_ON_BAR
            )
        );
        assert_eq!(
            held_on(HeldAction::End, Wait::Nothing),
            shows(
                "‹‹",
                "end waits for Claude Code · Ctrl+C stops",
                SUBDUED_ON_BAR
            )
        );
        assert_eq!(
            row(WaitsOn::Request(asking("asking to run Bash", 0))),
            shows("››", "asking to run Bash · Ctrl+Y opens", AWAITS_YOU)
        );
        assert_eq!(
            row(WaitsOn::Request(asking("asking to run Bash", 2))),
            shows(
                "››",
                "asking to run Bash · 2 more · Ctrl+Y opens",
                AWAITS_YOU
            )
        );
        assert_eq!(
            row(WaitsOn::Work("running Bash #03".to_string())),
            shows("‹‹", "running Bash #03", SUBDUED_ON_BAR)
        );
        assert_eq!(row(WaitsOn::Idle), shows("››", "idle", SUBDUED_ON_BAR));
    }

    fn held(action: HeldAction, wait: Wait) -> Held {
        Held { action, wait }
    }

    fn asking(text: &str, more: usize) -> Asking {
        Asking {
            text: text.to_string(),
            more,
        }
    }

    #[test]
    fn the_command_line_starts_with_its_prompt() {
        let (rows, row, column) = command_rows("model sonnet", 5, columns(40), 3);
        assert_eq!(rows.len(), 1);
        let expected = Line::from([Span::new("command:", MARK), " model sonnet".into()]);
        assert_eq!(
            rows[0].to_terminal(),
            expected.on(YOURS).to_terminal_on_one_row()
        );
        assert_eq!((row, column), (0, 14));
    }

    #[test]
    fn a_long_command_takes_more_rows_and_keeps_its_cursor() {
        // "command: " and 20 characters wrap at 10 columns onto 3 rows
        let text = "abcdefghijklmnopqrst";
        let (rows, row, column) = command_rows(text, 20, columns(10), 5);
        assert_eq!(rows.len(), 3);
        assert_eq!((row, column), (2, 9));
        let (rows, row, _) = command_rows(text, 20, columns(10), 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(row, 1);
        assert!(!rows[0].line().text().contains("command"));
        let (rows, row, column) = command_rows(text, 0, columns(10), 2);
        assert!(rows[0].line().text().contains("command"));
        assert_eq!((row, column), (0, 9));
    }

    #[test]
    fn a_count_keeps_one_character() {
        assert_eq!(running_indicator('B', 0), Span::new("B-", SUBDUED_ON_BAR));
        assert_eq!(running_indicator('B', 1), Span::new("B1", SUBDUED_ON_BAR));
        assert_eq!(running_indicator('B', 9), Span::new("B9", SUBDUED_ON_BAR));
        assert_eq!(running_indicator('B', 10), Span::new("B+", SUBDUED_ON_BAR));
    }

    #[test]
    fn a_level_names_its_items_only_when_it_has_several() {
        assert_eq!(names(&[false], 0, question_name, 4), None);
        let two = names(&[true, false], 1, question_name, 4).expect("names");
        assert_eq!(
            two,
            Line::styled([
                ("a", DONE_OR_ADDED),
                (" ", SUBDUED_ON_BAR),
                ("s", SUBDUED_ON_BAR.reversed()),
                (" - -", SUBDUED_ON_BAR)
            ])
        );
    }

    #[test]
    fn the_requests_always_show_their_keys_and_the_title_their_place() {
        let view = |requests: usize, request_index: usize, questions: usize| View {
            label: String::new(),
            title: String::new(),
            refusal: String::new(),
            request_index,
            requests: vec![Standing::Open; requests],
            withdrawn: None,
            settled: None,
            fields: vec![],
            choices: vec![],
            own_label: String::new(),
            form: Form::One,
            full_view_line: 1,
            index: 0,
            progress: vec![false; questions],
            is_submitted: false,
            sends_at_once: false,
        };
        assert_eq!(request_names(&view(1, 0, 1)).text(), "q - - -");
        assert_eq!(request_place(&view(1, 0, 1)), None);
        assert_eq!(request_names(&view(2, 0, 1)).text(), "q w - -");
        let sixth = request_names(&view(6, 5, 2));
        assert_eq!(sixth, Line::from(Span::new("q w e r", SUBDUED_ON_BAR)));
        assert_eq!(request_place(&view(6, 5, 2)).as_deref(), Some("6/6"));
        assert_eq!(request_place(&view(12, 1, 1)).as_deref(), Some("2/+"));
        assert_eq!(request_place(&view(12, 9, 1)).as_deref(), Some("+/+"));
    }

    use crate::style::STRONG;

    fn texts(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::text).collect()
    }

    #[test]
    fn a_line_that_fits_takes_one_row() {
        assert_eq!(texts(&terminal_rows(&Line::from("abc"), 5)), ["abc"]);
        assert_eq!(texts(&terminal_rows(&Line::default(), 5)), [""]);
    }

    #[test]
    fn rows_end_where_the_terminal_wraps() {
        let rows = |text| texts(&terminal_rows(&Line::from(text), 3));
        assert_eq!(rows("abcdefg"), ["abc", "def", "g"]);
        assert_eq!(rows("abcdef"), ["abc", "def"]);
    }

    #[test]
    fn a_wide_character_that_does_not_fit_starts_the_next_row() {
        assert_eq!(texts(&terminal_rows(&Line::from("ab日"), 3)), ["ab", "日"]);
    }

    #[test]
    fn each_row_keeps_the_styles_of_its_characters() {
        let line = Line::styled([("a", PLAIN), ("bc", STRONG), ("d", PLAIN), ("efg", STRONG)]);
        assert_eq!(
            terminal_rows(&line, 3),
            [
                Line::styled([("a", PLAIN), ("bc", STRONG)]),
                Line::styled([("d", PLAIN), ("ef", STRONG)]),
                Line::styled([("g", STRONG)])
            ]
        );
    }

    #[test]
    fn the_open_line_shows_on_the_rows_it_will_take() {
        assert_eq!(open_rows("abcd", 2, 9), ["ab", "cd"]);
        assert_eq!(open_rows("", 2, 9), Vec::<String>::new());
    }

    #[test]
    fn an_open_line_taller_than_the_room_shows_its_end() {
        let rows = open_rows("abcdef", 2, 2);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].contains('…'));
        assert_eq!(rows[1], "ef");
    }

    #[test]
    fn the_row_for_a_cut_start_fits_the_screen() {
        // The row that stands for the start is wider than 2 columns, and is cut to them
        for row in open_line_rows(&Line::from("abcdef"), columns(2), 2) {
            assert!(row.line().width() <= 2, "{:?}", row.line());
        }
    }

    /// The text of the rows of `fields`' block, without colors.
    fn block_text(fields: &[Field], columns: usize) -> Vec<String> {
        let columns = NonZeroUsize::new(columns).expect("some columns");
        (block_lines(fields, BLOCK_ROWS, columns).iter())
            .map(plain)
            .collect()
    }

    fn columns(columns: usize) -> NonZeroUsize {
        NonZeroUsize::new(columns).expect("some columns")
    }

    /// The text of the rows of `open`, the open line, on a screen `width` wide, with `room` rows.
    fn open_rows(open: &str, width: usize, room: usize) -> Vec<String> {
        (open_line_rows(&Line::from(open), columns(width), room).iter())
            .map(|row| row.line().text())
            .collect()
    }

    /// A row's text without its styles and the spaces at its end.
    fn plain(line: &Line) -> String {
        line.text().trim_end().to_string()
    }

    #[test]
    fn a_value_too_wide_for_its_row_keeps_its_start_and_a_path_its_end() {
        let field = |value: &str, is_path| Field {
            mark: Mark::None,
            value: value.to_string(),
            is_path,
            tone: Tone::Plain,
            rows: 1,
        };
        let fields = [
            field("cargo test --release --all-targets", false),
            field("/home/user/src/greet.js", true),
        ];
        let columns = NonZeroUsize::new(20).expect("20 is not zero");
        let lines = texts(&block_lines(&fields, 2, columns));
        assert!(lines[0].contains("cargo test") && !lines[0].contains("targets"));
        assert!(lines[1].contains("/home") && lines[1].contains("greet.js"));
    }

    #[test]
    fn the_block_starts_values_in_the_column_of_their_mark_and_counts_the_rows_left_out() {
        let field = |mark: Mark, value: &str, rows| Field {
            mark,
            value: value.to_string(),
            is_path: false,
            tone: Tone::Plain,
            rows,
        };
        let sign = |sign, every_row| Mark::Sign {
            sign,
            every_row,
            tone: Tone::Comment,
        };
        let name = |name: &str| Mark::Name(name.to_string());
        let fields = [
            field(sign('$', false), "1\n2\n3\n4\n5", 3),
            field(sign('#', false), "a\nb", 1),
            field(name("timeout"), "600", 1),
            field(sign('?', false), "why", 1),
        ];
        assert_eq!(
            block_text(&fields, 60),
            [
                "$ 1",
                "  2",
                "  … 3 more lines · Ctrl+O shows it whole",
                "# a↵b",
                "timeout:    600",
                "? why",
                "",
                "",
            ]
        );
        // A diff's sign marks each row of the value, and a short value leaves its rows empty,
        // so each field keeps its place
        let fields = [
            field(sign('@', false), "a.rs", 1),
            field(sign('-', true), "x\ny", 2),
            field(sign('+', true), "z", 2),
            field(sign('?', false), "why", 1),
        ];
        assert_eq!(
            block_text(&fields, 40),
            ["@ a.rs", "- x", "- y", "+ z", "", "? why", "", ""]
        );
        // A name too long for its column loses its end, and the empty field that fills the
        // rows the fields leave keeps the reason on the last row
        let fields = [
            field(name("a_very_long_name"), "1", 1),
            field(Mark::None, "", 6),
            field(sign('?', false), "why", 1),
        ];
        assert_eq!(
            block_text(&fields, 40),
            ["a_very_lo…: 1", "", "", "", "", "", "", "? why"]
        );
        let columns = NonZeroUsize::new(40).expect("columns");
        let line = &block_lines(&fields, BLOCK_ROWS, columns)[0];
        assert_eq!(
            line,
            &Line::styled([("a_very_lo…:", SUBDUED), (" 1", PLAIN)])
        );
    }

    #[test]
    fn a_short_screen_takes_rows_from_the_box_then_the_stack_then_the_options() {
        // The rows of the stack, the options and the box, on a screen of each height
        let parts = |height| {
            let rows = ViewRows::new(height, 3, 2);
            (rows.stack, rows.option_rows, rows.box_rows)
        };
        assert_eq!(parts(30), (9, 4, 3));
        assert_eq!(parts(18), (9, 4, 3));
        assert_eq!(parts(17), (9, 4, 2));
        assert_eq!(parts(16), (9, 4, 1));
        assert_eq!(parts(15), (8, 4, 1));
        assert_eq!(parts(8), (1, 4, 1));
        assert_eq!(parts(7), (1, 3, 1));
        assert_eq!(parts(5), (1, 1, 1));
        assert_eq!(parts(4), (0, 1, 1));
        // The parts fill the screen from the bottom, and the stack ends right above the label
        let rows = ViewRows::new(16, 3, 2);
        assert_eq!(rows.box_top, 15);
        assert_eq!(rows.own, 14);
        assert_eq!((rows.options, rows.label), (10, 9));
        assert_eq!(rows.stack_top, 0);
    }

    #[test]
    fn tab_goes_through_the_matches_and_back_to_what_was_typed() {
        let forward: Vec<_> = std::iter::successors(Some(next_match(None, 2, false)), |&shown| {
            Some(next_match(shown, 2, false))
        })
        .take(4)
        .collect();
        assert_eq!(forward, [Some(0), Some(1), None, Some(0)]);
        assert_eq!(next_match(None, 2, true), Some(1));
        assert_eq!(next_match(Some(0), 2, true), None);
    }

    #[test]
    fn a_row_past_the_texts_end_shows_a_tilde_and_an_empty_line_shows_nothing() {
        let columns = NonZeroUsize::new(10).expect("a column");
        let text =
            |line: Option<&str>| plain(box_line(line.map(Line::from).as_ref(), columns).line());
        assert_eq!(text(None), "~");
        assert_eq!(text(Some("")), "");
        assert_eq!(text(Some("hi")), "hi");
    }

    #[test]
    fn the_title_ends_in_the_place_at_the_edge_when_it_fits_whole() {
        let line = |place: &str, count: usize| {
            let title = Title {
                mark: None,
                kind: "Plan",
                place: Some(place),
            };
            plain(&title_line(
                &title,
                NonZeroUsize::new(count).expect("a column"),
            ))
        };
        assert_eq!(line("2/7", 30), "── Plan ─────────────── 2/7 ──");
        assert_eq!(line("2/7", 16), "── Plan ─ 2/7 ──");
        assert_eq!(line("2/7", 15), "── Plan ───────");
    }

    #[test]
    fn the_title_goes_last_and_a_stack_of_one_row_says_it_swallowed_the_request() {
        let field = |mark: Mark, value: &str| Field {
            mark,
            value: value.to_string(),
            is_path: false,
            tone: Tone::Plain,
            rows: 1,
        };
        let fields = [
            field(Mark::None, "Which style?"),
            field(Mark::Quote(Some("1".to_string())), "a\nb"),
        ];
        let columns = NonZeroUsize::new(40).expect("40 is not zero");
        let text = |rows| {
            let title = Title {
                mark: None,
                kind: "Questions",
                place: None,
            };
            (stack_lines(&title, &fields, rows, columns).iter())
                .map(|line| plain(line.line()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            text(3),
            [
                "── Questions ───────────────────────────",
                "Which style?",
                "1▎ a…"
            ]
        );
        assert_eq!(
            text(2),
            [
                "── Questions ───────────────────────────",
                "… Ctrl+O shows the request"
            ]
        );
        assert_eq!(text(1), ["… Ctrl+O shows the request"]);
    }

    #[test]
    fn a_value_wraps_between_words_and_within_a_word_only_wider_than_a_row() {
        assert_eq!(word_rows("one two three", 8), ["one two", "three"]);
        assert_eq!(
            word_rows("  indented\nabcdefghij", 4),
            ["  in", "dent", "ed", "abcd", "efgh", "ij"]
        );
    }
}
