//! kitty's engine, in kitty's own build. kitty is C and Python, with no library to link, so
//! `kitty.py` runs the engine in kitty's Python, and this side talks to it a line at a time.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::Deserialize;

use super::emulated::Engine;

/// The kitty the tests run in, exactly, since `kitty.py` uses kitty's engine, which has no stable
/// API: the oldest kitty that keeps a marked prompt's rows on a resize, as kitty 0.23.1 does not.
const KITTY_VERSION: &str = "0.24.0";

/// The engine's process, and the ends of the pipes the test talks to it through.
struct Process {
    child: Child,
    requests: ChildStdin,
    answers: BufReader<ChildStdout>,
}

pub struct Kitty {
    process: RefCell<Process>,
    /// Where kitty's answers to the program go.
    answers: File,
}

#[derive(Deserialize)]
struct Written {
    written: String,
}

#[derive(Deserialize)]
/// What the engine shows.
struct Shown {
    rows: Vec<(String, bool)>,
    scrollback_rows: usize,
    height: usize,
    cursor_row: usize,
}

impl Kitty {
    pub fn engine(width: u16, height: u16, answers: File) -> Box<dyn Engine> {
        let version = Command::new("kitty")
            .arg("--version")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
        let Some(version) = version else {
            panic!(
                "the test runs claudio in kitty's engine, and kitty is not installed: ./install-test-deps installs it"
            );
        };
        // `kitty 0.24.0 created by Kovid Goyal`
        assert!(
            version.starts_with(&format!("kitty {KITTY_VERSION} ")),
            "the test needs kitty {KITTY_VERSION}, not {version}: ./install-test-deps installs it"
        );
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/kitty.py");
        let mut child = Command::new("kitty")
            .args([
                "+runpy",
                &format!("import runpy; runpy.run_path({script:?}, run_name='__main__')"),
            ])
            .args([width.to_string(), height.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // kitty writes there each sequence it does not support, like xterm's reverse-wraparound
            // mode, which claudio turns on for the terminals that have it
            .stderr(Stdio::null())
            .spawn()
            .expect("kitty's engine starts");
        let requests = child.stdin.take().expect("the engine's input");
        let engine_answers = BufReader::new(child.stdout.take().expect("the engine's output"));
        Box::new(Kitty {
            process: RefCell::new(Process {
                child,
                requests,
                answers: engine_answers,
            }),
            answers,
        })
    }

    /// Sends `request` to the engine, and reads its answer.
    fn ask<T: for<'a> Deserialize<'a>>(&self, request: &str) -> T {
        let mut process = self.process.borrow_mut();
        writeln!(process.requests, "{request}").expect("kitty's engine takes the request");
        let mut answer = String::new();
        process
            .answers
            .read_line(&mut answer)
            .expect("kitty's engine answers");
        serde_json::from_str(&answer).expect("kitty's engine answers in JSON")
    }

    /// Sends `request`, and passes on to the program what kitty writes back to it.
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

impl Drop for Kitty {
    fn drop(&mut self) {
        let _ = self.process.get_mut().child.kill();
        let _ = self.process.get_mut().child.wait();
    }
}

impl Engine for Kitty {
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
