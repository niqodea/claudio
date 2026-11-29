# claudio

Claude Code with plain terminal I/O, and no full-screen app.

```
››
Why can't users sign up with a plus in their email?
‹‹
○ #00 Read: `app/signup.py`
✓ #00 Read: import re (+40 lines)

‹‹
The email check rejects a + before the @, so I'd allow it.
›› T1 S0 W1 │ Y0 B0 A0 │ idle                                 I
Go ahead, and add a test for it
~
~
```

The conversation goes to your terminal's scrollback like any program's output.
Below it sit a label row, which says what Claude does, and a small input box.

## Highlights

- **Plain scrollback**: you scroll, search and copy the conversation with your terminal's own keys, even after you quit.
- **A searchable full view**: Ctrl+O opens the whole conversation in `less`, subagents' calls included.
- **Typing while Claude works**: a message you send moves Claude's running tools to the background, and Claude reads it at once.
- **Built around vi**: vim's keys run the whole interface, like `:` for Claude Code's commands.
- **No eye candy**: one plain row says what Claude does, and nothing spins or flashes to pull your eyes from what you read.
- **Questions that wait**: Claude's questions, plans and permission requests wait until you open them, so your typing never answers one.
- **No costly slips**: a key that would lose something, or a message that would cache the whole conversation again, asks for a second press.
- **Your plan, not API prices**: claudio runs the official Claude Code, which you sign in to yourself, so your Claude subscription pays, where third-party tools need an API key.
- **Word wrap that survives a resize**: with [a patched tmux](https://github.com/niqodea/tmux/compare/7bc2715e...e0253c9c), Claude's prose wraps at spaces, and each line still copies whole and wraps again when you resize.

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

`claudio claude run` runs claudio's own Claude Code with the arguments that follow, so you need no other.

## Get started

Run `claudio` in your project, type your message and press Enter.
The input box starts in insert mode, and Esc takes you to normal mode, as in vi.
You can type your next message while Claude works.
Ctrl+C stops Claude's turn.

When Claude asks something, the label row says what it asks, like `asking to run Bash`.
Ctrl+Y opens the question.
There, `j` and `k` move between the options, and Enter picks one.

Ctrl+D ends the session.
The last line prints the command that resumes the session later.
For anything claudio lacks, `claudio claude run --resume <id>` opens the same session in Claude Code's own interface.

## Good to know

- claudio is not made or endorsed by Anthropic.
- claudio relies on how Claude Code behaves, and some of that behavior is undocumented. So claudio runs only the version of Claude Code it was checked against. A newer Claude Code reaches you with claudio's next release.
- claudio is tested in tmux. Other terminals may work, but resizing the window may leave stray copies of the input box in your scrollback.

## Learn more

- [The user guide](docs/guide.md) has every key, command and color, and the settings of claudio's config file.
- [The design document](docs/design.md) has the decisions that shape all of claudio.
- [The contributing guide](CONTRIBUTING.md) says where each fact goes and how to run the tests.

## License

claudio is under the [MIT License](LICENSE).
