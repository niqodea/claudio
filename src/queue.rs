//! The line of what the user sends: messages, Claude Code's commands and shell commands, which
//! go on in the order the user sent them, as docs/design.md's "What you send" tells with its
//! reasons. Each item holds what comes after it until it is done, and what comes after it waits
//! in claudio. Messages that wait next to each other go as one.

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

    /// Takes what goes on now, which then holds the line until it is done, and nothing while
    /// the line is held. The messages that wait next to each other go as one, joined by line
    /// breaks, and a message goes on too while the one before it waits in Claude Code, which
    /// joins them itself as it takes them up. Each gets a new id, since an item a stop brought
    /// back may have gone to Claude Code under its old id, joined with other messages.
    pub fn take_ready(&mut self) -> Vec<Item> {
        let mut ready = Vec::new();
        while !self.is_held {
            let Some(front) = self.waiting.front() else {
                break;
            };
            let follows_a_message = (self.gate.as_ref())
                .is_some_and(|(id, kind)| *kind == Kind::Message && self.is_sent(id));
            if self.gate.is_some() && !(front.kind == Kind::Message && follows_a_message) {
                break;
            }
            let mut item = self.take_front();
            item.id = new_id();
            self.gate = Some((item.id.clone(), item.kind));
            // A shell command starts as it goes, so nothing of it waits in Claude Code
            if item.kind != Kind::Shell {
                self.sent.push(item.clone());
            }
            ready.push(item);
        }
        ready
    }

    /// Takes the line's front item, with the messages that wait right after it when it is one.
    fn take_front(&mut self) -> Item {
        let Some(mut item) = self.waiting.pop_front() else {
            unreachable!("the line has a front");
        };
        if item.kind == Kind::Message {
            while let Some(next) = self.waiting.pop_front() {
                if next.kind != Kind::Message {
                    self.waiting.push_front(next);
                    break;
                }
                item.text = format!("{}\n{}", item.text, next.text);
            }
        }
        item
    }

    fn is_sent(&self, id: &str) -> bool {
        self.sent.iter().any(|item| item.id == id)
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
        self.ungate(id);
        Some(item)
    }

    /// Lets the item `id` that left Claude Code stop holding the line, which then waits for
    /// what is still before it in Claude Code, if anything.
    fn ungate(&mut self, id: &str) {
        if (self.gate.as_ref()).is_some_and(|(gate, _)| gate == id) {
            self.gate = (self.sent.last()).map(|item| (item.id.clone(), item.kind));
        }
    }

    /// Notes that the item `id` of `kind` is done, and tells whether that lets what waits behind
    /// it go: a message once Claude reads it, a command once it ran, and a shell command once it
    /// ended.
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
        self.ungate(&item.id);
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
        self.gate = Some((item.id.clone(), kind));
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
    fn messages_that_wait_together_go_as_one() {
        let mut queue = Queue::default();
        queue.push(Kind::Message, "one");
        queue.push(Kind::Message, "two");
        assert_eq!(texts(&queue.take_ready()), ["one\ntwo"]);
    }

    #[test]
    fn a_message_goes_on_while_the_one_before_it_waits_in_claude_code() {
        let mut queue = Queue::default();
        queue.push(Kind::Message, "one");
        let first = queue.take_ready();
        queue.push(Kind::Message, "two");
        assert_eq!(texts(&queue.take_ready()), ["two"]);
        queue.push(Kind::Shell, "ls");
        assert_eq!(queue.take_ready().len(), 0);
        queue.take_up(&first[0].id);
        assert!(!queue.finish(&first[0].id, Kind::Message));
    }

    #[test]
    fn each_item_holds_what_comes_after_it_until_it_is_done() {
        let mut queue = Queue::default();
        queue.push(Kind::Message, "one");
        queue.push(Kind::Shell, "npm test");
        queue.push(Kind::Message, "fix what fails");
        let message = queue.take_ready();
        assert_eq!(texts(&message), ["one"]);
        queue.take_up(&message[0].id);
        assert!(queue.finish(&message[0].id, Kind::Message));
        let shell = queue.take_ready();
        assert_eq!(texts(&shell), ["npm test"]);
        assert_eq!(queue.take_ready().len(), 0);
        assert!(!queue.finish(&shell[0].id, Kind::Message));
        assert!(queue.finish(&shell[0].id, Kind::Shell));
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
        assert_eq!(texts(&queue.take_ready()), ["one"]);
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
