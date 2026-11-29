//! `claudio claude run` runs the Claude Code that `CLAUDIO_CLAUDE` names, here `env`, which
//! prints its environment and the assignments among its arguments, or runs the command that
//! follows them.

use std::process::Command;

fn claudio_claude_run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_claudio"))
        .args(["claude", "run"])
        .args(args)
        .env("CLAUDIO_CLAUDE", "/usr/bin/env")
        .output()
        .expect("claudio runs")
}

#[test]
fn the_arguments_pass_on_and_updates_stay_off() {
    let output = claudio_claude_run(&["CLAUDIO_TEST_ARGUMENT=passed"]);
    assert!(output.status.success());
    let environment = String::from_utf8(output.stdout).expect("env writes text");
    let lines: Vec<&str> = environment.lines().collect();
    assert!(lines.contains(&"CLAUDIO_TEST_ARGUMENT=passed"));
    assert!(lines.contains(&"DISABLE_AUTOUPDATER=1"));
}

#[test]
fn the_exit_code_is_claude_codes() {
    let output = claudio_claude_run(&["false"]);
    assert_eq!(output.status.code(), Some(1));
}
