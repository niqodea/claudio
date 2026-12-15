# Contributing

<!--
The sections follow what open source guides ask a contributing file to hold
Ref: https://opensource.guide/starting-a-project/, "Writing your contributing guidelines"
Ref: https://mozillascience.github.io/working-open-workshop/contributing/
-->

Thank you for helping with claudio.
To learn what claudio is and how to install it, start with the [README](README.md).

## Report a bug

Open an [issue](https://github.com/niqodea/claudio/issues) that says:

- what you did, what you expected, and what happened instead
- the commit of claudio you built, which `git rev-parse HEAD` prints in your clone
- your operating system and terminal, and tmux's version if you use it

A [debug log](docs/guide.md#debug-log) of the session shows what claudio and Claude Code sent each other.
The log holds the whole conversation, so read it before you attach it.

## Suggest a feature

Before you suggest a feature, read [what claudio takes on](docs/design.md#what-claudio-takes-on).
Then open an issue that says what you were doing when you needed the feature, and what you did instead.

## Set up

claudio builds with the Rust version that `rust-toolchain.toml` pins, which rustup installs on the first build.
Clone the repository, install the Claude Code that claudio runs, sign in to your Claude account, and run your build:

```sh
git clone https://github.com/niqodea/claudio
cd claudio
cargo run --bin claudio -- claude install
cargo run --bin claudio -- claude run auth login
cargo run --bin claudio
```

## Run the tests

While you change code, `cargo test --lib` runs the unit tests alone, in a fraction of a second.
Before committing, run `./lint` and `./test`, which runs every test below but the contract checks against the real Claude Code, in every terminal.

The tests come in kinds by what they need to run, as [Software Engineering at Google](https://abseil.io/resources/swe-book/html/ch11.html#test_size) sorts tests by the resources they use.
Most need nothing, and give the same result everywhere:

| Kind | Where | Needs | Runs with |
| --- | --- | --- | --- |
| unit | `#[test]` in `src` | nothing | `cargo test` |
| integration | `tests/run_claude_code.rs` | claudio and the fake Claude Code, which Cargo builds | `cargo test` |
| in a terminal | the other files of `tests` | Alacritty's engine, which Cargo builds | `cargo test` |
| against Vim | the comparison of the vi keys in `src/vi.rs` | Vim 9.1.1780 or later | `cargo test --features vim` |
| contract | `src/contract.rs`, run by `tests/fake_claude.rs` against the fake | the Claude Code that claudio runs, or the fake | `claudio claude check`, or `cargo test --features contract` for the fake |

A test goes in the first kind of the table that can fail on what it checks, as the book advises the smallest test that will do.
A test in a terminal checks only what a terminal alone shows, like a resize, keys typed before claudio starts, or a signal.
It runs in Alacritty's engine, `alacritty_terminal`, which the test feeds what claudio writes, with no window, as [Microsoft's tui-test](https://github.com/microsoft/tui-test) runs apps by default.
Since terminals differ in how they rewrap the screen as it resizes, a feature adds each other terminal, `tmux`, `wezterm`, `kitty` and `ghostty`, and the tests that hold only in tmux are ignored without it.
A test waits for what shows that a thing happened, as the book advises against a "wait-and-check" in its section on speed.
A timer is the last resort, for what nothing shows, like an exit that does not happen, or what tmux has drawn, and a test with one goes in a kind with a feature of its own, so `cargo test` never sleeps.
So the contract checks, which wait seconds on purpose, as one proves that Claude Code does not exit, stay out of `cargo test`.
Run them against the fake whenever you change `src/contract.rs`, `src/fake_api.rs` or `src/bin/fake-claude.rs`, so the fake keeps doing what the real Claude Code does, which the other tests rely on.
A bug that only a larger kind seems able to catch is a sign that the fix is not yet where the cause is: logic that a key reaches belongs in a unit test of the code that holds the state.

`./install-test-deps` installs tmux, kitty, Vim and Ghostty's engine into `test-deps`, which git ignores.
It builds Vim and Ghostty's engine from source, which needs a C compiler and ncurses.
Then `./test` runs every test but the contract checks against the real Claude Code, with every feature and those programs first on `PATH`:

```sh
./install-test-deps
./test
```

## Send a change

For a change bigger than a small fix, open an issue first, so that we agree on the change before you write the code.

A pull request holds one change with its tests, and passes `./lint` and `./test`.
Each commit message is one line in the [Conventional Commits](https://www.conventionalcommits.org) format, like `fix: keep the keys typed while claudio waits for the terminal`.
Every line claudio writes on screen follows the rules in `src/wording.rs`.

### Where a reason goes

Each decision is written down once, where someone changing the code will see it:

- A decision that affects one part of the code goes in that code's comment, on the item it explains.
- A decision that shapes all of claudio, rather than one part of the code, goes in [`docs/design.md`](docs/design.md).
- What users see goes in [`docs/guide.md`](docs/guide.md), without the reasons.
- [`README.md`](README.md) holds only what a new user needs to decide to try claudio, install it and get through a first session. Its highlights are what sets claudio apart. Every other fact it links to in the guide, rather than repeating it.

A reason states a fact that holds on its own, never which other code relies on it.
Where another place needs the same reason, it points to the one place that holds it, rather than repeating it.

This follows [A Philosophy of Software Design](https://web.stanford.edu/~ouster/cgi-bin/book.php), section 16.4: "document each design decision exactly once".
It also follows [Google's documentation guide](https://google.github.io/styleguide/docguide/best_practices.html): "'Why' explanations are for inline comments".

## License

By sending a change, you agree to release it under claudio's [MIT License](LICENSE).
