# claudio

Claude Code that prints to your normal scrollback. No full-screen TUI.

claudio runs Claude Code and writes the conversation to your terminal as plain output, like any command-line program.
You type in a small input box at the bottom.

## Why claudio

- **Your terminal works as usual.** The conversation is ordinary scrollback, so you scroll, search and copy it with your terminal's own keys, and it stays after you quit. Ctrl+O shows anything that was cut short.
- **Questions wait for you.** Claude's questions, plans and permission requests wait in a queue until you open them with Ctrl+Y, so you can keep typing your next message.
- **Vi keys in the input box**, and Ctrl+E opens your message in `$EDITOR`.
- **Costly keys take two presses.** A key that would lose something names the loss and waits for a second press. For example, a message sent after a long pause costs more, since Claude Code has to cache the whole conversation again, so Enter then needs a second press.
- **Your own subscription.** claudio runs Claude Code as Anthropic publishes it, and you sign in through Claude Code itself. claudio never reads or stores your login.

## Before you use it

- claudio is not made or endorsed by Anthropic.
- It relies on how Claude Code behaves, and some of that behavior is not documented. So it runs only the version of Claude Code it was checked against. A newer Claude Code reaches you with claudio's next release.
- It runs on Linux and macOS, and is tested in tmux. Other terminals may work, but resizing the window may leave stray copies of the input box in your scrollback.

## Install

claudio needs [Rust](https://rustup.rs). Build it, then download the Claude Code it runs:

```sh
git clone https://github.com/niqodea/claudio
cargo install --path claudio --bin claudio
claudio claude install
claudio claude run auth login
```

## Get started

`claudio claude run` runs claudio's own Claude Code with the arguments that follow, so you need no other.

Run `claudio` in your project, like you would run `claude`.
Type your message and press Enter.

These keys cover most of a session:

| Key     | Does                                        |
| ------- | ------------------------------------------- |
| Enter   | sends your message                          |
| Ctrl+C  | stops Claude's turn                         |
| Ctrl+Y  | opens Claude's questions                    |
| Ctrl+O  | shows the whole conversation                |
| Ctrl+L  | starts a fresh session, keeping your text   |
| Ctrl+D  | ends the session                            |
| Esc `:` | runs a Claude Code command, like `compact`  |

To pick up a session later, run the command claudio prints when it ends, like `claudio --resume <id>`.
For anything claudio lacks, `claudio claude run --resume <id>` opens the same session in Claude Code.

## Learn more

- [User guide](docs/guide.md): every key, command, setting and color
- [Design](docs/design.md): the decisions that shape all of claudio
- [Contributing](CONTRIBUTING.md): where a reason goes, and the tests

## License

[MIT](LICENSE)
