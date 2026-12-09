//! Ghostty's engine, libghostty-vt, which `ghostty/main.c` runs, built from Ghostty's source as
//! `ghostty-engine` by ./install-test-deps.

use std::fs::File;
use std::process::Command;

use super::emulated::Engine;
use super::process::{self, Process};

/// The Ghostty the tests run in, exactly, its last release.
const GHOSTTY_VERSION: &str = "1.4.0";

pub fn engine(width: u16, height: u16, answers: File) -> Box<dyn Engine> {
    let version = process::version("ghostty-engine", "Ghostty");
    assert_eq!(
        version, GHOSTTY_VERSION,
        "the test needs Ghostty {GHOSTTY_VERSION}'s engine: ./install-test-deps installs it"
    );
    let mut command = Command::new("ghostty-engine");
    command.args([width.to_string(), height.to_string()]);
    Process::engine(command, answers)
}
