//! kitty's engine, in kitty's own build. kitty is C and Python, with no library to link, so
//! `kitty.py` runs the engine in kitty's Python.

use std::fs::File;
use std::process::{Command, Stdio};

use super::emulated::Engine;
use super::process::{self, Process};

/// The kitty the tests run in, exactly, since `kitty.py` uses kitty's engine, which has no stable
/// API: the oldest kitty that keeps a marked prompt's rows on a resize, as kitty 0.23.1 does not.
const KITTY_VERSION: &str = "0.24.0";

pub fn engine(width: u16, height: u16, answers: File) -> Box<dyn Engine> {
    // `kitty 0.24.0 created by Kovid Goyal`
    let version = process::version("kitty", "kitty");
    assert!(
        version.starts_with(&format!("kitty {KITTY_VERSION} ")),
        "the test needs kitty {KITTY_VERSION}, not {version}: ./install-test-deps installs it"
    );
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/kitty.py");
    let mut command = Command::new("kitty");
    command
        .args([
            "+runpy",
            &format!("import runpy; runpy.run_path({script:?}, run_name='__main__')"),
        ])
        .args([width.to_string(), height.to_string()])
        // kitty writes there each sequence it does not support, like xterm's reverse-wraparound
        // mode, which claudio turns on for the terminals that have it
        .stderr(Stdio::null());
    Process::engine(command, answers)
}
