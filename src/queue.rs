//! The line of what the user sends: messages, Claude Code's commands and shell commands, which
//! go on in the order the user sent them, as docs/design.md's "What you send" tells with its
//! reasons. claudio hands on what the user sends at once, unless a command or a shell command
//! before it is not done yet: that holds the line, and what comes after it waits in claudio.
//! Claude Code keeps the order of the messages it holds, so a message holds nothing.

use std::collections::VecDeque;

use uuid::Uuid;

/// What the user sent, by how it reaches Claude.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Message,
    /// One of Claude Code's commands, written without its `/`.
    Command,
    /// A shell command, written without its `!`.
    Shell,
}

/// One thing the user sent, by the id it goes to Claude Code with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub text: String,
}

impl Item {
    /// Whether what comes after it waits until it is done, as the module tells.
    fn holds_the_line(&self) -> bool {
        self.kind != Kind::Message
    }
}

#[derive(Default)]
pub struct Queue {
    /// What waits in claudio, oldest first.
    waiting: VecDeque<Item>,
    /// What claudio handed to Claude Code that Claude Code has not taken up yet, oldest first.
    sent: Vec<Item>,
    /// The id and the kind of the command or the shell command that holds the line until it is
    /// done.
    gate: Option<(String, Kind)>,
    /// Whether a stop holds the line until the user releases it.
    is_held: bool,
}

impl Queue {
    /// Puts what the user sent at the back of the line.
    pub fn push(&mut self, kind: Kind, text: &str) {
        self.waiting.push_back(Item {
            id: new_id(),
            kind,
            text: text.to_string(),
        });
    }

    /// Takes what goes to Claude Code now, oldest first: what waits, up to the first command or
    /// shell command, which then holds the line, and nothing while the line is held. Each gets a
    /// new id, since one that came back after a stop went with another.
    pub fn take_ready(&mut self) -> Vec<Item> {
        let mut ready = Vec::new();
        while !self.is_held && self.gate.is_none() {
            let Some(mut item) = self.waiting.pop_front() else {
                break;
            };
            item.id = new_id();
            if item.holds_the_line() {
                self.gate = Some((item.id.clone(), item.kind));
            }
            // A shell command starts as it goes, so nothing of it waits in Claude Code
            if item.kind != Kind::Shell {
                self.sent.push(item.clone());
            }
            ready.push(item);
        }
        ready
    }

    /// Notes that Claude Code took up the item `id`, and gives it when it was the user's, with
    /// whether a stop had brought it back, as Claude Code can take an item up before its
    /// withdrawal arrives, which then leaves the line too.
    pub fn take_up(&mut self, id: &str) -> Option<(Item, bool)> {
        if let Some(index) = self.sent.iter().position(|item| item.id == id) {
            return Some((self.sent.remove(index), false));
        }
        let index = self.waiting.iter().position(|item| item.id == id)?;
        let item = self.waiting.remove(index)?;
        self.unhold_when_empty();
        Some((item, true))
    }

    /// Notes that Claude Code dropped the item `id` it held, and gives it, unless a stop or a
    /// pop had brought it back already.
    pub fn drop_sent(&mut self, id: &str) -> Option<Item> {
        let index = self.sent.iter().position(|item| item.id == id)?;
        let item = self.sent.remove(index);
        self.finish(id, item.kind);
        Some(item)
    }

    /// Notes that the item `id` of `kind` is done, and tells whether that lets what waits behind
    /// it go. Claude Code completes a shell command's input as it takes it up, while the command
    /// is done only once it ends, so the kind tells which of the two is done.
    pub fn finish(&mut self, id: &str, kind: Kind) -> bool {
        let opens = (self.gate.as_ref()).is_some_and(|(gate, gated)| gate == id && *gated == kind);
        if opens {
            self.gate = None;
        }
        opens
    }

    /// Holds the line: what Claude Code has not taken up comes back to the line's front, in
    /// order, and nothing goes until `release`. Gives what came back, which Claude Code still
    /// holds, for claudio to withdraw. A line with nothing in it holds nothing.
    pub fn hold(&mut self) -> Vec<Item> {
        let sent = std::mem::take(&mut self.sent);
        for item in sent.iter().rev() {
            self.waiting.push_front(item.clone());
        }
        if (self.gate.as_ref()).is_some_and(|(gate, _)| sent.iter().any(|item| &item.id == gate)) {
            self.gate = None;
        }
        self.is_held = !self.waiting.is_empty();
        sent
    }

    /// Lets the held line go on.
    pub fn release(&mut self) {
        self.is_held = false;
    }

    /// Takes the newest item back, while Claude Code has not taken it up: one that waits in
    /// claudio, or else one that Claude Code holds, which claudio then withdraws, as the bool
    /// says. A held line that empties is no longer held.
    pub fn pop(&mut self) -> Option<(Item, bool)> {
        if let Some(item) = self.waiting.pop_back() {
            self.unhold_when_empty();
            return Some((item, false));
        }
        let item = self.sent.pop()?;
        if (self.gate.as_ref()).is_some_and(|(gate, _)| gate == &item.id) {
            self.gate = None;
        }
        Some((item, true))
    }

    /// The ids of what can still be taken back, oldest first.
    pub fn ids(&self) -> Vec<String> {
        (self.sent.iter().chain(&self.waiting))
            .map(|item| item.id.clone())
            .collect()
    }

    /// Whether a message waits in Claude Code, which can then make way for it.
    pub fn has_sent_message(&self) -> bool {
        self.sent.iter().any(|item| item.kind == Kind::Message)
    }

    /// How many items a stop holds, none while the line goes on.
    pub fn held(&self) -> usize {
        if self.is_held { self.waiting.len() } else { 0 }
    }

    /// Notes that claudio handed Claude Code `text` of `kind` with the id `id`, as `take_ready`
    /// does, for a test that drives Claude Code's answers by their ids.
    #[cfg(test)]
    pub fn sent_as(&mut self, id: &str, kind: Kind, text: &str) {
        let item = Item {
            id: id.to_string(),
            kind,
            text: text.to_string(),
        };
        if item.holds_the_line() {
            self.gate = Some((item.id.clone(), kind));
        }
        self.sent.push(item);
    }

    fn unhold_when_empty(&mut self) {
        if self.waiting.is_empty() {
            self.is_held = false;
        }
    }
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| item.text.as_str()).collect()
    }

    #[test]
    fn messages_go_at_once_together() {
        let mut queue = Queue::default();
        queue.push(Kind::Message, "one");
        queue.push(Kind::Message, "two");
        assert_eq!(texts(&queue.take_ready()), ["one", "two"]);
    }

    #[test]
    fn a_command_holds_what_comes_after_it_until_it_is_done() {
        let mut queue = Queue::default();
        queue.push(Kind::Message, "one");
        queue.push(Kind::Shell, "npm test");
        queue.push(Kind::Message, "fix what fails");
        let ready = queue.take_ready();
        assert_eq!(texts(&ready), ["one", "npm test"]);
        assert_eq!(queue.take_ready().len(), 0);
        assert!(!queue.finish(&ready[1].id, Kind::Message));
        assert_eq!(queue.take_ready().len(), 0);
        assert!(queue.finish(&ready[1].id, Kind::Shell));
        assert_eq!(texts(&queue.take_ready()), ["fix what fails"]);
    }

    #[test]
    fn a_hold_brings_back_what_claude_code_did_not_take_up_in_order() {
        let mut queue = Queue::default();
        queue.push(Kind::Message, "one");
        queue.push(Kind::Command, "model sonnet");
        queue.push(Kind::Message, "two");
        let ready = queue.take_ready();
        let withdrawn = queue.hold();
        assert_eq!(texts(&withdrawn), texts(&ready));
        assert_eq!(queue.held(), 3);
        assert_eq!(queue.take_ready().len(), 0);
        queue.push(Kind::Message, "three");
        assert_eq!(queue.held(), 4);
        queue.release();
        assert_eq!(texts(&queue.take_ready()), ["one", "model sonnet"]);
    }

    #[test]
    fn an_item_read_before_its_withdrawal_leaves_the_held_line() {
        let mut queue = Queue::default();
        queue.push(Kind::Message, "one");
        let ready = queue.take_ready();
        queue.hold();
        assert_eq!(
            queue
                .take_up(&ready[0].id)
                .map(|(item, late)| (item.text, late)),
            Some(("one".to_string(), true))
        );
        assert_eq!(queue.held(), 0);
    }

    #[test]
    fn a_hold_of_nothing_holds_nothing() {
        let mut queue = Queue::default();
        queue.hold();
        queue.push(Kind::Message, "one");
        assert_eq!(texts(&queue.take_ready()), ["one"]);
    }

    #[test]
    fn a_pop_takes_back_the_newest_first_and_empties_the_hold() {
        let mut queue = Queue::default();
        queue.push(Kind::Message, "one");
        queue.push(Kind::Command, "cost");
        queue.take_ready();
        queue.hold();
        assert_eq!(
            queue.pop().map(|(item, _)| item.text),
            Some("cost".to_string())
        );
        assert_eq!(
            queue.pop().map(|(item, _)| item.text),
            Some("one".to_string())
        );
        assert_eq!(queue.held(), 0);
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn a_shell_command_that_started_cannot_be_taken_back_and_holds_the_line_through_a_hold() {
        let mut queue = Queue::default();
        queue.push(Kind::Shell, "npm test");
        queue.push(Kind::Message, "fix what fails");
        let ready = queue.take_ready();
        assert_eq!(texts(&ready), ["npm test"]);
        assert_eq!(queue.hold().len(), 0);
        assert_eq!(
            queue.pop().map(|(item, _)| item.text),
            Some("fix what fails".to_string())
        );
        assert_eq!(queue.pop(), None);
        assert!(queue.finish(&ready[0].id, Kind::Shell));
    }

    #[test]
    fn a_pop_of_what_claude_code_holds_opens_the_line() {
        let mut queue = Queue::default();
        queue.push(Kind::Command, "model sonnet");
        queue.push(Kind::Message, "two");
        queue.take_ready();
        assert_eq!(
            queue.pop().map(|(item, sent)| (item.text, sent)),
            Some(("two".to_string(), false))
        );
        assert_eq!(
            queue.pop().map(|(item, sent)| (item.text, sent)),
            Some(("model sonnet".to_string(), true))
        );
        queue.push(Kind::Message, "three");
        assert_eq!(texts(&queue.take_ready()), ["three"]);
    }
}
