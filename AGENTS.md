# claudio

This file only points to what an agent would not find on its own. claudio's rules and their reasons live in the README and in the doc comment of the code each one governs: add a new rule there, or a check that enforces it, and at most a pointer here. Ref: <https://code.claude.com/docs/en/best-practices>, "Only write down what Claude can't find by reading the repo"

- The words of every line claudio writes follow the README's Wording section
- Before committing, run `./lint` and, after `./install-test-deps`, `PATH="$PWD/test-deps/bin:$PATH" cargo test --all-features`
