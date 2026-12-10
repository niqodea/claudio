//! The fake Claude Code writes what claudio assumes the real one writes, as far as the checks
//! that make no call to the API tell, so manual tests with it show what the real one would.

use std::path::Path;

#[test]
fn the_fake_passes_the_free_checks() {
    let fake = Path::new(env!("CARGO_BIN_EXE_fake-claude"));
    // A config directory of the test's own keeps the fake's copy of the usage out of the user's
    let config = tempfile::tempdir().expect("a temporary directory");
    // The test is alone in its binary, and sets it before its threads start, so no other thread
    // reads the environment meanwhile
    unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", config.path()) };
    // The checks run at once, since some wait seconds on purpose, like the one that proves Claude
    // Code does not exit, and each starts a fake of its own
    let failures: Vec<String> = std::thread::scope(|scope| {
        let runs: Vec<_> = claudio::contract::CHECKS
            .iter()
            .filter(|check| !check.setup.is_paid())
            .map(|check| (check.name, scope.spawn(|| check.setup.run(fake))))
            .collect();
        runs.into_iter()
            .filter_map(|(name, run)| {
                let result = run.join().expect("a check that ends without panicking");
                result.err().map(|error| format!("{name}: {error}"))
            })
            .collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
