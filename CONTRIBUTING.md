# Contributing

## Where a reason goes

Each decision is written down once, where someone changing the code will see it:

- A decision that affects one part of the code goes in that code's comment, on the item it explains.
- A decision that shapes all of claudio, rather than one part of the code, goes in [`docs/design.md`](docs/design.md).
- What users see goes in [`docs/guide.md`](docs/guide.md), without the reasons.
- [`README.md`](README.md) holds only what a new user needs to decide to try claudio, install it and get through a first session. Its highlights are what sets claudio apart. Every other fact it links to in the guide, rather than repeating it.

A reason states a fact that holds on its own, never which other code relies on it.
Where another place needs the same reason, it points to the one place that holds it, rather than repeating it.

This follows [A Philosophy of Software Design](https://web.stanford.edu/~ouster/cgi-bin/book.php), section 16.4: "document each design decision exactly once".
It also follows [Google's documentation guide](https://google.github.io/styleguide/docguide/best_practices.html): "'Why' explanations are for inline comments".

## Tests

Before committing, run `./lint` and the tests.

The tests come in kinds by what they need to run, as [Software Engineering at Google](https://abseil.io/resources/swe-book/html/ch11.html#test_size) sorts tests by the resources they use.
Most need nothing, and give the same result everywhere:

| Kind | Where | Needs | Runs with |
| --- | --- | --- | --- |
| unit | `#[test]` in `src` | nothing | `cargo test` |
| integration | `tests/fake_claude.rs` and `tests/run_claude_code.rs` | claudio and the fake Claude Code, which Cargo builds | `cargo test` |
| in a terminal | the other files of `tests` | tmux 3.8 or later | `cargo test --features tmux` |
| against Vim | the comparison of the vi keys in `src/vi.rs` | Vim 9.1.1780 or later | `cargo test --features vim` |
| contract | `src/contract.rs` | the Claude Code that claudio runs | `claudio claude check` |

`./install-test-deps` installs tmux and Vim into `test-deps`, which git ignores.
It builds Vim from source, which needs a C compiler and ncurses.
Then run every test but the contract checks with those programs first on `PATH`:

```sh
./install-test-deps
PATH="$PWD/test-deps/bin:$PATH" cargo test --all-features
```
