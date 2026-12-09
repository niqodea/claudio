# claudio

Claude Code with plain terminal I/O, the Unix way.

![A claudio session, run from the shell: you ask why users can't sign up with a plus in their email, Claude reads app/signup.py and answers, and your next message waits in the input box](docs/example.svg)

Below the conversation sit a label row and a small input box.

## Highlights

- **Plain scrollback**: you scroll, search and copy the conversation with your terminal's own keys, even after you quit.
- **Built around vi**: vim's keys run the whole interface, like `:` for Claude Code's commands.
- **A calm screen**: nothing on screen moves unless there is something new to read.
- **Word wrap that survives a resize**: with [a patched tmux](https://github.com/niqodea/tmux/compare/7bc2715e...e0253c9c), Claude's prose wraps at spaces, and each line still copies whole and wraps again when you resize.
- **Your plan, not API prices**: claudio is a frontend for the official Claude Code, not a replacement for it. It starts the unmodified `claude -p` with your own sign-in and only reads and writes its JSON stream, which Anthropic [counts against your Claude subscription](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan). Tools that replace Claude Code need an API key or bill your usage per token.

## Install

claudio runs on Linux and macOS.
It needs Rust, which [rustup](https://rustup.rs) installs.
Build claudio, download the Claude Code it runs, and sign in to your Claude account:

```sh
git clone https://github.com/niqodea/claudio
cargo install --path claudio --bin claudio
claudio claude install
claudio claude run auth login
```

`claudio claude run` runs claudio's own copy of Claude Code with the arguments that follow.

## Get started

Run `claudio` in your project, type your message and press Enter.
The input box starts in insert mode, and Esc takes you to normal mode, as in vi.
Ctrl+C stops Claude's turn.

Ctrl+D ends the session.
The last line prints the command that resumes the session later.
For anything claudio lacks, `claudio claude run --resume <id>` opens the same session in Claude Code's own interface.

## Good to know

- claudio is not made or endorsed by Anthropic.
- claudio runs only the Claude Code version it was checked against, since it relies on undocumented behavior. Newer versions come with claudio's releases.
- claudio's tests run in tmux and in the engines of Alacritty and WezTerm. On a resize, tmux keeps the label row and the input box in place, and so does kitty 0.34 or later, going by kitty's source code, though the tests do not run in kitty. In other terminals a resize can leave stray copies of the label row and the box on screen or in your scrollback, and claudio warns about this as it starts.

## Learn more

- [The user guide](docs/guide.md) has every key, command and color, and the settings of claudio's config file.
- [The design document](docs/design.md) has the decisions that shape all of claudio.
- [The contributing guide](CONTRIBUTING.md) says how to report a bug, suggest a feature and send a change.

## License

claudio is under the [MIT License](LICENSE).
