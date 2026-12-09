//! A terminal engine in a process of its own, for the engines with no Rust library to link: the
//! test writes it one request a line, and reads one answer a line, in JSON, as `kitty.py` says.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::Deserialize;

use super::emulated::Engine;

/// What `program --version` writes, and a failure naming `terminal` when `program` is not
/// installed.
pub fn version(program: &str, terminal: &str) -> String {
    let version = Command::new(program)
        .arg("--version")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());
    let Some(version) = version else {
        panic!(
            "the test runs claudio in {terminal}'s engine, and {program} is not installed: ./install-test-deps installs it"
        );
    };
    version
}

/// The engine's process, and the ends of the pipes the test talks to it through.
struct Pipes {
    child: Child,
    requests: ChildStdin,
    answers: BufReader<ChildStdout>,
}

pub struct Process {
    pipes: RefCell<Pipes>,
    /// Where the engine's answers to the program go.
    answers: File,
}

#[derive(Deserialize)]
struct Written {
    written: String,
}

/// What the engine shows.
#[derive(Deserialize)]
struct Shown {
    rows: Vec<(String, bool)>,
    scrollback_rows: usize,
    height: usize,
    cursor_row: usize,
}

impl Process {
    /// Starts `command`, which runs the engine, and passes on what it writes back to the program
    /// to `answers`.
    pub fn engine(mut command: Command, answers: File) -> Box<dyn Engine> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the engine starts");
        let requests = child.stdin.take().expect("the engine's input");
        let engine_answers = BufReader::new(child.stdout.take().expect("the engine's output"));
        Box::new(Process {
            pipes: RefCell::new(Pipes {
                child,
                requests,
                answers: engine_answers,
            }),
            answers,
        })
    }

    /// Sends `request` to the engine, and reads its answer.
    fn ask<T: for<'a> Deserialize<'a>>(&self, request: &str) -> T {
        let mut pipes = self.pipes.borrow_mut();
        writeln!(pipes.requests, "{request}").expect("the engine takes the request");
        let mut answer = String::new();
        pipes
            .answers
            .read_line(&mut answer)
            .expect("the engine answers");
        serde_json::from_str(&answer).expect("the engine answers in JSON")
    }

    /// Sends `request`, and passes on to the program what the engine writes back to it.
    fn pass_on(&mut self, request: &str) {
        let Written { written } = self.ask(request);
        let bytes: Vec<u8> = (0..written.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&written[i..i + 2], 16).expect("hex"))
            .collect();
        // The program may have ended, and closed the terminal
        let _ = self.answers.write_all(&bytes);
    }

    fn shown(&self) -> Shown {
        self.ask("rows")
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.pipes.get_mut().child.kill();
        let _ = self.pipes.get_mut().child.wait();
    }
}

impl Engine for Process {
    fn advance(&mut self, bytes: &[u8]) {
        let hex = bytes.iter().fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
        self.pass_on(&format!("advance {hex}"));
    }

    fn resize(&mut self, width: u16, height: u16) {
        self.pass_on(&format!("resize {width} {height}"));
    }

    fn rows(&self) -> Vec<(String, bool)> {
        self.shown().rows
    }

    fn scrollback_rows(&self) -> usize {
        self.shown().scrollback_rows
    }

    fn height(&self) -> usize {
        self.shown().height
    }

    fn cursor_row(&self) -> usize {
        self.shown().cursor_row
    }
}
