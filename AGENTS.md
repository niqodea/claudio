# claudio

This file only points to what an agent would not find on its own. Rules and their reasons go where CONTRIBUTING.md's "Where a reason goes" says, or into a check that enforces them, and at most a pointer goes here. Ref: <https://code.claude.com/docs/en/best-practices>, "Only write down what Claude can't find by reading the repo"

- The words of every line claudio writes follow the rules in `src/wording.rs`
- Before committing, run `./lint` and `./test`, which needs `./install-test-deps` once, as CONTRIBUTING.md's "Run the tests" says
