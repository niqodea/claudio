//! What the user writes, which only the user's input changes, as docs/design.md tells in "What
//! the user writes": the box, the command line, the pick of a question, a vi command they
//! started, the confirmation a key waits on, and a screen they opened.
//!
//! The compiler holds the rule. Each of them is a [`ByKey`], which anything can read and only
//! code that holds a [`Keypress`] can change. A `Keypress` exists only while the input line acts
//! on what the terminal sent, which [`Arrived::act`] lends it for, so the code that acts on what
//! Claude Code reports, which runs without one, cannot change what the user writes. A reading
//! that a key ended begins again from an [`Ended`], which only a key makes, so its resets run
//! once per key and never on a report.
//! Ref: <https://google.github.io/comprehensive-rust/idiomatic/leveraging-the-type-system/token-types.html>,
//! a token with a private field that proves the code holding it may act
//! Ref: <https://w3.pppl.gov/info/readline/Redisplay.html>, readline, whose output from elsewhere
//! goes above the line and redraws it, never into the line's buffer

use std::io;
use std::ops::Deref;

use termina::Event;

use crate::terminal::Events;
use crate::vi::Editor;

/// Proof that the input line acts on what the terminal sent: a key, a paste or a resize. Only
/// [`Arrived::act`] makes one, and lends it by reference, so none outlives the input it proves.
pub struct Keypress {
    _private: (),
}

/// Proof that a key ended the last reading, which the next reading's begin takes, so what the
/// user began in the last one is reset once, at the user's key, and never on a report.
#[must_use]
pub struct Ended {
    _private: (),
}

impl Ended {
    /// Proof that the input `_key` proves ended the reading.
    pub fn by(_key: &Keypress) -> Self {
        Ended { _private: () }
    }
}

/// What the terminal sent, read from it, which only acting on it turns into a [`Keypress`].
pub struct Arrived {
    event: Event,
}

impl Arrived {
    /// Reads what the terminal sent next, which `Events::poll` said is there.
    pub fn read(events: &mut Events) -> io::Result<Self> {
        Ok(Arrived {
            event: events.read()?,
        })
    }

    /// Acts on the event with `act`, which the input proves with a `Keypress`.
    pub fn act<R>(self, act: impl FnOnce(Event, &Keypress) -> R) -> R {
        act(self.event, &Keypress { _private: () })
    }
}

/// Something of what the user writes: anything reads it, and only the user's input changes it.
/// It has no `DerefMut` on purpose.
pub struct ByKey<T>(T);

impl<T> ByKey<T> {
    pub fn new(value: T) -> Self {
        ByKey(value)
    }

    /// Changes it, for the input that `_key` proves.
    pub fn change(&mut self, _key: &Keypress) -> &mut T {
        &mut self.0
    }

    /// Changes it as a reading begins, after the key that `_ended` proves ended the last one.
    pub fn begin(&mut self, _ended: &Ended) -> &mut T {
        &mut self.0
    }
}

impl<T> Deref for ByKey<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl ByKey<Editor> {
    /// Shows what Claude Code suggests the user sends next past the box's text. This is the one
    /// change a report makes here: the suggestion lies past the text, and its change keeps the
    /// text, the cursor, the mode and a vi command the user started as they were.
    pub fn suggest(&mut self, suggestion: &str) {
        self.0.suggest(suggestion);
    }
}
