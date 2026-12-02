//! The input box's vi: the text, the cursor, the mode, and the keys of the command being typed,
//! which are all a command's pending state. Each key parses those keys again from the start, so
//! every step of a command follows from the keys typed. An operator acts on the range a motion
//! or a text object gives, so every operator works with every motion and object, and the
//! shortcuts like `x` and `D` are an operator with a motion.
//! Ref: <https://github.com/nushell/reedline/blob/main/src/edit_mode/vi/parser.rs>, on parsing
//! the keys typed so far at each key
//! Ref: <https://vimhelp.org/motion.txt.html>, on the motions and their special cases
//!
//! The editor does what vim does with its default options, and every difference from vim not
//! listed below is a bug. vim's help leaves out many special cases, which vim's source decides.
//! So the motions, the text objects, and the rules for what text an operator takes and where it
//! leaves the cursor are ported from vim's source: each is translated step by step from the
//! function its `Ref:` names. The rest is claudio's own design, like parsing the keys again at
//! each key instead of vim's state machine, and the undo, the register and insert mode.
//! `the_editor_does_what_vim_does` checks both kinds of code by running the same keys in vim.
//! Ref: <https://github.com/zed-industries/zed/blob/main/crates/vim/README.md>, whose vim mode
//! "mostly tries to copy vim exactly" in a design of its own, and checks a change against
//! neovim run on the same keys
//! Ref: <https://github.com/vim/vim/blob/master/src/textobject.c>, on the word motions
//! Ref: <https://github.com/vim/vim/blob/master/src/normal.c>, on the commands that run them
//! Ref: <https://github.com/vim/vim/blob/master/src/ops.c>, on how an operator takes a motion
//!
//! The suggestion is claudio's own design too: what Claude Code predicts the user sends next,
//! which the box shows past the text, as zsh-autosuggestions shows a shell's. Four rules define how the box shows the suggestion
//! and how keys take it:
//! 1. The box shows the text, then the suggestion's rest, which together make the reach
//! 2. Moves are vim's motions over the reach, and a move takes into the text the suggestion it
//!    goes over, as an operator takes the same motion's text: up to the cursor, and through it
//!    after an inclusive motion. So `l` and `w` take what they pass and leave the cursor on the
//!    suggestion's next character, and `e` and `$` take the character they land on too, as
//!    zsh-autosuggestions accepts "up to the point that the cursor moves to" on `forward-word`.
//!    The Right arrow, and Ctrl+F in insert mode, take the whole suggestion once they take any,
//!    as zsh-autosuggestions accepts it whole on `forward-char`
//! 3. Changes act on the text alone, so what a move took is text like any other: moving back
//!    keeps it, and `u` takes it back
//! 4. The suggestion shows while the text is its start, so an edit that ends that hides it, and
//!    the undo of the edit shows it again
//!
//! Ref: <https://github.com/zsh-users/zsh-autosuggestions/blob/master/README.md>, Usage, on
//! accepting a suggestion with `forward-char` and `forward-word`
//!
//! Known differences from vim:
//! - vim treats a letter and the accents written after it, like `e` and U+0301, as one
//!   character, and its motions move over them together. Here they are separate characters, so
//!   a motion like `l` or `e` can stop on the accent alone
//! - The motions other than the word motions, and the text objects, are written from vim's
//!   help rather than ported, and Ctrl+W in insert mode uses `b`, where vim has a function of
//!   its own

use termina::event::{KeyCode, KeyEvent, Modifiers};

use crate::word_class::{self, Class};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Insert,
    Normal,
    Visual,
    VisualLine,
}

/// The mode, holding the state that only this mode uses, so leaving the mode drops that state: the
/// insert session in insert mode, and the selection's anchor in visual mode.
enum State {
    Insert(Session),
    Normal,
    /// Selecting from `anchor`, the end that stays where `v` or `V` left it, to the cursor, by
    /// characters, or by whole lines when `is_linewise`.
    Visual {
        anchor: usize,
        is_linewise: bool,
    },
}

/// The typing from entering insert mode to leaving it.
#[derive(Default)]
struct Session {
    /// Where Ctrl+W and Ctrl+U stop once, as in vim: where the session began, or where the
    /// cursor keys last left the cursor. None when no key began the session, as when the editor
    /// gets a new text.
    stop: Option<usize>,
    /// The command that began the session, with the keys typed since, which `.` repeats once
    /// the session ends. None for a session that no command began, which `.` never repeats.
    change: Option<Change>,
}

pub struct Editor {
    text: Vec<char>,
    /// What Claude Code suggests the user sends next, empty when it suggests nothing. Only its
    /// rest past the text shows, while the text is its start.
    suggestion: Vec<char>,
    /// An index into the text, which in insert mode can be its length.
    cursor: usize,
    state: State,
    /// The keys of the command being typed in normal or visual mode.
    keys: Vec<Key>,
    /// None after any command other than `j`, `k` and `$`.
    goal: Option<Goal>,
    register: Register,
    /// The text before each change, the latest last. The text is a short message virtually all
    /// the time, so a whole copy of it per change costs nothing worth saving.
    undo: Vec<Vec<char>>,
    redo: Vec<Vec<char>>,
    /// Whether a change is under way, which an insert session keeps until it ends, so that one
    /// undo takes the whole session back.
    is_changing: bool,
    /// The last `f`, `F`, `t` or `T`, which `;` and `,` repeat.
    last_find: Option<(Find, char)>,
    /// The last change, which `.` repeats.
    last_change: Option<Change>,
}

/// Where `j` and `k` keep the cursor across lines of other lengths, as vim's `curswant`.
#[derive(Clone, Copy)]
enum Goal {
    Column(usize),
    LineEnd,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Key {
    Char(char),
    Control(char),
    Escape,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

#[derive(Clone, Default)]
struct Register {
    text: Vec<char>,
    is_linewise: bool,
}

/// A change, with the keys its insert session typed.
#[derive(Clone)]
struct Change {
    command: Command,
    typed: Vec<Key>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Command {
    Move(Motion, Option<usize>),
    Operate {
        operator: Operator,
        target: Target,
        count: Option<usize>,
    },
    Replace(char, Option<usize>),
    ToggleCase(Option<usize>),
    Join(Option<usize>),
    Put {
        before: bool,
        count: Option<usize>,
    },
    Insert(Insert),
    /// `o`, or `O` above the cursor's line.
    Open {
        below: bool,
    },
    /// Enters the mode, or leaves it for normal mode when the editor is in it.
    Visual(Mode),
    VisualOperate(Operator),
    VisualToggleCase,
    VisualJoin,
    VisualPut,
    VisualObject(Object),
    Undo,
    Redo,
    Repeat(Option<usize>),
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operator {
    Delete,
    Change,
    Yank,
}

/// What an operator acts on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Motion(Motion),
    Object(Object),
    /// The operator typed twice, like `dd`, which takes whole lines.
    Lines,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    Left,
    Right,
    /// The Right arrow, and Ctrl+F in insert mode, which move as `l` does, but take the whole
    /// suggestion once they take any of it.
    RightArrow,
    Down,
    Up,
    /// `w`, or `W` for a WORD, which only whitespace ends.
    WordStart(bool),
    /// `b`, or `B`.
    WordBack(bool),
    /// `e`, or `E`.
    WordEnd(bool),
    /// `ge`, or `gE`.
    WordEndBack(bool),
    LineStart,
    FirstNonBlank,
    LineEnd,
    FirstLine,
    LastLine,
    Find(Find, char),
    /// `;`, or `,` to repeat it the other way.
    RepeatFind(bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Find {
    /// `f`.
    Forward,
    /// `t`.
    ForwardBefore,
    /// `F`.
    Backward,
    /// `T`.
    BackwardAfter,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Object {
    is_around: bool,
    kind: ObjectKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ObjectKind {
    /// A word, or a WORD when true.
    Word(bool),
    Quote(char),
    Pair(char, char),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Insert {
    Before,
    After,
    LineStart,
    LineEnd,
}

/// How an operator takes the text between the cursor and where a motion goes.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

/// The text an operator acts on, from `start` to before `end`. A linewise range spans whole
/// lines, from the start of the first to the end of the last, without its line break.
#[derive(Clone, Copy)]
struct Range {
    start: usize,
    end: usize,
    is_linewise: bool,
    /// Where the operated text starts, at the column the motion or the selection gave, even
    /// when the range takes whole lines and `start` is the line's start. vim leaves the cursor
    /// there after a yank.
    /// Ref: `oap->start` in `do_pending` in vim's src/ops.c
    origin: usize,
}

#[derive(Debug, PartialEq)]
enum Parse {
    Incomplete,
    Invalid,
    Command(Command),
}

impl Editor {
    /// An editor in insert mode, with the cursor at the end of `text`.
    pub fn new(text: &str) -> Self {
        let text: Vec<char> = text.chars().collect();
        Editor {
            cursor: text.len(),
            text,
            suggestion: Vec::new(),
            state: State::Insert(Session::default()),
            keys: Vec::new(),
            goal: None,
            register: Register::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            is_changing: false,
            last_find: None,
            last_change: None,
        }
    }

    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    /// Sets what Claude Code suggests the user sends next, empty for nothing.
    pub fn suggest(&mut self, suggestion: &str) {
        self.suggestion = suggestion.chars().collect();
    }

    /// The suggestion past the text, which the box shows after it, empty while the text is not
    /// the suggestion's start.
    pub fn suggested(&self) -> String {
        self.rest().iter().collect()
    }

    fn rest(&self) -> &[char] {
        (self.suggestion.strip_prefix(self.text.as_slice())).unwrap_or_default()
    }

    /// The text, then the suggestion's rest, which moves go through.
    fn reach(&self) -> Vec<char> {
        [self.text.as_slice(), self.rest()].concat()
    }

    pub fn mode(&self) -> Mode {
        match self.state {
            State::Insert(_) => Mode::Insert,
            State::Normal => Mode::Normal,
            State::Visual {
                is_linewise: false, ..
            } => Mode::Visual,
            State::Visual {
                is_linewise: true, ..
            } => Mode::VisualLine,
        }
    }

    /// The cursor's index among the text's characters.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The visual selection's characters, from the first to before the last, none outside
    /// visual mode.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let range = self.visual_range()?;
        Some((range.start, range.end))
    }

    /// The keys of the command being typed, as vim's `showcmd` shows them, empty when none is.
    /// A command is half typed only after plain characters, like a count, an operator, `g` or
    /// `f`, since any other key completes or cancels it, so its keys are all plain characters.
    pub fn pending(&self) -> String {
        self.keys
            .iter()
            .filter_map(|key| match key {
                Key::Char(character) => Some(*character),
                _ => None,
            })
            .collect()
    }

    /// Drops the command being typed, which leaves the text and the mode as they are.
    pub fn cancel(&mut self) {
        self.keys.clear();
    }

    /// Ends the running insert session, as Escape does, then replaces the text with `text` as
    /// one undo step of its own. The cursor goes to the end, in an insert session that no key
    /// began, like a new editor's.
    pub fn replace(&mut self, text: &str) {
        self.keys.clear();
        self.end_session();
        self.begin_change();
        self.text = text.chars().collect();
        self.cursor = self.text.len();
        self.is_changing = false;
        self.state = State::Insert(Session::default());
    }

    /// Puts `text` on lines of its own above the text, as one undo step, with the cursor after
    /// it in an insert session that no key began, to go on writing it. That is the one place no
    /// key reaches at once in a text of several lines, where `gg` reaches its start. Vim's `gP`
    /// leaves the cursor just after the text it puts too, and Claude Code puts the cursor at the
    /// end of the queued messages it takes back.
    /// Ref: <https://vimhelp.org/change.txt.html#gP>
    pub fn put_above(&mut self, text: &str) {
        self.keys.clear();
        self.end_session();
        self.begin_change();
        let mut put: Vec<char> = text.chars().collect();
        self.cursor = put.len();
        if !self.text.is_empty() {
            put.push('\n');
        }
        self.text.splice(0..0, put);
        self.is_changing = false;
        self.goal = None;
        self.state = State::Insert(Session::default());
    }

    /// Goes to normal mode, with the cursor on the text's first column. Vim's `P` also leaves the
    /// cursor on the first of the lines it puts above.
    /// Ref: <https://vimhelp.org/change.txt.html#P>
    pub fn go_to_start(&mut self) {
        self.keys.clear();
        self.end_session();
        self.state = State::Normal;
        self.cursor = 0;
        self.goal = None;
    }

    /// Inserts pasted text at the cursor, with its line breaks as `\n`.
    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let characters: Vec<char> = text.chars().collect();
        if characters.is_empty() {
            return;
        }
        self.keys.clear();
        self.begin_change();
        let at = self.cursor;
        self.text.splice(at..at, characters.iter().copied());
        self.cursor = at + characters.len();
        if !self.is_inserting() {
            self.cursor -= 1;
            self.is_changing = false;
        }
    }

    pub fn press(&mut self, event: &KeyEvent) {
        let Some(key) = key_of(event) else {
            return;
        };
        if self.is_inserting() {
            self.type_key(key);
            return;
        }
        self.keys.push(key);
        match parse(&self.keys, self.is_visual()) {
            Parse::Incomplete => {}
            Parse::Invalid => self.keys.clear(),
            Parse::Command(command) => {
                self.keys.clear();
                self.execute(command);
            }
        }
    }

    fn is_inserting(&self) -> bool {
        matches!(self.state, State::Insert(_))
    }

    fn is_visual(&self) -> bool {
        matches!(self.state, State::Visual { .. })
    }

    /// Begins an insert session at the cursor, where Ctrl+W and Ctrl+U stop once.
    fn begin_session(&mut self) {
        self.state = State::Insert(Session {
            stop: Some(self.cursor),
            change: None,
        });
    }

    /// Ends the running insert session and switches to normal mode. `.` then repeats the
    /// session's change, and one undo takes back all the session's typing.
    fn end_session(&mut self) {
        if let State::Insert(session) = &mut self.state {
            if let Some(change) = session.change.take() {
                self.last_change = Some(change);
            }
            self.state = State::Normal;
            self.is_changing = false;
        }
    }

    fn execute(&mut self, command: Command) {
        match command {
            Command::Move(motion, count) => self.move_by(motion, count),
            Command::Operate {
                operator,
                target,
                count,
            } => {
                let range = match target {
                    Target::Motion(motion) => self.motion_range(operator, motion, count),
                    Target::Object(object) => self.object_range(object),
                    Target::Lines => Some(self.lines_range(count)),
                };
                if let Some(range) = range {
                    self.operate(operator, range);
                }
            }
            Command::Replace(character, count) => self.replace_characters(character, count),
            Command::ToggleCase(count) => {
                let end = (self.cursor + count.unwrap_or(1)).min(line_end(&self.text, self.cursor));
                self.toggle_case(self.cursor, end);
                self.cursor = end;
            }
            Command::Join(count) => self.join(count.unwrap_or(2).max(2) - 1),
            Command::Put { before, count } => self.put(before, count.unwrap_or(1)),
            Command::Insert(insert) => self.insert(insert),
            Command::Open { below } => self.open_line(below),
            Command::Visual(mode) => {
                // Switching between visual modes keeps the selection's anchor
                let anchor = match self.state {
                    State::Visual { anchor, .. } => anchor,
                    State::Insert(_) | State::Normal => self.cursor,
                };
                self.state = match mode {
                    _ if mode == self.mode() => State::Normal,
                    Mode::Visual => State::Visual {
                        anchor,
                        is_linewise: false,
                    },
                    Mode::VisualLine => State::Visual {
                        anchor,
                        is_linewise: true,
                    },
                    Mode::Insert | Mode::Normal => State::Normal,
                };
            }
            Command::VisualOperate(operator) => {
                if let Some(range) = self.visual_range() {
                    self.state = State::Normal;
                    self.operate(operator, range);
                }
            }
            Command::VisualToggleCase => {
                if let Some(range) = self.visual_range() {
                    self.toggle_case(range.start, range.end);
                    self.cursor = range.start;
                    self.state = State::Normal;
                }
            }
            Command::VisualJoin => {
                if let Some(range) = self.visual_range() {
                    let lines = line_of(&self.text, range.end) - line_of(&self.text, range.start);
                    self.cursor = range.start;
                    self.state = State::Normal;
                    self.join(lines.max(1));
                }
            }
            Command::VisualPut => self.put_over_selection(),
            Command::VisualObject(object) => {
                if let Some(range) = self.object_range(object) {
                    self.cursor = range.end.saturating_sub(1).max(range.start);
                    self.state = State::Visual {
                        anchor: range.start,
                        is_linewise: false,
                    };
                }
            }
            Command::Undo => self.undo(),
            Command::Redo => self.redo(),
            Command::Repeat(count) => self.repeat(count),
            Command::Cancel => {}
        }
        if !matches!(
            command,
            Command::Move(Motion::Down | Motion::Up | Motion::LineEnd, _)
        ) {
            self.goal = None;
        }
        if is_change(command) {
            let change = Change {
                command,
                typed: Vec::new(),
            };
            // A change that enters insert mode stays in the session, which adds each typed key
            // to the change
            match &mut self.state {
                State::Insert(session) => session.change = Some(change),
                State::Normal | State::Visual { .. } => self.last_change = Some(change),
            }
        }
        if !self.is_inserting() {
            self.is_changing = false;
            self.clamp();
        }
    }

    /// Acts on a key in insert mode.
    fn type_key(&mut self, key: Key) {
        if key == Key::Escape {
            self.end_session();
            if self.cursor > line_start(&self.text, self.cursor) {
                self.cursor -= 1;
            }
            return;
        }
        if let State::Insert(Session {
            change: Some(change),
            ..
        }) = &mut self.state
        {
            change.typed.push(key);
        }
        match key {
            Key::Char(character) => self.insert_text(&[character]),
            Key::Backspace | Key::Control('h') => {
                if self.cursor > 0 {
                    self.delete(self.cursor - 1, self.cursor);
                }
            }
            Key::Delete => {
                if self.cursor < self.text.len() {
                    self.delete(self.cursor, self.cursor + 1);
                }
            }
            Key::Control('w') => {
                let line_start = line_start(&self.text, self.cursor);
                let start = if self.cursor == line_start {
                    self.cursor.saturating_sub(1)
                } else {
                    walk_back_to_word_start(&self.text, self.cursor, 1, false)
                        .to
                        .max(line_start)
                };
                self.delete(self.stop_once(start), self.cursor);
            }
            Key::Control('u') => {
                let start = self.stop_once(line_start(&self.text, self.cursor));
                self.delete(start, self.cursor);
            }
            // Ctrl+B and Ctrl+F are readline's backward-char and forward-char, which the arrows are
            // too, and vim leaves them unused in insert mode, where vim-rsi maps them the same way
            // Ref: <https://github.com/tpope/vim-rsi/blob/master/plugin/rsi.vim>
            Key::Left | Key::Control('b') => self.move_by(Motion::Left, None),
            Key::Right | Key::Control('f') => self.move_by(Motion::RightArrow, None),
            Key::Up => self.move_by(Motion::Up, None),
            Key::Down => self.move_by(Motion::Down, None),
            Key::Home => self.move_by(Motion::LineStart, None),
            // Past the line's last character, where insert mode types, unlike `$`
            Key::End => {
                let line_end = line_end(&self.reach(), self.cursor);
                self.land(line_end, Kind::Exclusive);
            }
            Key::Control(_) | Key::Escape => {}
        }
        // The cursor keys move the session's stop to where they leave the cursor, as in vim
        if matches!(
            key,
            Key::Left
                | Key::Right
                | Key::Control('b' | 'f')
                | Key::Up
                | Key::Down
                | Key::Home
                | Key::End
        ) && let State::Insert(session) = &mut self.state
        {
            session.stop = Some(self.cursor);
        }
    }

    /// Where Ctrl+W or Ctrl+U deleting back to `start` stops: once at the session's stop,
    /// which the next press goes past, as in vim.
    fn stop_once(&self, start: usize) -> usize {
        match self.state {
            State::Insert(Session {
                stop: Some(stop), ..
            }) if self.cursor > stop => start.max(stop),
            _ => start,
        }
    }

    /// Moves the cursor as `motion` goes, `count` times, through the reach.
    fn move_by(&mut self, motion: Motion, count: Option<usize>) {
        self.remember(motion);
        let reach = self.reach();
        let Some((to, kind)) = self.target(&reach, motion, count, None) else {
            return;
        };
        if motion == Motion::RightArrow && to > self.text.len() {
            return self.land(reach.len(), Kind::Exclusive);
        }
        self.land(to, kind);
    }

    /// Puts the cursor at `to`, an index into the reach, and takes into the text the suggestion
    /// that a move there goes over, as an operator takes a motion's text: up to the cursor, and
    /// through it after an inclusive motion.
    fn land(&mut self, to: usize, kind: Kind) {
        let end = if kind == Kind::Inclusive { to + 1 } else { to };
        let rest = self.rest();
        let taken = rest[..end.saturating_sub(self.text.len()).min(rest.len())].to_vec();
        if !taken.is_empty() {
            self.begin_change();
            self.text.extend(taken);
        }
        self.cursor = to;
    }

    fn insert_text(&mut self, characters: &[char]) {
        self.begin_change();
        let at = self.cursor;
        self.text.splice(at..at, characters.iter().copied());
        self.cursor = at + characters.len();
    }

    /// Deletes the characters from `start` to before `end`, and puts the cursor at `start`.
    fn delete(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        self.begin_change();
        self.text.drain(start..end);
        self.cursor = start;
    }

    fn begin_change(&mut self) {
        if !self.is_changing {
            self.undo.push(self.text.clone());
            self.redo.clear();
            self.is_changing = true;
        }
    }

    fn undo(&mut self) {
        if let Some(text) = self.undo.pop() {
            let current = std::mem::replace(&mut self.text, text);
            self.cursor = first_difference(&current, &self.text);
            self.redo.push(current);
        }
    }

    fn redo(&mut self) {
        if let Some(text) = self.redo.pop() {
            let current = std::mem::replace(&mut self.text, text);
            self.cursor = first_difference(&current, &self.text);
            self.undo.push(current);
        }
    }

    /// Repeats the last change, with `count` in place of its own when given.
    fn repeat(&mut self, count: Option<usize>) {
        let Some(change) = self.last_change.clone() else {
            return;
        };
        let command = match (change.command, count) {
            (command, None) => command,
            (
                Command::Operate {
                    operator, target, ..
                },
                count,
            ) => Command::Operate {
                operator,
                target,
                count,
            },
            (Command::Replace(character, _), count) => Command::Replace(character, count),
            (Command::ToggleCase(_), count) => Command::ToggleCase(count),
            (Command::Join(_), count) => Command::Join(count),
            (Command::Put { before, .. }, count) => Command::Put { before, count },
            (command, _) => command,
        };
        self.execute(command);
        if self.is_inserting() {
            for key in change.typed {
                self.type_key(key);
            }
            self.type_key(Key::Escape);
        }
    }

    /// Keeps the cursor on a character in normal mode: on the last character of its line at
    /// most, or at the start of an empty line, or past the text on the suggestion's next
    /// character. In visual mode the cursor may also stand past the last character, which
    /// selects the line break, as in vim with the default 'selection'.
    /// Ref: `adjust_cursor` and `nv_right` in vim's src/normal.c
    fn clamp(&mut self) {
        self.cursor = self.cursor.min(self.text.len());
        let is_on_suggestion = self.cursor == self.text.len() && !self.rest().is_empty();
        if self.is_visual() || is_on_suggestion {
            return;
        }
        let start = line_start(&self.text, self.cursor);
        let end = line_end(&self.text, self.cursor);
        if self.cursor >= end && end > start {
            self.cursor = end - 1;
        }
    }

    fn operate(&mut self, operator: Operator, range: Range) {
        self.register = Register {
            text: self.text[range.start..range.end].to_vec(),
            is_linewise: range.is_linewise,
        };
        match operator {
            Operator::Yank => self.cursor = range.origin,
            Operator::Delete if range.is_linewise => {
                // The lines go with one line break: the one after them, or before them at the
                // end of the text
                let (start, end) = if range.end < self.text.len() {
                    (range.start, range.end + 1)
                } else {
                    (range.start.saturating_sub(1), range.end)
                };
                self.delete(start, end);
                let start = line_start(&self.text, start.min(self.text.len()));
                self.cursor = first_non_blank(&self.text, start);
            }
            Operator::Delete => self.delete(range.start, range.end),
            Operator::Change => {
                // Changing whole lines keeps the first one's indentation, as Vim does with
                // autoindent
                let start = if range.is_linewise {
                    first_non_blank(&self.text, range.start)
                } else {
                    range.start
                };
                self.begin_change();
                self.text.drain(start..range.end);
                self.cursor = start;
                self.begin_session();
            }
        }
    }

    /// The range from the cursor to where `motion` goes through the text, as `operator` takes
    /// it.
    fn motion_range(
        &mut self,
        operator: Operator,
        motion: Motion,
        count: Option<usize>,
    ) -> Option<Range> {
        self.remember(motion);
        let from = self.cursor;
        let (to, kind) = self.target(&self.text, motion, count, Some(operator))?;
        let (start, end) = (from.min(to), from.max(to));
        let mut end = match kind {
            Kind::Linewise => return Some(self.lines_between(start, end)),
            Kind::Inclusive => (end + 1).min(line_end(&self.text, end)),
            Kind::Exclusive => end,
        };
        // When an exclusive motion ends at the start of a line, the range ends at the end of the
        // line before. When the range also starts in the indentation, it takes whole lines.
        // Ref: :help exclusive-linewise, and `do_pending` in vim's src/ops.c
        if kind == Kind::Exclusive
            && end == line_start(&self.text, end)
            && line_of(&self.text, end) > line_of(&self.text, start)
        {
            if is_in_indent(&self.text, start) {
                return Some(self.lines_between(start, end - 1));
            }
            end -= 1;
        }
        // A delete over more than one line takes whole lines when it starts in the indentation
        // and only blanks follow its end on the end's line, as vi's delete does.
        // Ref: `op_delete` in vim's src/ops.c
        if operator == Operator::Delete
            && line_of(&self.text, end) > line_of(&self.text, start)
            && is_in_indent(&self.text, start)
            && is_blank_to_line_end(&self.text, end)
        {
            return Some(self.lines_between(start, end));
        }
        Some(Range {
            start,
            end,
            is_linewise: false,
            origin: start,
        })
    }

    /// The lines from the cursor's on, `count` of them.
    fn lines_range(&self, count: Option<usize>) -> Range {
        let last = (line_of(&self.text, self.cursor) + count.unwrap_or(1) - 1)
            .min(line_count(&self.text) - 1);
        self.lines_between(self.cursor, line_bounds(&self.text, last).0)
    }

    fn lines_between(&self, first: usize, last: usize) -> Range {
        Range {
            start: line_start(&self.text, first),
            end: line_end(&self.text, last),
            is_linewise: true,
            origin: first,
        }
    }

    fn visual_range(&self) -> Option<Range> {
        let State::Visual {
            anchor,
            is_linewise,
        } = self.state
        else {
            return None;
        };
        let (start, end) = (anchor.min(self.cursor), anchor.max(self.cursor));
        if is_linewise {
            // When the anchor comes first, the operated text starts at the start of the anchor's
            // line, and else at the cursor. Ref: `do_pending` in vim's src/ops.c
            Some(Range {
                origin: line_start(&self.text, anchor).min(self.cursor),
                ..self.lines_between(start, end)
            })
        } else {
            Some(Range {
                start,
                end: (end + 1).min(self.text.len()),
                is_linewise: false,
                origin: start,
            })
        }
    }

    /// Notes what `motion` leaves for the motions after it, before it runs: the find that `;` and
    /// `,` repeat, and where `j` and `k` keep the cursor.
    /// Ref: `nv_dollar` in vim's src/normal.c, on `$` keeping the cursor at the end of the line
    fn remember(&mut self, motion: Motion) {
        match motion {
            Motion::Find(find, character) => self.last_find = Some((find, character)),
            Motion::Down | Motion::Up => self.goal = Some(self.goal()),
            Motion::LineEnd => self.goal = Some(Goal::LineEnd),
            _ => {}
        }
    }

    /// The goal of `j` and `k`: the one the last `j`, `k` or `$` kept, or else the cursor's column.
    fn goal(&self) -> Goal {
        (self.goal).unwrap_or(Goal::Column(
            self.cursor - line_start(&self.text, self.cursor),
        ))
    }

    /// Where the cursor stands at `goal` on the line from `start` to `end`. In normal mode it
    /// stands on the line's last character at most. In insert mode it can stand past the last
    /// character, to type at the line's end, and in visual mode too, to select the line break.
    /// Ref: `coladvance2` in vim's src/misc2.c
    fn advance(&self, start: usize, end: usize, goal: Goal) -> usize {
        let last = if self.is_inserting() || self.is_visual() {
            end
        } else {
            end.saturating_sub(1).max(start)
        };
        match goal {
            Goal::Column(column) => (start + column).min(last),
            Goal::LineEnd => last,
        }
    }

    /// Where `motion` takes the cursor through `text`, `count` times, with how an operator takes
    /// the text between. None when the motion fails, like `f` to a character the line lacks:
    /// the cursor stays and the operator is cancelled. `operator` is the pending operator, since
    /// in vim some motions, like `w`, stop somewhere else when an operator is pending. `text` is
    /// the editor's text, or the reach, which only adds to its end, so the cursor stands on the
    /// same character in both.
    fn target(
        &self,
        text: &[char],
        motion: Motion,
        count: Option<usize>,
        operator: Option<Operator>,
    ) -> Option<(usize, Kind)> {
        let times = count.unwrap_or(1);
        let at = self.cursor;
        let start = line_start(text, at);
        let end = line_end(text, at);
        let to = match motion {
            Motion::Left => {
                let to = at.saturating_sub(times).max(start);
                return (to < at).then_some((to, Kind::Exclusive));
            }
            Motion::Right | Motion::RightArrow => {
                let to = (at + times).min(end);
                return (to > at).then_some((to, Kind::Exclusive));
            }
            Motion::Down | Motion::Up => {
                let line = line_of(text, at);
                let target = if motion == Motion::Down {
                    (line + times).min(line_count(text) - 1)
                } else {
                    line.saturating_sub(times)
                };
                if target == line {
                    return None;
                }
                let (target_start, target_end) = line_bounds(text, target);
                let to = self.advance(target_start, target_end, self.goal());
                return Some((to, Kind::Linewise));
            }
            Motion::WordStart(is_big) => {
                // `cw` on a word changes to the word's end, as `ce` does, but when the cursor is
                // on the word's last character, it changes only that character. On blanks, `cw`
                // takes the same text as `dw`.
                // Ref: cpo-z, which vim sets by default, and cpo-w, which it does not
                let is_on_word = (text.get(at))
                    .is_some_and(|&character| !matches!(character, '\n' | ' ' | '\t'));
                let (walk, kind) = if operator == Some(Operator::Change) && is_on_word {
                    let walk = walk_to_word_end(text, at, times, is_big, true);
                    (walk, Kind::Inclusive)
                } else {
                    let walk = walk_to_word_start(text, at, times, is_big, operator.is_some());
                    (walk, Kind::Exclusive)
                };
                return Some(self.forward_word_target(text, walk, kind));
            }
            Motion::WordEnd(is_big) => {
                let walk = walk_to_word_end(text, at, times, is_big, false);
                return Some(self.forward_word_target(text, walk, Kind::Inclusive));
            }
            Motion::WordBack(is_big) => {
                let walk = walk_back_to_word_start(text, at, times, is_big);
                return backward_word_target(walk, Kind::Exclusive, operator);
            }
            Motion::WordEndBack(is_big) => {
                let walk = walk_back_to_word_end(text, at, times, is_big);
                return backward_word_target(walk, Kind::Inclusive, operator);
            }
            Motion::LineStart => return Some((start, Kind::Exclusive)),
            Motion::FirstNonBlank => return Some((first_non_blank(text, start), Kind::Exclusive)),
            Motion::LineEnd => {
                let line = (line_of(text, at) + times - 1).min(line_count(text) - 1);
                let (line_start, line_end) = line_bounds(text, line);
                // Never back, from a cursor on the suggestion past the text's last character
                let to = self.advance(line_start, line_end, Goal::LineEnd).max(at);
                return Some((to, Kind::Inclusive));
            }
            Motion::FirstLine | Motion::LastLine => {
                let last = line_count(text) - 1;
                let line = match (motion, count) {
                    (_, Some(number)) => (number - 1).min(last),
                    (Motion::FirstLine, None) => 0,
                    (_, None) => last,
                };
                let line_start = line_bounds(text, line).0;
                return Some((first_non_blank(text, line_start), Kind::Linewise));
            }
            Motion::Find(find, character) => self.find(text, find, character, times)?,
            Motion::RepeatFind(is_reversed) => {
                let (find, character) = self.last_find?;
                let find = if is_reversed { reverse(find) } else { find };
                self.find(text, find, character, times)?
            }
        };
        Some(to)
    }

    /// The `times`-th `character` from the cursor on its line in `text`, as `find` goes.
    fn find(
        &self,
        text: &[char],
        find: Find,
        character: char,
        times: usize,
    ) -> Option<(usize, Kind)> {
        let at = self.cursor;
        let (start, end) = (line_start(text, at), line_end(text, at));
        match find {
            Find::Forward | Find::ForwardBefore => {
                let found = (at + 1..end)
                    .filter(|&index| text[index] == character)
                    .nth(times - 1)?;
                let to = if find == Find::Forward {
                    found
                } else {
                    found - 1
                };
                Some((to, Kind::Inclusive))
            }
            Find::Backward | Find::BackwardAfter => {
                let found = (start..at)
                    .rev()
                    .filter(|&index| text[index] == character)
                    .nth(times - 1)?;
                let to = if find == Find::Backward {
                    found
                } else {
                    found + 1
                };
                Some((to, Kind::Exclusive))
            }
        }
    }

    /// The range of a text object around the cursor, none when the cursor is in none.
    fn object_range(&self, object: Object) -> Option<Range> {
        let (start, end) = match object.kind {
            ObjectKind::Word(is_big) => self.word_object(is_big, object.is_around)?,
            ObjectKind::Quote(quote) => {
                let (open, close) = self.quotes(quote)?;
                if object.is_around {
                    // Around quotes takes the whitespace after them, or else before them
                    let blank = |index: usize| matches!(self.text.get(index), Some(' ' | '\t'));
                    let (mut start, mut end) = (open, close + 1);
                    while blank(end) {
                        end += 1;
                    }
                    if end == close + 1 {
                        while start > line_start(&self.text, open) && blank(start - 1) {
                            start -= 1;
                        }
                    }
                    (start, end)
                } else {
                    (open + 1, close)
                }
            }
            ObjectKind::Pair(open, close) => {
                let (open_at, close_at) = self.pair(open, close)?;
                if object.is_around {
                    (open_at, close_at + 1)
                } else {
                    (open_at + 1, close_at)
                }
            }
        };
        Some(Range {
            start,
            end,
            is_linewise: false,
            origin: start,
        })
    }

    /// A word, or the whitespace the cursor is on, with the whitespace after it when around,
    /// or else before it.
    fn word_object(&self, is_big: bool, is_around: bool) -> Option<(usize, usize)> {
        let at = self.cursor;
        let (line_start, line_end) = (line_start(&self.text, at), line_end(&self.text, at));
        if at >= line_end {
            return None;
        }
        let kind = class(self.text[at], is_big);
        let same = |index: usize| class(self.text[index], is_big) == kind;
        let mut start = at;
        while start > line_start && same(start - 1) {
            start -= 1;
        }
        let mut end = at + 1;
        while end < line_end && same(end) {
            end += 1;
        }
        if !is_around {
            return Some((start, end));
        }
        let is_blank = |index: usize| class(self.text[index], is_big) == Class::Blank;
        if kind == Class::Blank {
            // Around whitespace takes the word after it too
            let after = class_of(&self.text, end, is_big);
            while end < line_end && class(self.text[end], is_big) == after {
                end += 1;
            }
            return Some((start, end));
        }
        let word_end = end;
        while end < line_end && is_blank(end) {
            end += 1;
        }
        if end == word_end {
            while start > line_start && is_blank(start - 1) {
                start -= 1;
            }
        }
        Some((start, end))
    }

    /// The quotes on the cursor's line around it, or else the first pair after it.
    fn quotes(&self, quote: char) -> Option<(usize, usize)> {
        let at = self.cursor;
        let positions: Vec<usize> = (line_start(&self.text, at)..line_end(&self.text, at))
            .filter(|&index| self.text[index] == quote)
            .collect();
        positions
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[open, close]| (open, close))
            .find(|&(_, close)| close >= at)
    }

    /// The innermost `open` and `close` around the cursor, across lines.
    fn pair(&self, open: char, close: char) -> Option<(usize, usize)> {
        let at = self.cursor.min(self.text.len().checked_sub(1)?);
        let mut depth = 0;
        let mut index = at;
        let open_at = loop {
            let character = self.text[index];
            if character == close && index != at {
                depth += 1;
            } else if character == open {
                if depth == 0 {
                    break index;
                }
                depth -= 1;
            }
            index = index.checked_sub(1)?;
        };
        let mut depth = 0;
        let close_at = (open_at + 1..self.text.len()).find(|&index| {
            let character = self.text[index];
            if character == open {
                depth += 1;
            } else if character == close {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        })?;
        Some((open_at, close_at))
    }

    fn replace_characters(&mut self, character: char, count: Option<usize>) {
        let times = count.unwrap_or(1);
        let end = self.cursor + times;
        // Short of characters on its line, r replaces none
        if end > line_end(&self.text, self.cursor) {
            return;
        }
        self.begin_change();
        self.text[self.cursor..end].fill(character);
        self.cursor = end - 1;
    }

    fn toggle_case(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        self.begin_change();
        for character in &mut self.text[start..end] {
            let toggled: Vec<char> = if character.is_uppercase() {
                character.to_lowercase().collect()
            } else {
                character.to_uppercase().collect()
            };
            // A character whose other case takes several characters stays as it is
            if let [toggled] = toggled[..] {
                *character = toggled;
            }
        }
    }

    /// Joins the cursor's line with the `joins` lines below it, with one space between each
    /// two, where the line below has text.
    fn join(&mut self, joins: usize) {
        for _ in 0..joins {
            let line_end = line_end(&self.text, self.cursor);
            if line_end >= self.text.len() {
                return;
            }
            self.begin_change();
            let mut next = line_end + 1;
            while next < self.text.len() && matches!(self.text[next], ' ' | '\t') {
                next += 1;
            }
            let is_next_empty = next >= self.text.len() || self.text[next] == '\n';
            let is_left_empty = line_end == line_start(&self.text, line_end);
            let separator: &[char] = if is_next_empty || is_left_empty {
                &[]
            } else {
                &[' ']
            };
            self.text.splice(line_end..next, separator.iter().copied());
            self.cursor = line_end;
        }
    }

    fn put(&mut self, before: bool, times: usize) {
        if self.register.text.is_empty() && !self.register.is_linewise {
            return;
        }
        self.begin_change();
        let text = &self.register.text;
        if self.register.is_linewise {
            let mut block = Vec::new();
            for _ in 0..times {
                block.extend_from_slice(text);
                block.push('\n');
            }
            let at = if before {
                line_start(&self.text, self.cursor)
            } else {
                // The block goes after the line's break, which the text's last line lacks
                block.pop();
                block.insert(0, '\n');
                line_end(&self.text, self.cursor)
            };
            self.text.splice(at..at, block);
            let first_line = if before { at } else { at + 1 };
            self.cursor = first_non_blank(&self.text, first_line);
        } else {
            let at = if before
                || line_start(&self.text, self.cursor) == line_end(&self.text, self.cursor)
            {
                self.cursor
            } else {
                // After a cursor on the suggestion, at the text's end
                (self.cursor + 1).min(self.text.len())
            };
            let block: Vec<char> = text.repeat(times);
            let length = block.len();
            self.text.splice(at..at, block);
            self.cursor = at + length - 1;
        }
    }

    /// Puts the register in place of the visual selection, which then fills the register.
    fn put_over_selection(&mut self) {
        let Some(range) = self.visual_range() else {
            return;
        };
        let register = self.register.clone();
        self.state = State::Normal;
        self.begin_change();
        let removed = self
            .text
            .splice(range.start..range.end, register.text.iter().copied());
        let removed = removed.collect();
        self.register = Register {
            text: removed,
            is_linewise: range.is_linewise,
        };
        self.cursor = (range.start + register.text.len()).saturating_sub(1);
    }

    /// Enters insert mode where the cursor lands as `insert` says, through the reach, as for an
    /// exclusive move: `a` takes the character under the cursor when it is the suggestion's, and
    /// `A` all of the line.
    fn insert(&mut self, insert: Insert) {
        self.begin_change();
        let at = self.cursor;
        let reach = self.reach();
        let (start, end) = (line_start(&reach, at), line_end(&reach, at));
        let to = match insert {
            Insert::Before => at,
            Insert::After => (at + 1).min(end),
            Insert::LineStart => first_non_blank(&reach, start),
            Insert::LineEnd => end,
        };
        self.land(to, Kind::Exclusive);
        self.begin_session();
    }

    /// Enters insert mode on a new line below the cursor's line, or above it. The new line is a
    /// change, so it goes through the text alone.
    fn open_line(&mut self, below: bool) {
        self.begin_change();
        let at = if below {
            line_end(&self.text, self.cursor)
        } else {
            line_start(&self.text, self.cursor)
        };
        self.text.insert(at, '\n');
        self.cursor = if below { at + 1 } else { at };
        self.begin_session();
    }

    /// Where `w` or `e` takes the cursor from `walk` through `text`, with how an operator takes
    /// the text between. They never fail: when the text ends first, the cursor stays where the
    /// walk stopped, and an operator takes the text up to there.
    /// Ref: `nv_wordcmd` and `adjust_cursor` in vim's src/normal.c
    fn forward_word_target(&self, text: &[char], walk: Walk, kind: Kind) -> (usize, Kind) {
        // When the walk stops past the last character of a line, the cursor moves back onto
        // that character, and an operator includes it. In visual mode the cursor stays past the
        // character, which selects the line break.
        let to = walk.to;
        let is_past_line = to > line_start(text, to) && to == line_end(text, to);
        if to > self.cursor && is_past_line && !self.is_visual() {
            return (to - 1, Kind::Inclusive);
        }
        (to, kind)
    }
}

fn line_start(text: &[char], at: usize) -> usize {
    text[..at.min(text.len())]
        .iter()
        .rposition(|&character| character == '\n')
        .map_or(0, |line_break| line_break + 1)
}

/// The index of the line break that ends the line `at` is on, or the text's length.
fn line_end(text: &[char], at: usize) -> usize {
    let at = at.min(text.len());
    text[at..]
        .iter()
        .position(|&character| character == '\n')
        .map_or(text.len(), |offset| at + offset)
}

fn line_of(text: &[char], at: usize) -> usize {
    text[..at.min(text.len())]
        .iter()
        .filter(|&&character| character == '\n')
        .count()
}

fn line_count(text: &[char]) -> usize {
    line_of(text, text.len()) + 1
}

/// The start and the end of the line with `number`, counted from 0.
fn line_bounds(text: &[char], number: usize) -> (usize, usize) {
    let start = if number == 0 {
        0
    } else {
        text.iter()
            .enumerate()
            .filter(|&(_, &character)| character == '\n')
            .nth(number - 1)
            .map_or(text.len(), |(index, _)| index + 1)
    };
    (start, line_end(text, start))
}

fn first_non_blank(text: &[char], line_start: usize) -> usize {
    let end = line_end(text, line_start);
    (line_start..end)
        .find(|&index| !matches!(text[index], ' ' | '\t'))
        .unwrap_or(end)
}

/// Whether only blanks come from `at` to its line's end.
fn is_blank_to_line_end(text: &[char], at: usize) -> bool {
    text[at..line_end(text, at)]
        .iter()
        .all(|&character| matches!(character, ' ' | '\t'))
}

/// Whether only blanks come before `at` in its line, vim's `inindent(0)`.
fn is_in_indent(text: &[char], at: usize) -> bool {
    text[line_start(text, at)..at]
        .iter()
        .all(|&character| matches!(character, ' ' | '\t'))
}

/// The class of `character` for a word motion, or for a WORD motion when `is_big`, where every
/// character but a blank is `Word`.
fn class(character: char, is_big: bool) -> Class {
    match word_class::class(character) {
        Class::Blank => Class::Blank,
        _ if is_big => Class::Word,
        class => class,
    }
}

/// The class of the character at `at`, whitespace past the text's end.
fn class_of(text: &[char], at: usize, is_big: bool) -> Class {
    text.get(at)
        .map_or(Class::Blank, |&character| class(character, is_big))
}

/// Where a word motion stopped, and whether it moved its whole count before the text's start or
/// end stopped it. As in vim, the cursor goes to where the motion stopped either way, and each
/// command decides what a motion that fell short does to a pending operator.
#[derive(Clone, Copy)]
struct Walk {
    to: usize,
    is_whole: bool,
}

/// What a step forward of a `Walker` crossed.
/// Ref: `inc` in vim's src/misc2.c, which tells these apart by its return value
#[derive(Clone, Copy, PartialEq)]
enum Step {
    /// Onto another character of the line.
    InLine,
    /// Off the line's characters: onto its end, or from there onto the next line.
    LeavesLine,
}

/// A cursor that steps through the text a character at a time, as vim's word motions step
/// through a buffer. Each line has a position past its last character: its line break, or the
/// text's end for the last line. That position stands for the NUL at the end of a line in vim,
/// and the cursor stops on it as vim's does.
struct Walker<'a> {
    text: &'a [char],
    at: usize,
    is_big: bool,
}

impl Walker<'_> {
    fn new(text: &[char], at: usize, is_big: bool) -> Walker<'_> {
        Walker { text, at, is_big }
    }

    /// The class of the character at the cursor, where a line's end is blank.
    /// Ref: `cls` in vim's src/textobject.c
    fn class(&self) -> Class {
        class_of(self.text, self.at, self.is_big)
    }

    fn is_at_line_end(&self) -> bool {
        self.text
            .get(self.at)
            .is_none_or(|&character| character == '\n')
    }

    fn is_on_empty_line(&self) -> bool {
        self.is_at_line_end() && (self.at == 0 || self.text[self.at - 1] == '\n')
    }

    /// Steps forward, from a line's end onto the next line's start. At the text's end, stays
    /// and returns None. Ref: `inc` in vim's src/misc2.c
    fn forward(&mut self) -> Option<Step> {
        if self.at == self.text.len() {
            return None;
        }
        let was_at_line_end = self.is_at_line_end();
        self.at += 1;
        Some(if was_at_line_end || self.is_at_line_end() {
            Step::LeavesLine
        } else {
            Step::InLine
        })
    }

    /// Steps back, from a line's start onto the end of the line before. At the text's start,
    /// stays and returns false. Ref: `dec` in vim's src/misc2.c
    fn back(&mut self) -> bool {
        let Some(at) = self.at.checked_sub(1) else {
            return false;
        };
        self.at = at;
        true
    }

    /// Steps forward past the characters of `class`, and tells whether the text's end stopped
    /// it. Ref: `skip_chars` in vim's src/textobject.c
    fn skip_forward(&mut self, class: Class) -> bool {
        while self.class() == class {
            if self.forward().is_none() {
                return true;
            }
        }
        false
    }

    /// Steps back past the characters of `class`, and tells whether the text's start stopped
    /// it. Ref: `skip_chars` in vim's src/textobject.c
    fn skip_back(&mut self, class: Class) -> bool {
        while self.class() == class {
            if !self.back() {
                return true;
            }
        }
        false
    }

    fn whole(&self) -> Walk {
        Walk {
            to: self.at,
            is_whole: true,
        }
    }

    fn fell_short(&self) -> Walk {
        Walk {
            to: self.at,
            is_whole: false,
        }
    }
}

/// Where `b` or `ge` takes the cursor, from `walk`. When the text's start stopped the walk
/// before its count ran out, the motion cancels a pending operator, and without an operator
/// the cursor still goes to where the walk stopped.
/// Ref: `nv_bck_word`, and `nv_g_cmd` for `ge`, in vim's src/normal.c
fn backward_word_target(
    walk: Walk,
    kind: Kind,
    operator: Option<Operator>,
) -> Option<(usize, Kind)> {
    (walk.is_whole || operator.is_none()).then_some((walk.to, kind))
}

/// Where `w` goes, `count` times, or `W` when `is_big`: the next word's start, or an empty
/// line. With `stops_at_line_end`, the last count stops at the end of its line instead of at
/// the next line's first word, as vim's `w` does when an operator is pending.
/// Ref: `fwd_word` in vim's src/textobject.c
fn walk_to_word_start(
    text: &[char],
    at: usize,
    count: usize,
    is_big: bool,
    stops_at_line_end: bool,
) -> Walk {
    let mut walker = Walker::new(text, at, is_big);
    for left in (0..count).rev() {
        let start = walker.class();
        let is_last_line = !text[walker.at..].contains(&'\n');
        let stops = stops_at_line_end && left == 0;
        match walker.forward() {
            None => return walker.fell_short(),
            Some(Step::LeavesLine) if is_last_line => return walker.fell_short(),
            Some(Step::LeavesLine) if stops => return walker.whole(),
            Some(_) => {}
        }
        let ends = |step: Option<Step>| step.is_none_or(|step| stops && step == Step::LeavesLine);
        while start != Class::Blank && walker.class() == start {
            if ends(walker.forward()) {
                return walker.whole();
            }
        }
        while walker.class() == Class::Blank && !walker.is_on_empty_line() {
            if ends(walker.forward()) {
                return walker.whole();
            }
        }
    }
    walker.whole()
}

/// Where `e` goes, `count` times, or `E` when `is_big`: the end of the word the cursor is in,
/// or of the next one when it is on the end already or on blanks, past empty lines. With
/// `stops_on_end`, the first count does not move a cursor that is on a word's end, as vim's
/// `cw` does.
/// Ref: `end_word` in vim's src/textobject.c, which vim calls with `empty` false for `e`
fn walk_to_word_end(
    text: &[char],
    at: usize,
    count: usize,
    is_big: bool,
    stops_on_end: bool,
) -> Walk {
    let mut walker = Walker::new(text, at, is_big);
    for time in 0..count {
        let start = walker.class();
        if walker.forward().is_none() {
            return walker.fell_short();
        }
        // Inside a word, go to its end. Else go to the next word's end, unless the cursor stays
        let is_in_word = start != Class::Blank && walker.class() == start;
        let stays = stops_on_end && time == 0 && start != Class::Blank;
        let reaches_text_end = if is_in_word {
            walker.skip_forward(start)
        } else if stays {
            false
        } else {
            walker.skip_forward(Class::Blank) || walker.skip_forward(walker.class())
        };
        if reaches_text_end {
            return walker.fell_short();
        }
        // The walk went one past the word's end
        walker.back();
    }
    walker.whole()
}

/// Where `b` goes, `count` times, or `B` when `is_big`: the start of the word the cursor is
/// in, or of the one before when it is on the start already or on blanks, or an empty line.
/// Ref: `bck_word` in vim's src/textobject.c, which vim calls with `stop` false for `b`
fn walk_back_to_word_start(text: &[char], at: usize, count: usize, is_big: bool) -> Walk {
    let mut walker = Walker::new(text, at, is_big);
    for _ in 0..count {
        if !walker.back() {
            return walker.fell_short();
        }
        while walker.class() == Class::Blank && !walker.is_on_empty_line() {
            if !walker.back() {
                return walker.whole();
            }
        }
        if walker.is_on_empty_line() {
            continue;
        }
        if walker.skip_back(walker.class()) {
            return walker.whole();
        }
        // The walk went one before the word's start
        walker.forward();
    }
    walker.whole()
}

/// Where `ge` goes, `count` times, or `gE` when `is_big`: the end of the word before the
/// cursor's, or an empty line.
/// Ref: `bckend_word` in vim's src/textobject.c, which vim calls with `eol` false for `ge`
fn walk_back_to_word_end(text: &[char], at: usize, count: usize, is_big: bool) -> Walk {
    let mut walker = Walker::new(text, at, is_big);
    for _ in 0..count {
        let start = walker.class();
        if !walker.back() {
            return walker.fell_short();
        }
        if start != Class::Blank && walker.skip_back(start) {
            return walker.whole();
        }
        while walker.class() == Class::Blank && !walker.is_on_empty_line() {
            if !walker.back() {
                return walker.whole();
            }
        }
    }
    walker.whole()
}

/// Where two texts start to differ, which is where a change undone or redone starts.
fn first_difference(text: &[char], other: &[char]) -> usize {
    text.iter()
        .zip(other)
        .position(|(character, other)| character != other)
        .unwrap_or(text.len().min(other.len()))
}

fn reverse(find: Find) -> Find {
    match find {
        Find::Forward => Find::Backward,
        Find::ForwardBefore => Find::BackwardAfter,
        Find::Backward => Find::Forward,
        Find::BackwardAfter => Find::ForwardBefore,
    }
}

/// Whether `.` repeats the command, which changes the text outside visual mode.
fn is_change(command: Command) -> bool {
    match command {
        Command::Operate { operator, .. } => operator != Operator::Yank,
        Command::Replace(..)
        | Command::ToggleCase(_)
        | Command::Join(_)
        | Command::Put { .. }
        | Command::Insert(_)
        | Command::Open { .. } => true,
        _ => false,
    }
}

fn key_of(event: &KeyEvent) -> Option<Key> {
    let is_control = event.modifiers.contains(Modifiers::CONTROL);
    Some(match event.code {
        KeyCode::Char(character) if is_control => Key::Control(character),
        KeyCode::Char(character) => Key::Char(character),
        KeyCode::Escape => Key::Escape,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        _ => return None,
    })
}

/// The command the keys typed so far make in normal or visual mode, or how far they are from
/// one.
fn parse(keys: &[Key], is_visual: bool) -> Parse {
    let (count, keys) = split_count(keys);
    let Some((&first, rest)) = keys.split_first() else {
        return Parse::Incomplete;
    };
    if is_visual {
        return parse_visual(first, rest, keys, count);
    }
    let operate = |operator, target| Command::Operate {
        operator,
        target,
        count,
    };
    let command = match (first, rest) {
        (Key::Char('d' | 'c' | 'y'), _) => return parse_operator(first, rest, count),
        (Key::Char('x') | Key::Delete, []) => {
            operate(Operator::Delete, Target::Motion(Motion::Right))
        }
        (Key::Char('X'), []) => operate(Operator::Delete, Target::Motion(Motion::Left)),
        (Key::Char('D'), []) => operate(Operator::Delete, Target::Motion(Motion::LineEnd)),
        (Key::Char('C'), []) => operate(Operator::Change, Target::Motion(Motion::LineEnd)),
        (Key::Char('s'), []) => operate(Operator::Change, Target::Motion(Motion::Right)),
        (Key::Char('S'), []) => operate(Operator::Change, Target::Lines),
        (Key::Char('r'), []) => return Parse::Incomplete,
        (Key::Char('r'), [Key::Char(character)]) => Command::Replace(*character, count),
        (Key::Char('~'), []) => Command::ToggleCase(count),
        (Key::Char('J'), []) => Command::Join(count),
        (Key::Char('p'), []) => Command::Put {
            before: false,
            count,
        },
        (Key::Char('P'), []) => Command::Put {
            before: true,
            count,
        },
        (Key::Char('u'), []) => Command::Undo,
        (Key::Control('r'), []) => Command::Redo,
        (Key::Char('.'), []) => Command::Repeat(count),
        (Key::Char('i'), []) => Command::Insert(Insert::Before),
        (Key::Char('a'), []) => Command::Insert(Insert::After),
        (Key::Char('I'), []) => Command::Insert(Insert::LineStart),
        (Key::Char('A'), []) => Command::Insert(Insert::LineEnd),
        (Key::Char('o'), []) => Command::Open { below: true },
        (Key::Char('O'), []) => Command::Open { below: false },
        (Key::Char('v'), []) => Command::Visual(Mode::Visual),
        (Key::Char('V'), []) => Command::Visual(Mode::VisualLine),
        (Key::Escape, []) => Command::Cancel,
        _ => {
            return match parse_motion(keys) {
                Ok(motion) => Parse::Command(Command::Move(motion, count)),
                Err(parse) => parse,
            };
        }
    };
    Parse::Command(command)
}

/// An operator, then its target: a count, and a motion, a text object, or the operator again.
fn parse_operator(first: Key, rest: &[Key], count: Option<usize>) -> Parse {
    let operator = match first {
        Key::Char('d') => Operator::Delete,
        Key::Char('c') => Operator::Change,
        _ => Operator::Yank,
    };
    let (second_count, rest) = split_count(rest);
    // Counts multiply, so 2d3w deletes six words
    let count = match (count, second_count) {
        (Some(first), Some(second)) => Some(first * second),
        (first, second) => first.or(second),
    };
    let target = match rest {
        [] => return Parse::Incomplete,
        [key] if *key == first => Target::Lines,
        [Key::Char(kind @ ('i' | 'a')), object @ ..] => match parse_object(*kind == 'a', object) {
            Ok(object) => Target::Object(object),
            Err(parse) => return parse,
        },
        motion => match parse_motion(motion) {
            Ok(motion) => Target::Motion(motion),
            Err(parse) => return parse,
        },
    };
    Parse::Command(Command::Operate {
        operator,
        target,
        count,
    })
}

fn parse_visual(first: Key, rest: &[Key], keys: &[Key], count: Option<usize>) -> Parse {
    let command = match (first, rest) {
        (Key::Char('d' | 'x') | Key::Delete, []) => Command::VisualOperate(Operator::Delete),
        (Key::Char('c' | 's'), []) => Command::VisualOperate(Operator::Change),
        (Key::Char('y'), []) => Command::VisualOperate(Operator::Yank),
        (Key::Char('~'), []) => Command::VisualToggleCase,
        (Key::Char('J'), []) => Command::VisualJoin,
        (Key::Char('p' | 'P'), []) => Command::VisualPut,
        (Key::Char('v'), []) => Command::Visual(Mode::Visual),
        (Key::Char('V'), []) => Command::Visual(Mode::VisualLine),
        (Key::Escape, []) => Command::Visual(Mode::Normal),
        (Key::Char(kind @ ('i' | 'a')), object) => match parse_object(kind == 'a', object) {
            Ok(object) => Command::VisualObject(object),
            Err(parse) => return parse,
        },
        _ => {
            return match parse_motion(keys) {
                Ok(motion) => Parse::Command(Command::Move(motion, count)),
                Err(parse) => parse,
            };
        }
    };
    Parse::Command(command)
}

fn parse_motion(keys: &[Key]) -> Result<Motion, Parse> {
    Ok(match keys {
        [] | [Key::Char('g' | 'f' | 't' | 'F' | 'T')] => return Err(Parse::Incomplete),
        [Key::Char('h') | Key::Left | Key::Backspace] => Motion::Left,
        [Key::Char('l' | ' ')] => Motion::Right,
        [Key::Right] => Motion::RightArrow,
        [Key::Char('j') | Key::Down] => Motion::Down,
        [Key::Char('k') | Key::Up] => Motion::Up,
        [Key::Char('w')] => Motion::WordStart(false),
        [Key::Char('W')] => Motion::WordStart(true),
        [Key::Char('b')] => Motion::WordBack(false),
        [Key::Char('B')] => Motion::WordBack(true),
        [Key::Char('e')] => Motion::WordEnd(false),
        [Key::Char('E')] => Motion::WordEnd(true),
        [Key::Char('0') | Key::Home] => Motion::LineStart,
        [Key::Char('^')] => Motion::FirstNonBlank,
        [Key::Char('$') | Key::End] => Motion::LineEnd,
        [Key::Char('g'), Key::Char('g')] => Motion::FirstLine,
        [Key::Char('g'), Key::Char('e')] => Motion::WordEndBack(false),
        [Key::Char('g'), Key::Char('E')] => Motion::WordEndBack(true),
        [Key::Char('G')] => Motion::LastLine,
        [Key::Char(';')] => Motion::RepeatFind(false),
        [Key::Char(',')] => Motion::RepeatFind(true),
        [Key::Char(find), Key::Char(character)] => {
            let find = match find {
                'f' => Find::Forward,
                't' => Find::ForwardBefore,
                'F' => Find::Backward,
                'T' => Find::BackwardAfter,
                _ => return Err(Parse::Invalid),
            };
            Motion::Find(find, *character)
        }
        _ => return Err(Parse::Invalid),
    })
}

fn parse_object(is_around: bool, keys: &[Key]) -> Result<Object, Parse> {
    let kind = match keys {
        [] => return Err(Parse::Incomplete),
        [Key::Char('w')] => ObjectKind::Word(false),
        [Key::Char('W')] => ObjectKind::Word(true),
        [Key::Char(quote @ ('"' | '\'' | '`'))] => ObjectKind::Quote(*quote),
        [Key::Char('(' | ')' | 'b')] => ObjectKind::Pair('(', ')'),
        [Key::Char('[' | ']')] => ObjectKind::Pair('[', ']'),
        [Key::Char('{' | '}' | 'B')] => ObjectKind::Pair('{', '}'),
        [Key::Char('<' | '>')] => ObjectKind::Pair('<', '>'),
        _ => return Err(Parse::Invalid),
    };
    Ok(Object { is_around, kind })
}

/// The count at the start of `keys`, and the keys after it. A count starts with 1 to 9, since 0
/// alone moves to the line's start.
fn split_count(keys: &[Key]) -> (Option<usize>, &[Key]) {
    let digits = keys
        .iter()
        .enumerate()
        .take_while(|&(index, key)| match key {
            Key::Char('1'..='9') => true,
            Key::Char('0') => index > 0,
            _ => false,
        })
        .count();
    if digits == 0 {
        return (None, keys);
    }
    let count = keys[..digits]
        .iter()
        .filter_map(|key| match key {
            Key::Char(digit) => digit.to_digit(10),
            _ => None,
        })
        .fold(0, |count, digit| count * 10 + digit as usize);
    (Some(count), &keys[digits..])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys in `keys`, where `<Esc>`, `<BS>`, `<Right>`, `<End>` and `<C-x>` name the keys
    /// without a character of their own.
    pub(super) fn events(keys: &str) -> Vec<KeyEvent> {
        let mut events = Vec::new();
        let mut rest = keys;
        while let Some(character) = rest.chars().next() {
            if character == '<'
                && let Some(end) = rest.find('>')
                && end > 1
            {
                let name = &rest[1..end];
                let event = match name {
                    "Esc" => Some(KeyEvent::new(KeyCode::Escape, Modifiers::NONE)),
                    "BS" => Some(KeyEvent::new(KeyCode::Backspace, Modifiers::NONE)),
                    "Right" => Some(KeyEvent::new(KeyCode::Right, Modifiers::NONE)),
                    "End" => Some(KeyEvent::new(KeyCode::End, Modifiers::NONE)),
                    _ => name.strip_prefix("C-").and_then(|key| {
                        let key = key.chars().next()?;
                        Some(KeyEvent::new(KeyCode::Char(key), Modifiers::CONTROL))
                    }),
                };
                if let Some(event) = event {
                    events.push(event);
                    rest = &rest[end + 1..];
                    continue;
                }
            }
            events.push(KeyEvent::new(KeyCode::Char(character), Modifiers::NONE));
            rest = &rest[character.len_utf8()..];
        }
        events
    }

    /// An editor in normal mode on `text` at its first character, after `keys`.
    pub(super) fn after(text: &str, keys: &str) -> Editor {
        let mut editor = Editor::new(text);
        editor.state = State::Normal;
        editor.cursor = 0;
        for event in events(keys) {
            editor.press(&event);
        }
        editor
    }

    /// The text with `|` before the cursor's character.
    fn shown(editor: &Editor) -> String {
        let mut text = editor.text.clone();
        text.insert(editor.cursor, '|');
        text.into_iter().collect()
    }

    #[test]
    fn an_operator_works_with_every_motion() {
        let cases = [
            ("foo bar baz", "dw", "|bar baz"),
            ("foo bar baz", "de", "| bar baz"),
            ("foo bar baz", "wdb", "|bar baz"),
            ("foo bar baz", "d$", "|"),
            ("foo bar baz", "wd0", "|bar baz"),
            ("foo bar baz", "dfa", "|r baz"),
            ("foo bar baz", "dta", "|ar baz"),
            ("foo bar baz", "$dFa", "foo bar b|z"),
            ("foo bar baz", "2dw", "|baz"),
            ("foo bar baz", "d2w", "|baz"),
            ("a b c d e f g", "2d3w", "|g"),
        ];
        for (text, keys, expected) in cases {
            assert_eq!(shown(&after(text, keys)), expected, "{keys} on {text}");
        }
    }

    #[test]
    fn change_word_changes_to_the_word_end() {
        assert_eq!(shown(&after("foo bar baz", "cwX<Esc>")), "|X bar baz");
        assert_eq!(shown(&after("foo bar", "llcwX<Esc>")), "fo|X bar");
    }

    #[test]
    fn a_replaced_text_has_no_stop_for_ctrl_w() {
        let key = |code| KeyEvent::new(code, Modifiers::NONE);
        let mut editor = Editor::new("abc");
        // The cursor keys move the session's stop to where they leave the cursor, after "ab"
        editor.press(&key(KeyCode::Left));
        editor.replace("");
        for character in "something".chars() {
            editor.press(&key(KeyCode::Char(character)));
        }
        editor.press(&KeyEvent::new(KeyCode::Char('w'), Modifiers::CONTROL));
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn a_replaced_text_ends_the_session_so_dot_repeats_only_its_own_change() {
        let mut editor = Editor::new("");
        for event in events("<Esc>Afoo") {
            editor.press(&event);
        }
        editor.replace("");
        for event in events("bar<Esc>.") {
            editor.press(&event);
        }
        // `.` repeats `Afoo`, the last command: "bar" is typing in the session the replace began
        assert_eq!(editor.text(), "barfoo");
    }

    #[test]
    fn a_replaced_text_is_one_undo_step_apart_from_the_typing_around_it() {
        let mut editor = Editor::new("");
        for event in events("hello") {
            editor.press(&event);
        }
        editor.replace("x");
        for event in events("y<Esc>u") {
            editor.press(&event);
        }
        assert_eq!(editor.text(), "x");
        for event in events("u") {
            editor.press(&event);
        }
        assert_eq!(editor.text(), "hello");
    }

    #[test]
    fn word_motions_stop_where_the_text_ends() {
        assert_eq!(shown(&after("foo bar   ", "eee")), "foo bar  | ");
        assert_eq!(shown(&after("foo bar   ", "wede")), "foo b|a");
        assert_eq!(shown(&after("foo bar", "w3b")), "|foo bar");
        assert_eq!(shown(&after("foo bar", "w3db")), "|bar");
        assert_eq!(shown(&after("foo bar", "dbx")), "|oo bar");
    }

    #[test]
    fn ge_goes_back_to_the_previous_word_end() {
        assert_eq!(shown(&after("foo bar baz", "$ge")), "foo ba|r baz");
        assert_eq!(shown(&after("foo bar baz", "$dge")), "foo b|a");
    }

    #[test]
    fn delete_word_on_the_last_word_keeps_the_line_break() {
        assert_eq!(shown(&after("foo bar\nbaz", "wdw")), "foo| \nbaz");
    }

    #[test]
    fn text_objects_work_with_every_operator() {
        let cases = [
            ("foo bar baz", "wdiw", "foo | baz"),
            ("foo bar baz", "wdaw", "foo |baz"),
            ("say \"hi there\" now", "fhdi\"", "say \"|\" now"),
            ("say \"hi there\" now", "fhda\"", "say |now"),
            ("f(a, (b))", "fbdi(", "f(a, (|))"),
            ("f(a, (b))", "fadi(", "f(|)"),
            ("x [1, 2] y", "f1da[", "x | y"),
            ("x {a} y", "faci{", "x {|} y"),
        ];
        for (text, keys, expected) in cases {
            assert_eq!(shown(&after(text, keys)), expected, "{keys} on {text}");
        }
    }

    #[test]
    fn whole_lines_go_and_come_back_whole() {
        assert_eq!(shown(&after("one\ntwo\nthree", "jdd")), "one\n|three");
        assert_eq!(shown(&after("one\ntwo\nthree", "Gdd")), "one\n|two");
        assert_eq!(shown(&after("one\ntwo", "ddp")), "two\n|one");
        assert_eq!(shown(&after("one\ntwo", "yyjP")), "one\n|one\ntwo");
        assert_eq!(
            shown(&after("one\ntwo\nthree", "2yyGp")),
            "one\ntwo\nthree\n|one\ntwo"
        );
    }

    #[test]
    fn the_shortcuts_are_an_operator_with_a_motion() {
        let cases = [
            ("abc", "x", "|bc"),
            ("abc", "$X", "a|c"),
            ("abc def", "wD", "abc| "),
            ("abc def", "wCX<Esc>", "abc |X"),
            ("abc", "sX<Esc>", "|Xbc"),
            ("  abc", "SX<Esc>", "  |X"),
            ("", "x", "|"),
        ];
        for (text, keys, expected) in cases {
            assert_eq!(shown(&after(text, keys)), expected, "{keys} on {text}");
        }
    }

    #[test]
    fn a_put_goes_above_the_text_with_the_cursor_after_it_in_insert_mode() {
        let mut editor = after("draft", "");
        editor.put_above("newest");
        assert_eq!(shown(&editor), "newest|\ndraft");
        assert_eq!(editor.mode(), Mode::Insert);
        editor.put_above("older\ntwo lines");
        assert_eq!(shown(&editor), "older\ntwo lines|\nnewest\ndraft");
        for event in events("!<Esc>u") {
            editor.press(&event);
        }
        assert_eq!(editor.text(), "older\ntwo lines\nnewest\ndraft");
        editor.press(&events("u")[0]);
        assert_eq!(editor.text(), "newest\ndraft");
    }

    #[test]
    fn a_put_into_an_empty_box_adds_no_line_break() {
        let mut editor = Editor::new("");
        editor.put_above("newest");
        assert_eq!(shown(&editor), "newest|");
    }

    #[test]
    fn going_to_the_start_leaves_insert_mode_on_the_first_column() {
        let mut editor = Editor::new("  first\nsecond");
        editor.go_to_start();
        assert_eq!(shown(&editor), "|  first\nsecond");
        assert_eq!(editor.mode(), Mode::Normal);
    }

    #[test]
    fn replace_takes_a_character_or_a_line_break() {
        assert_eq!(shown(&after("abc", "rx")), "|xbc");
        assert_eq!(shown(&after("abc", "2rx")), "x|xc");
        assert_eq!(shown(&after("abc", "5rx")), "|abc");
    }

    #[test]
    fn the_editor_shows_the_keys_of_the_command_being_typed() {
        for (keys, pending) in [
            ("", ""),
            ("2d", "2d"),
            ("c2T", "c2T"),
            ("di", "di"),
            ("r", "r"),
        ] {
            assert_eq!(after("abc", keys).pending(), pending, "{keys}");
        }
        for keys in ["dw", "rx", "x", "ifoo"] {
            assert_eq!(after("abc", keys).pending(), "", "{keys}");
        }
    }

    #[test]
    fn j_and_k_keep_the_column_across_shorter_lines() {
        let editor = after("abcdef\nab\nabcdef", "5ljj");
        assert_eq!(shown(&editor), "abcdef\nab\nabcde|f");
    }

    #[test]
    fn one_undo_takes_back_a_whole_insert_session() {
        assert_eq!(shown(&after("abc", "Afoo<Esc>u")), "ab|c");
        assert_eq!(shown(&after("abc", "Afoo<Esc>u<C-r>")), "abc|foo");
        assert_eq!(shown(&after("abc def", "dwu")), "|abc def");
    }

    #[test]
    fn dot_repeats_the_last_change_with_a_new_count() {
        assert_eq!(shown(&after("a b c d e f", "2dw.")), "|e f");
        assert_eq!(shown(&after("a b c d e f", "2dw3.")), "|f");
        assert_eq!(shown(&after("a b c", "ciwX<Esc>w.")), "X |X c");
    }

    #[test]
    fn visual_mode_selects_then_operates() {
        assert_eq!(shown(&after("foo bar baz", "wvey")), "foo |bar baz");
        assert_eq!(shown(&after("foo bar baz", "wved")), "foo | baz");
        assert_eq!(shown(&after("one\ntwo\nthree", "Vjd")), "|three");
        assert_eq!(shown(&after("foo bar", "viwc!<Esc>")), "|! bar");
        assert_eq!(shown(&after("abc", "vl~")), "|ABc");
    }

    const SUGGESTION: &str = "Fix the bug";

    /// An editor on `text`, in normal mode at its first character, with [`SUGGESTION`], after
    /// `keys`.
    fn suggesting(text: &str, keys: &str) -> Editor {
        let mut editor = Editor::new(text);
        editor.suggest(SUGGESTION);
        editor.state = State::Normal;
        editor.cursor = 0;
        for event in events(keys) {
            editor.press(&event);
        }
        editor
    }

    #[test]
    fn a_move_takes_the_suggestion_as_an_operator_would_take_the_motion() {
        let cases = [
            ("ll", "Fi|x"),
            ("lll", "Fix|"),
            ("llll", "Fix |"),
            ("llw", "Fix |"),
            ("lle", "Fix th|e"),
            ("ll2e", "Fix the bu|g"),
            ("$", "Fix the bu|g"),
            ("llf ", "Fix| "),
            ("llt ", "Fi|x"),
        ];
        for (keys, expected) in cases {
            assert_eq!(shown(&suggesting("Fix", keys)), expected, "{keys}");
        }
    }

    #[test]
    fn on_an_empty_text_the_cursor_stands_on_the_suggestions_first_character() {
        let cases = [
            ("", "|"),
            ("l", "F|"),
            ("ll", "Fi|"),
            ("li", "F|"),
            ("i", "|"),
            ("a", "F|"),
            ("w", "Fix |"),
            ("e", "Fi|x"),
            ("$", "Fix the bu|g"),
            ("A", "Fix the bug|"),
        ];
        for (keys, expected) in cases {
            assert_eq!(shown(&suggesting("", keys)), expected, "{keys}");
        }
    }

    #[test]
    fn insert_mode_takes_only_the_suggestion_before_the_cursor() {
        assert_eq!(shown(&suggesting("Fix", "lla")), "Fix|");
        assert_eq!(shown(&suggesting("Fix", "A")), "Fix the bug|");
        assert_eq!(shown(&suggesting("Fix", "lla<End>")), "Fix the bug|");
    }

    #[test]
    fn the_right_arrow_and_ctrl_f_take_the_whole_suggestion_once_they_take_any() {
        assert_eq!(shown(&suggesting("Fix", "lla<Right>")), "Fix the bug|");
        assert_eq!(shown(&suggesting("Fix", "lla<C-f>")), "Fix the bug|");
        assert_eq!(shown(&suggesting("", "i<Right>")), "Fix the bug|");
        assert_eq!(shown(&suggesting("Fix", "lll<Right>")), "Fix the bu|g");
        assert_eq!(shown(&suggesting("Fix", "<Right>")), "F|ix");
        assert_eq!(shown(&suggesting("Fix", "i<C-f>")), "F|ix");
    }

    #[test]
    fn ctrl_b_moves_as_the_left_arrow_in_insert_mode() {
        assert_eq!(shown(&after("abc", "A<C-b><C-b>")), "a|bc");
        assert_eq!(shown(&after("abc", "A<C-b>x")), "abx|c");
    }

    #[test]
    fn visual_mode_takes_what_it_moves_over_then_changes_only_the_text() {
        let editor = suggesting("Fix", "llvll");
        assert_eq!(shown(&editor), "Fix |");
        assert_eq!(editor.selection(), Some((2, 4)));
        let editor = suggesting("Fix", "llvlld");
        assert_eq!(
            (shown(&editor), editor.suggested()),
            ("Fi|".into(), "x the bug".into())
        );
    }

    #[test]
    fn dot_repeats_an_insert_that_took_the_suggestion() {
        assert_eq!(
            shown(&suggesting("Fix", "lla<Right><Esc>u.")),
            "Fix the bu|g"
        );
    }

    #[test]
    fn a_change_never_reaches_the_suggestion() {
        let cases = [
            ("dw", "|", "Fix the bug"),
            ("D", "|", "Fix the bug"),
            ("llx", "Fi|", "x the bug"),
            ("lld$", "Fi|", "x the bug"),
            ("lllD", "Fix|", " the bug"),
            ("lllx", "Fix|", " the bug"),
            ("p", "|Fix", " the bug"),
            ("yiwlllp", "FixFi|x", ""),
        ];
        for (keys, expected, rest) in cases {
            let editor = suggesting("Fix", keys);
            assert_eq!(shown(&editor), expected, "{keys}");
            assert_eq!(editor.suggested(), rest, "{keys}");
        }
    }

    #[test]
    fn the_suggestion_shows_while_the_text_is_its_start() {
        assert_eq!(suggesting("Fix", "lla t").suggested(), "he bug");
        assert_eq!(suggesting("Fix", "lla!").suggested(), "");
        assert_eq!(suggesting("Fix", "lla!<Esc>u").suggested(), " the bug");
        assert_eq!(suggesting("Fix", "$u").text(), "Fix");
    }

    #[test]
    fn without_a_suggestion_the_right_arrow_and_end_move_as_before() {
        assert_eq!(shown(&after("abc", "<Right>")), "a|bc");
        assert_eq!(shown(&after("abc", "$<Right>")), "ab|c");
        assert_eq!(shown(&after("abc", "a<Right><Right><Right>")), "abc|");
        assert_eq!(shown(&after("ab\ncd", "a<End>")), "ab|\ncd");
    }

    #[test]
    fn join_puts_one_space_between_lines_with_text() {
        assert_eq!(shown(&after("a\n   b\n\nc", "J")), "a| b\n\nc");
        assert_eq!(shown(&after("a\n\nc", "J")), "|a\nc");
    }

    /// Texts and keys whose outcome the editor shares with Vim: the commands of its grammar, and
    /// Vim's special cases.
    const VIM_CASES: &[(&str, &str)] = &[
        ("foo bar baz", "w"),
        ("foo bar baz", "2w"),
        ("foo.bar baz", "w"),
        ("foo.bar baz", "W"),
        ("foo bar baz", "$b"),
        ("foo bar baz", "$B"),
        ("foo bar baz", "e"),
        ("foo bar baz", "3e"),
        // The word motions at the text's ends, past lines that end in blanks, and across empty
        // lines
        ("foo bar   ", "eee"),
        ("foo bar   ", "EEE"),
        ("foo bar   ", "5e"),
        ("foo bar   ", "wde"),
        ("foo bar   ", "wdE"),
        ("foo bar   ", "wede"),
        ("foo bar   ", "wwdw"),
        ("foo bar   ", "ww"),
        ("foo bar   ", "5w"),
        ("abc", "$de"),
        ("abc", "$dw"),
        ("abc", "$e"),
        ("foo   \nbar", "ee"),
        ("foo   \nbar", "dw"),
        ("foo   \nbar", "wdw"),
        ("foo   \nbar", "2w"),
        ("foo\n\n\nbar", "e"),
        ("foo\n\n\nbar", "w"),
        // The class of each character, as vim gives it
        ("cafe\u{301} bar", "w"),
        ("2×3 x", "w"),
        ("x² y", "w"),
        ("ℕ1 y", "w"),
        ("ª1 y", "w"),
        ("hi😀! x", "w"),
        ("hi😀! x", "2w"),
        ("hi😀! x", "$b"),
        ("日本語テキスト x", "w"),
        ("日本語テキスト x", "e"),
        ("食べる x", "w"),
        ("한국어abc x", "w"),
        ("a\u{200b}b", "w"),
        ("a\u{85}b", "w"),
        ("→x", "w"),
        ("x⁰ y", "w"),
        ("x₀⁰ y", "w"),
        ("日本語テキスト x", "W"),
        ("foo\n\n\nbar", "ww"),
        ("foo\n\n\nbar", "Gbb"),
        ("foo\n\n\nbar", "Gb"),
        ("foo.bar(baz)", "eee"),
        ("foo.bar(baz)", "3w"),
        ("foo.bar(baz)", "$bbb"),
        ("foo.bar(baz)", "$3B"),
        ("   foo", "$b"),
        ("   foo", "$bb"),
        ("foo bar", "w3b"),
        ("foo bar", "w3db"),
        ("foo bar", "dbx"),
        ("foo bar", "w5b"),
        ("foo\nbar", "jdb"),
        ("  foo\nbar", "wjdb"),
        ("foo\nbar", "jyb"),
        ("foo bar\nbaz", "d3w"),
        ("foo bar baz", "ge"),
        ("foo bar baz", "$ge"),
        ("foo bar baz", "$2ge"),
        ("foo bar baz", "$5ge"),
        ("foo.bar baz", "$gE"),
        ("foo.bar baz", "$ge"),
        ("foo\n\nbar", "Gge"),
        ("foo\n\nbar", "Ggege"),
        ("foo   \nbar", "Gge"),
        ("foo bar baz", "$dge"),
        ("foo bar baz", "wdge"),
        ("foo bar baz", "w5dge"),
        ("foo bar", "ecwX\x1b"),
        ("foo bar", "ecw\x1b"),
        ("foo bar", "ece\x1b"),
        ("foo bar   ", "wcwX\x1b"),
        ("foo bar   ", "wc5wX\x1b"),
        ("foo  bar", "llldwx"),
        ("foo\n\nbar", "jcwX\x1b"),
        ("foo\n\nbar", "jdw"),
        ("foo.bar baz", "cWX\x1b"),
        ("foo bar baz", "wvee"),
        ("foo bar   ", "wveed"),
        ("", "dw"),
        ("", "de"),
        ("", "db"),
        ("", "w"),
        ("foo\n\nbar", "jde"),
        ("foo\n\nbar", "jdge"),
        ("abc", "vllllld"),
        ("abc\ndef", "vllld"),
        // Where a yank leaves the cursor: where the yanked text starts, at the column the motion
        // or the selection gave
        ("  one\ntwo\nthree", "jllyk"),
        ("  one\ntwo\nthree", "llyj"),
        ("  one\ntwo\nthree", "jllVky"),
        ("  one\ntwo\nthree", "jjllVkky"),
        ("  one\ntwo\nthree", "llVjy"),
        ("  one\ntwo\nthree", "jyb"),
        ("  one\ntwo\nthree", "jlyb"),
        ("  one\ntwo\nthree", "llyy"),
        ("  one\ntwo\nthree", "jl2yy"),
        ("foo bar\nbaz qux", "3w"),
        ("foo\n\nbar", "w"),
        ("foo\n\nbar", "Gb"),
        ("  foo bar", "$^"),
        ("foo bar", "$0"),
        ("abcdef\nab\nabcdef", "5ljj"),
        ("abcdef\nab\nabcdef", "5ljjk"),
        ("one\ntwo\nthree", "G"),
        ("one\ntwo\nthree", "2G"),
        ("one\ntwo\nthree", "Ggg"),
        ("foo bar baz", "fa"),
        ("foo bar baz", "2fa"),
        ("foo bar baz", "ta"),
        ("foo bar baz", "fa;"),
        ("foo bar baz", "$Fa"),
        ("foo bar baz", "$Ta"),
        ("foo bar baz", "fa;,"),
        ("foo bar baz", "dw"),
        ("foo bar baz", "de"),
        ("foo bar baz", "wdb"),
        ("foo bar baz", "d$"),
        ("foo bar baz", "wd0"),
        ("foo bar baz", "dfa"),
        ("foo bar baz", "dta"),
        ("foo bar baz", "$dFa"),
        ("foo bar baz", "2dw"),
        ("foo bar baz", "d2w"),
        ("a b c d e f g", "2d3w"),
        ("foo bar\nbaz", "wdw"),
        ("foo bar\nbaz", "wd2w"),
        ("foo bar baz", "cwX\x1b"),
        ("foo bar baz", "llcwX\x1b"),
        ("foo bar baz", "c2wX\x1b"),
        ("foo  bar", "lllcwX\x1b"),
        ("foo bar baz", "wdiw"),
        ("foo bar baz", "wdaw"),
        ("foo bar baz", "$daw"),
        ("foo bar baz", "wyiwP"),
        ("foo bar baz", "wciWX\x1b"),
        ("say \"hi there\" now", "fhdi\""),
        ("say \"hi there\" now", "fhda\""),
        ("say \"hi\"", "fhda\""),
        ("f(a, (b))", "fbdi("),
        ("f(a, (b))", "fadi("),
        ("f(a, (b))", "fada("),
        ("x [1, 2] y", "f1da["),
        ("x {a} y", "faci{X\x1b"),
        ("<a b>", "fbdi<"),
        ("one\ntwo\nthree", "jdd"),
        ("one\ntwo\nthree", "Gdd"),
        ("one\ntwo\nthree", "2dd"),
        ("one\ntwo\nthree", "dj"),
        ("one\ntwo\nthree", "Gdk"),
        ("one\ntwo", "ddp"),
        ("one\ntwo", "yyjP"),
        ("one\ntwo\nthree", "2yyGp"),
        ("one\ntwo\nthree", "jccX\x1b"),
        ("foo bar", "yiwP"),
        ("foo bar", "yiw$p"),
        ("foo bar", "yw3p"),
        ("abc", "x"),
        ("abc", "3x"),
        ("abc", "$X"),
        ("abc def", "wD"),
        ("abc def", "wCX\x1b"),
        ("abc", "sX\x1b"),
        ("  abc", "SX\x1b"),
        ("", "x"),
        ("abc", "rx"),
        ("abc", "2rx"),
        ("abc", "5rx"),
        ("abc", "~~"),
        ("abc", "3~"),
        ("a\n   b\n\nc", "J"),
        ("a\nb\nc", "3J"),
        ("a\n\nc", "J"),
        ("abc", "ifoo\x1b"),
        ("abc", "afoo\x1b"),
        ("  abc", "Ifoo\x1b"),
        ("abc", "Afoo\x1b"),
        ("abc\ndef", "ofoo\x1b"),
        ("abc\ndef", "jOfoo\x1b"),
        ("abc", "Afoo\x1bu"),
        ("abc def", "dwu"),
        ("abc def", "dwu\x12"),
        ("abc def", "xxuu"),
        ("a b c d e f", "2dw."),
        ("a b c d e f", "2dw3."),
        ("a b c", "ciwX\x1bw."),
        ("one\ntwo\nthree", "dd."),
        ("abc", "Afoo\x1bj."),
        ("foo bar baz", "wvey"),
        ("foo bar baz", "wved"),
        ("one\ntwo\nthree", "Vjd"),
        ("one\ntwo\nthree", "jVy"),
        ("foo bar", "viwc!\x1b"),
        ("abc", "vl~"),
        ("one\ntwo\nthree", "VjJ"),
        ("foo bar", "yiwwviwp"),
        ("foo bar baz", "wvawd"),
        ("abc def\nlonger line here\nx", "v$d"),
        ("abc def\nlonger line here\nx", "v$y"),
        ("abc def\nlonger line here\nx", "v$\x1b"),
        ("abc def\nlonger line here\nx", "v$jd"),
        ("abc def\nlonger line here\nx", "$j"),
        ("abc def\nlonger line here\nx", "$jk"),
        ("abc def\nlonger line here\nx", "wd$j"),
        ("abc def\nlonger line here\nx", "v$hd"),
        ("abc def\nlonger line here\nx", "jv$d"),
        ("abc def\nlonger line here\nx", "2$"),
        ("abc def\nlonger line here\nx", "v2$d"),
        ("abc def\nlonger line here\nx", "Gv$d"),
        ("abcdef\nab\nxyz", "4lvjd"),
        ("abcdef\nab\nxyz", "4lvj\x1b"),
        ("abcdef\nab\nxyz", "Gvk$d"),
        ("abcdef\nab\nabcdefgh", "A↑X\x1b"),
        ("abcdef\nab\nabcdefgh", "jjA↑↑X\x1b"),
        ("abcdef\nab\nabcdefgh", "A↓X\x1b"),
        ("abc", "ixy\x08z\x1b"),
        ("abc def", "Ax\x17y\x1b"),
        ("abc def", "Ax\x15y\x1b"),
    ];

    /// Runs `keys` on `text` in Vim, from normal mode at its first character, and returns what
    /// the comparison takes: the text, the cursor's line and column, from 1, and the register's
    /// type, `v` for characters, `V` for lines. Vim runs without a screen, in its silent Ex
    /// mode, with autoindent, which the editor has.
    fn vim(text: &str, keys: &str) -> String {
        let lines: Vec<String> = text
            .split('\n')
            .map(|line| format!("'{}'", line.replace('\'', "''")))
            .collect();
        let keys: String = keys
            .chars()
            .map(|key| match key {
                '\x1b' => "\\<Esc>".to_string(),
                '\x08' => "\\<BS>".to_string(),
                '\x12' => "\\<C-r>".to_string(),
                '\x17' => "\\<C-w>".to_string(),
                '\x15' => "\\<C-u>".to_string(),
                '↑' => "\\<Up>".to_string(),
                '↓' => "\\<Down>".to_string(),
                '"' => "\\\"".to_string(),
                '\\' => "\\\\".to_string(),
                character => character.to_string(),
            })
            .collect();
        run_vim(&[
            "set autoindent",
            &format!("call setline(1, [{}])", lines.join(", ")),
            &format!("call feedkeys(\"{keys}\", 'tx')"),
            "call writefile(getline(1, '$') + [line('.') . ' ' . col('.'), getregtype('\"')], '/dev/stdout')",
        ])
    }

    /// Runs Vim's Ex `commands` in its silent Ex mode, without the user's config, and returns
    /// what they write to its output.
    fn run_vim(commands: &[&str]) -> String {
        let mut vim = std::process::Command::new("vim");
        vim.args(["--clean", "-es"]);
        for command in commands.iter().chain(&["qa!"]) {
            vim.args(["-c", command]);
        }
        let output = vim.output().expect("vim runs");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// The same as `vim`, from the editor.
    fn ours(text: &str, keys: &str) -> String {
        let mut editor = Editor::new(text);
        editor.state = State::Normal;
        editor.cursor = 0;
        for key in keys.chars() {
            let event = match key {
                '\x1b' => KeyEvent::new(KeyCode::Escape, Modifiers::NONE),
                '\x08' => KeyEvent::new(KeyCode::Backspace, Modifiers::NONE),
                '\x12' => KeyEvent::new(KeyCode::Char('r'), Modifiers::CONTROL),
                '\x17' => KeyEvent::new(KeyCode::Char('w'), Modifiers::CONTROL),
                '\x15' => KeyEvent::new(KeyCode::Char('u'), Modifiers::CONTROL),
                '↑' => KeyEvent::new(KeyCode::Up, Modifiers::NONE),
                '↓' => KeyEvent::new(KeyCode::Down, Modifiers::NONE),
                character => KeyEvent::new(KeyCode::Char(character), Modifiers::NONE),
            };
            editor.press(&event);
        }
        let line = line_of(&editor.text, editor.cursor) + 1;
        // Vim counts the column in bytes
        let column = (editor.text[line_start(&editor.text, editor.cursor)..editor.cursor].iter())
            .map(|character| character.len_utf8())
            .sum::<usize>()
            + 1;
        let register = match (editor.register.is_linewise, editor.register.text.is_empty()) {
            (true, _) => "V",
            (false, false) => "v",
            (false, true) => "",
        };
        format!("{}\n{line} {column}\n{register}\n", editor.text())
    }

    #[test]
    #[cfg_attr(
        not(feature = "vim"),
        ignore = "runs Vim, which the vim feature turns on"
    )]
    fn the_editor_does_what_vim_does() {
        let patch = word_class::VIM_PATCH;
        let has_patch = run_vim(&[&format!(
            "call writefile([has('patch-{patch}')], '/dev/stdout')"
        )]);
        assert_eq!(
            has_patch.trim(),
            "1",
            "the comparison needs Vim {patch} or later, whose word classes claudio ports: ./install-test-deps installs it"
        );
        let mismatches: Vec<String> = VIM_CASES
            .iter()
            .filter_map(|&(text, keys)| {
                let (expected, actual) = (vim(text, keys), ours(text, keys));
                (expected != actual).then(|| {
                    format!("{keys:?} on {text:?}\n  vim:  {expected:?}\n  ours: {actual:?}")
                })
            })
            .collect();
        assert!(mismatches.is_empty(), "\n{}", mismatches.join("\n"));
    }
}
