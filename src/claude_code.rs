//! The Claude Code that claudio runs: one version, the one claudio's assumptions on Claude Code
//! were checked against, in claudio's own data directory. A `claude` the user runs apart from
//! claudio keeps its own version, so updating it never changes how claudio works.
//!
//! claudio only runs its copy, and `claudio claude install` installs it, as
//! `playwright install` installs the browser builds a Playwright release runs.
//! Ref: <https://playwright.dev/docs/browsers>, on Playwright's own copies of browsers
//!
//! claudio runs the binary as Anthropic publishes it, checked against its sha256, and leaves
//! the user's login to Claude Code's own sign-in, since Anthropic allows a subscription's use
//! on that condition.
//! Ref: <https://code.claude.com/docs/en/legal-and-compliance#authentication-and-credential-use>,
//! on the use of a subscription with Claude Code

use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// The version claudio runs and was checked against: each check of [`crate::contract`] passes
/// with it.
pub const VERSION: &str = "2.1.326";

/// The sha256 of the binary of each platform, from the manifest of the release, next to its
/// binaries.
/// Ref: <https://downloads.claude.ai/claude-code-releases/2.1.326/manifest.json>
const CHECKSUMS: [(&str, &str); 4] = [
    (
        "darwin-arm64",
        "e214ad76dcc0e846b03be28ed1c2734aacd4e27acb527cb7f8a9e2bed644e837",
    ),
    (
        "darwin-x64",
        "bd8e26290f93353590b831600a7ced02d625018fbaa2a82d8817368d3e2d2f82",
    ),
    (
        "linux-arm64",
        "98d56f6ffe53469767a74864a38eaf359d62ef557a8de1b1ad524d61a66ec119",
    ),
    (
        "linux-x64",
        "b6b3647d981130dc44fc670846ae97b6cde531ffb667cf9c4d17cfcafb38cb37",
    ),
];

/// The group of claudio's subcommands that act on the Claude Code it runs, each a verb after
/// the group's noun, as in `docker image ls` and `rustup toolchain install`.
/// Ref: <https://clig.dev/#subcommands>
pub const GROUP: &str = "claude";

/// The subcommand of [`GROUP`] that installs the copy.
pub const INSTALL: &str = "install";

/// The variable that names another Claude Code to run instead, like a newer one to try before
/// claudio is checked against it, which a warning then names.
const OVERRIDE: &str = "CLAUDIO_CLAUDE";

/// The Claude Code to run: the one the override names, or else claudio's copy.
pub fn program() -> Result<PathBuf, String> {
    if let Some(program) = env::var_os(OVERRIDE).filter(|program| !program.is_empty()) {
        return Ok(PathBuf::from(program));
    }
    let path = copy_path()?;
    if !path.exists() {
        return Err(format!(
            "Claude Code {VERSION} is missing: claudio {GROUP} {INSTALL} installs it"
        ));
    }
    Ok(path)
}

/// The subcommand of [`GROUP`] that runs claudio's Claude Code with the arguments that follow,
/// like `claudio claude run auth login`, as `uv run` and `bundle exec` run the version a project
/// pins. So no `claude` is needed apart from claudio's.
/// Ref: <https://bundler.io/man/bundle-exec.1.html>
pub const RUN: &str = "run";

/// Replaces claudio's process with `program` run with `args`. Claude Code then owns the
/// terminal, its signals and the exit code, as if the user ran it directly. Returns only the
/// error of a program that cannot start.
pub fn run(program: &Path, args: impl IntoIterator<Item = String>) -> String {
    let mut command = Command::new(program);
    command.args(args);
    keep_version(&mut command);
    let error = command.exec();
    format!("cannot start {}: {error}", program.display())
}

/// Turns off Claude Code's updates, so the copy keeps the version claudio was checked against.
/// Ref: <https://code.claude.com/docs/en/settings#environment-variables>
fn keep_version(command: &mut Command) {
    command.env("DISABLE_AUTOUPDATER", "1");
}

/// The command that runs `program` as claudio talks to it, in stream-json both ways.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.args([
        // TODO: Pass what turns bare mode off once `--bare` is the default for `--print`,
        // which Claude Code's docs announce. Bare mode ignores the subscription's login, as
        // well as CLAUDE.md files, hooks, plugins and auto-memory.
        // Ref: <https://code.claude.com/docs/en/headless#start-faster-with-bare-mode>
        "--print",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        // stream-json output needs it
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
    ]);
    keep_version(&mut command);
    send_session_state(&mut command);
    command
}

/// The latest time the sign-in of the account Claude Code uses ends for good, none for a
/// credential with no such end, like an API key, or for no sign-in. `claude auth status` reads
/// it from the stored login, without a call to the model, and so fast enough to wait for.
pub fn sign_in_end(program: &Path) -> Result<Option<SystemTime>, String> {
    let mut command = Command::new(program);
    command.args(AUTH_STATUS);
    keep_version(&mut command);
    // It exits with 1 when no one is signed in, and still writes the status
    let output = (command.stdin(Stdio::null()).stderr(Stdio::null()))
        .output()
        .map_err(|error| format!("cannot start {}: {error}", program.display()))?;
    read_sign_in_end(&output.stdout)
}

/// The arguments that make Claude Code write its sign-in's status as JSON.
pub const AUTH_STATUS: [&str; 3] = ["auth", "status", "--json"];

/// The latest time the sign-in ends, from what `claude auth status --json` writes, `status`.
///
/// Undocumented: [`crate::contract::the_sign_in_status_tells_when_it_ends`]
pub fn read_sign_in_end(status: &[u8]) -> Result<Option<SystemTime>, String> {
    let unreadable = |error: String| format!("Unreadable sign-in status from Claude Code: {error}");
    let status: Value =
        serde_json::from_slice(status).map_err(|error| unreadable(error.to_string()))?;
    match status.get("loginExpiresAt") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(time)) => time
            .parse::<jiff::Timestamp>()
            .map(|time| Some(SystemTime::from(time)))
            .map_err(|error| unreadable(error.to_string())),
        _ => Err(unreadable("no loginExpiresAt".to_string())),
    }
}

/// Makes Claude Code send its session state, which tells when Claude works.
///
/// Undocumented: [`crate::contract::session_state_comes_with_its_variable`]
fn send_session_state(command: &mut Command) {
    command.env("CLAUDE_CODE_SDK_READS_SESSION_STATE", "1");
}

/// Downloads claudio's copy and checks it against its sha256, then removes the copies of other
/// versions, which claudio no longer runs.
pub fn install() -> Result<(), String> {
    let path = copy_path()?;
    let directory = path.parent().expect("the copy is in a directory");
    if path.exists() {
        println!(
            "Claude Code {VERSION} is already installed in {}",
            directory.display()
        );
    } else {
        let (platform, checksum) = platform()?;
        println!("Downloading Claude Code {VERSION} for {platform}…");
        fs::create_dir_all(directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        // A download that fails leaves the partial file, which the next one overwrites
        let partial = directory.join("claude.part");
        download(platform, &partial)?;
        check(&partial, checksum)?;
        fs::set_permissions(&partial, fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("cannot make {} executable: {error}", partial.display()))?;
        fs::rename(&partial, &path)
            .map_err(|error| format!("cannot move {}: {error}", partial.display()))?;
        println!(
            "Installed Claude Code {VERSION} for {platform} in {}",
            directory.display()
        );
    }
    remove_other_versions(directory.parent().expect("the version is in a directory"))
}

/// The path of claudio's copy: `claudio/claude-code/<version>/claude` in `$XDG_DATA_HOME`, or in
/// `~/.local/share` when that is unset or empty.
fn copy_path() -> Result<PathBuf, String> {
    let data = match env::var_os("XDG_DATA_HOME") {
        Some(directory) if !directory.is_empty() => PathBuf::from(directory),
        _ => PathBuf::from(env::var_os("HOME").ok_or("HOME is unset")?).join(".local/share"),
    };
    Ok(data
        .join("claudio/claude-code")
        .join(VERSION)
        .join("claude"))
}

/// The platform's name in the release, with the sha256 of its binary.
fn platform() -> Result<(&'static str, &'static str), String> {
    let name = match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux-x64",
        (os, arch) => return Err(format!("Claude Code has no release for {os} on {arch}")),
    };
    let (_, checksum) = CHECKSUMS
        .iter()
        .find(|(platform, _)| *platform == name)
        .expect("each platform has its checksum");
    Ok((name, checksum))
}

/// Downloads the binary with curl, which shows its progress.
fn download(platform: &str, to: &Path) -> Result<(), String> {
    let url =
        format!("https://downloads.claude.ai/claude-code-releases/{VERSION}/{platform}/claude");
    let status = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--progress-bar",
            "--max-time",
            "600",
            "--output",
        ])
        .arg(to)
        .arg(&url)
        .status()
        .map_err(|error| format!("cannot run curl: {error}"))?;
    if !status.success() {
        return Err(format!("cannot download {url}: curl ended with {status}"));
    }
    Ok(())
}

fn check(path: &Path, expected: &str) -> Result<(), String> {
    let mut file =
        fs::File::open(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let actual = format!("{:x}", hasher.finalize());
    if actual != expected {
        return Err(format!(
            "{} has sha256 {actual}, not the pinned {expected}",
            path.display()
        ));
    }
    Ok(())
}

/// Removes the copies of versions other than the one claudio runs, from `versions`, the
/// directory of all copies.
fn remove_other_versions(versions: &Path) -> Result<(), String> {
    let entries = match fs::read_dir(versions) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("cannot read {}: {error}", versions.display())),
    };
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("cannot read {}: {error}", versions.display()))?;
        if entry.file_name() == VERSION {
            continue;
        }
        fs::remove_dir_all(entry.path())
            .map_err(|error| format!("cannot remove {}: {error}", entry.path().display()))?;
        println!(
            "Removed Claude Code {}",
            entry.file_name().to_string_lossy()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::contract;

    #[test]
    fn the_sign_in_end_is_read_from_its_status() {
        let status = contract::sign_in_status(Some("2027-01-03T06:13:42.091Z"));
        let ends = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(1_798_956_822_091);
        assert_eq!(read_sign_in_end(status.as_bytes()), Ok(Some(ends)));
        let status = contract::sign_in_status(None);
        assert_eq!(read_sign_in_end(status.as_bytes()), Ok(None));
        assert!(read_sign_in_end(b"{}").is_err());
    }

    #[test]
    fn a_file_passes_only_its_own_sha256() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("claude");
        fs::write(&path, "abc").expect("a written file");
        // The sha256 of "abc", from FIPS 180-2's examples
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(check(&path, abc).is_ok());
        assert!(check(&path, &"0".repeat(64)).is_err());
    }

    #[test]
    fn only_the_copy_of_the_version_claudio_runs_stays() {
        let versions = tempfile::tempdir().expect("a temporary directory");
        for version in [VERSION, "2.1.300", "2.1.301"] {
            fs::create_dir(versions.path().join(version)).expect("a version's directory");
        }
        remove_other_versions(versions.path()).expect("the other versions removed");
        let left: Vec<_> = fs::read_dir(versions.path())
            .expect("the directory")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert_eq!(left, [VERSION]);
    }
}
