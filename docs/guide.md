# User guide

<!--
Written as reference, one of the four kinds of documentation in Diátaxis
Ref: https://diataxis.fr/reference/, "Instead, link to how-to guides, explanation and introductory tutorials"
-->

This guide describes everything you can do with claudio and everything it shows.
For a first session, start with the [README](../README.md).
For why claudio works as it does, read [the design document](design.md).

- [Starting claudio](#starting-claudio)
- [Config](#config)
- [Keys](#keys)
- [Commands](#commands)
- [Questions](#questions)
- [The conversation](#the-conversation)
- [Colors](#colors)
- [Debug log](#debug-log)

## Starting claudio

```
usage: claudio [--resume <id>] [--settings <file>] [--plugin-dir <dir>] [--tools <tools>]
               [--system-prompt-file <file>] [--command <command>]
       claudio claude install
       claudio claude check [--paid]
       claudio claude run [<argument>...]
```

claudio runs Claude Code in its non-interactive mode, `claude -p`.
claudio takes a few of `claude`'s options under the same names and passes them on to Claude Code: `--resume <id>`, `--settings <file>`, `--plugin-dir <dir>`, `--tools <tools>` and `--system-prompt-file <file>`.
Claude Code records the system prompt on a session's first request and sends that record again on every resume until the session is compacted, so `--system-prompt-file` changes only a new session.
Any other argument stops claudio with the usage line, which `--help` also prints.

`--command <command>` runs one of Claude Code's commands as the session starts.
You write the command without its `/`, as on the [command line](#commands), like `claudio --command "loop 30m"`.

### Its own Claude Code

claudio runs its own copy of Claude Code, at the one version claudio was checked against.
`claudio claude install` downloads that copy, checks its sha256, and removes the copies of other versions.
The copy goes into `claudio/claude-code` in `$XDG_DATA_HOME`, or in `~/.local/share` when that is unset.
The copy never updates itself.
A `claude` you run apart from claudio keeps its own version.

`claudio claude run` runs claudio's copy of Claude Code with the arguments that follow, as if you ran `claude` with them.
You need no other Claude Code.
You sign in with `claudio claude run auth login`.
`claudio claude run --resume <id>` opens a session in the interactive Claude Code.

To try another Claude Code, name it in `CLAUDIO_CLAUDE`, like `CLAUDIO_CLAUDE=claude claudio`.
When that Claude Code's version is not the one claudio was checked against, claudio warns in orange as it starts.
When Claude Code refuses claudio's request for the context's usage, or answers it in a shape claudio cannot read, claudio exits at startup and says why.

`claudio claude check` runs the contract checks, which tell whether a Claude Code still works with claudio.
`claudio claude check` tests the Claude Code that claudio runs, or the one `CLAUDIO_CLAUDE` names.
The checks that have Claude answer run only with `--paid`, on the cheapest model, and cost a few cents in all.

### Permissions and billing

claudio has no key to switch the permission mode.
Claude Code's settings set the permission mode, like auto mode in `~/.claude/settings.json`:

```json
{ "permissions": { "defaultMode": "auto" } }
```

The calls Claude Code asks you to allow wait among Claude's [questions](#questions).

When the shell has `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN` set, Claude Code pays with them instead of your subscription.
The interactive Claude Code asks you before it uses a key from the shell, but `claude -p` does not, so claudio warns in orange as it starts.
To always use the subscription, empty both variables for every Claude Code session in `~/.claude/settings.json`:

```json
{ "env": { "ANTHROPIC_API_KEY": "", "ANTHROPIC_AUTH_TOKEN": "" } }
```

## Config

claudio reads `claudio/config.toml` in `$XDG_CONFIG_HOME`, or in `~/.config` when that is unset, once as it starts.
Every setting is optional, and these are the defaults:

```toml
# The rows of the input box
input_rows = 3
# The columns a noisy line takes at most: a tool call's input or a tool's output
max_noisy_line_columns = 88
# The columns a table of Claude's takes at most as a grid
max_table_columns = 88
# How Claude's text shows while Claude writes it: "chunk", each piece as Claude Code sends it,
# or "line", each line once it ends
stream = "chunk"
# Where the terminal breaks Claude's prose too wide for the screen: "edge", as every terminal
# does, or "ask-spaces", which asks it to break at spaces, as only a patched tmux can so far
prose_wrap = "edge"
```

A noisy line wider than its limit loses its end to `…`, and Ctrl+O shows it whole.
A table wider than its limit shows as a numbered list, with a line for each cell, as psql shows a table too wide for its screen.
A table shown as a list still copies as Markdown.

With `stream = "line"`, a paragraph shows only once Claude ends it, and the label row says `writing` meanwhile.
With `stream = "line"`, no resize leaves a copy of Claude's text in the scrollback.
With the default, shrinking the terminal while Claude writes a paragraph taller than the screen leaves a copy of the paragraph's start in the scrollback.
With either setting, narrowing a tmux pane a column at a time, like dragging its border, can leave copies of the label row in the scrollback.

With `prose_wrap = "ask-spaces"`, claudio asks the terminal as it starts whether it can wrap Claude's prose at spaces.
If the terminal can wrap at spaces, a word never breaks across two rows, and each line still copies as one line.
Only [a patched tmux](https://github.com/niqodea/tmux/compare/7bc2715e...e0253c9c) wraps at spaces so far.
If the terminal cannot, claudio says so in orange.

A setting claudio does not know, or a 0, stops claudio with an error that names it.

## Keys

Keys come in two kinds.

**Session keys** act on the session.
Session keys work the same in every vi mode. Ctrl+E changes your text through your editor, and Ctrl+Q pops what you sent:

| Key    | Action                                                   |
| ------ | -------------------------------------------------------- |
| Ctrl+C | stops Claude and `:!`, or refuses what Claude asks       |
| Ctrl+K | stops everything that runs, in the background too        |
| Ctrl+D | ends the session, when the input is empty                |
| Ctrl+L | clears the context with a new session, keeping your text |
| Ctrl+E | opens your text in `$EDITOR`, or vi when it is unset     |
| Ctrl+O | shows the whole conversation                             |
| Ctrl+S | shows the status                                         |
| Ctrl+Y | opens the questions Claude asks, or goes back from them  |
| Ctrl+N | moves down the options, among the questions              |
| Ctrl+P | moves up the options, among the questions                |
| Ctrl+Q | pops the newest of what you sent that waits              |
| Ctrl+Z | moves your running `:!` to the background                |

**Every other key works on your text.**
Enter sends your text, and the other keys edit your text as vi does.
The box starts in insert mode.
To clear the input, use vi, like `S` or `ggdG` in normal mode, and `u` brings it back.
In insert mode, Ctrl+B and Ctrl+F move left and right, as in readline.

### The label row

The row above the input box says what Claude does.
The label row starts with who moves next: `››` while the next move is yours, like a message, an answer or a second press of a key, and `‹‹` while Claude works.
`››` and `‹‹` also start your lines and Claude's in the conversation.
The label row's right end shows where your keys go: `N` for normal mode, `I` for insert, `V` for visual and `C` for the command line.
While a vi command is half typed, its last 3 keys show just left of that letter, like `d2  N`, or `00d N` for `100d`.
Enter and the session keys cancel a half-typed command and still do their usual job.
A dim `~` marks each row of the box past your text's end, as vim marks the rows past a buffer's end.

`A` on the label row counts the subagents that run, in the foreground or in the background, up to 9 and then `+`, with `-` for none.
`B` after `A` counts the tasks Claude runs in the background, also up to 9 and then `+`, with `-` for none.

### Suggestions

When Claude Code suggests your next message, the suggestion shows in grey after your text.
The Right arrow, or Ctrl+F in insert mode, takes the whole suggestion.
In normal mode, moving the cursor into the suggestion takes the part it moves over: `w` takes a word, and `fx` takes up to and including the next `x`.
Edits change only your text, never the suggestion.

### Keys that take two presses

A key that loses something no key brings back waits for a second press.
While the key waits, the label row names the loss in orange, like `Enter again refuses 2 questions and sends on a possibly cold cache`.
These keys take two presses:

- Ctrl+D
- Ctrl+L, once the session had a call
- Ctrl+C on questions
- Ctrl+K, while tasks run in the background
- Enter on a message or a command while questions wait, since it refuses them
- Enter when the cache may be cold, since the call then writes the whole context to the cache again, at a price above that of new input
- a key that answers a question and leaves out your own text

The cache may be cold once its time to live passed, and while its age is unknown, as in a resumed session.
Any other key, or a paste, cancels the wait.
When the loss changes during the wait, the key waits for one press more.

### Stopping, clearing and ending

Ctrl+C stops Claude and the shell command you run, and leaves what runs in the background running.
It also holds what you sent that still waits, as [What you send](#what-you-send) tells.
Ctrl+K stops Claude, your shell command and every task in the background, and the session goes on.

Ctrl+L starts a new session, as Claude Code's `/clear` does, and keeps your text in the box for the new session.
While tasks run in the background, Ctrl+L waits for them to end before it clears, so their results stay in the session that started them.
While Ctrl+L waits, the label row says `clear waits for background tasks · Ctrl+C stops` in orange.
A line marks the clear, like `─── cleared ─── · resume with claudio --resume <id>`, and the command on that line resumes the old session.

Ctrl+D ends the session once Claude is idle and the background tasks end, and its first press says so.
Until the session ends, the label row says what the end waits for, like `end waits for Claude's reply · Ctrl+C stops`.
The session closes with `─── ended ───`.

While a clear or the end waits, Ctrl+C and Ctrl+K both stop everything, and Ctrl+C does so on its first press.

Closing the terminal, or `kill`, ends claudio at once, with no closing line.
Closing the terminal or `kill` also ends Claude Code, which stops Claude and its background tasks, as closing an interactive Claude Code does.

Text you send that starts with `/` reaches Claude as written, so a `/clear` you type is a message like any other.

## Commands

`:` in normal mode opens the command line on the box's last row, where you write one of Claude Code's commands.
Your text waits in the rows above the command line.
You write the command without its `/`, like `compact` or `model sonnet`.

Tab completes the command's name with the next of the session's commands that start with what you typed, and Shift+Tab with the one before.
After the last command, Tab brings back what you typed.
The commands Tab completes are those Claude Code lists for the session: its own and your skills.
A plugin's skill starts with its plugin's name, like `anthropic-skills:pdf`.
The command line edits as the box does in insert mode, Esc closes it, and Enter runs it.

Claude Code runs a command once Claude is idle, and the conversation shows the command as yours then, like `›› :model sonnet`, and Claude Code's answer as its reply, marked with the command, like `‹‹ :model` and then `Set model to Sonnet 5.5 for this session only`.
`/compact` has no answer, so the compaction shows instead, like `compacted from 19,812 to 6,578 tokens`.
`/clear` shows as the boundary of the new session, as Ctrl+L does.
`btw` and a question, like `btw why does this test fail?`, asks Claude a side question at once, while Claude works too, as Claude Code's `/btw` does: Claude answers from the conversation with no tools, and neither the question nor the answer joins the conversation.
The conversation shows them as a command and its answer, once Claude finishes the text it is writing.
`!` and a shell command, like `!git status`, runs the command with your shell, `SHELL`, in the session's directory, while Claude works too.
The conversation shows it at once, like `›› :!git status`, and how it ended once it ends, with the first line of its output, like `✓ :!git status: On branch main (+4 lines)`, and Ctrl+O shows all of it.
It runs beside the session, which goes on, with no input, so a command that asks for some gets none, and Ctrl+C stops it.
Claude gets the command with its output once it ends, as Claude Code's own `!` gives them, and replies to them unless `respondToBashCommands` is `false` in your settings.
Each command runs in a shell of its own, so a `cd` lasts only for its command, and your aliases are not there.
`&` and a shell command, like `&npm run dev`, runs it in the background at once, beside what waits, as a shell's trailing `&` does: `B` counts it, Ctrl+K stops it, and Claude gets it with its output once it ends, as for `!`.
Claude Code hands a command it does not know to Claude, as a message.
So Enter on a command needs a second press when the cache may be cold, as on a message.

## Questions

Claude asks in three kinds of requests:

- the questions of a call of `AskUserQuestion`
- a plan to carry out, from plan mode
- a call to allow, when Claude Code's permission mode and rules leave it to you

Each request waits until you open it, so no key meant for your message answers one.
The label row says in bold what the oldest one asks, how many more wait, and the key that opens them, like `asking to run Bash · 2 more · Ctrl+Y opens`.
Enter on a message refuses the requests, so it needs a second press while any waits.
Ctrl+Y shows the requests one at a time, and Ctrl+Y or Esc goes back to your message.
Each request goes to Claude Code as soon as you answer it.
It keeps its place in the view, marked `answered` or `refused` in its title and in green or red on the label row, and the view moves on to the next request that needs you, so `q w e r` keep naming the same requests while you are in the view.
The settled requests go once you leave the view.

### The screen of a request

- The title says the request's kind: `── Question`, `── Plan` or `── Permission`. When more than one request waits, it also shows the place of the one shown, like `── Plan ──── 2/7 ──`.
- The label row names the request: a question by its header, a call by its tool, and a plan as `Plan`.
- The label row's right end shows your progress. `a`, `s`, `d` and `f` are a call's questions, green once submitted. `q`, `w`, `e` and `r` are the requests. The one shown is in reverse, like `a s - - │ q w e -`. A `-` stands for a slot with nothing in it.
- The block under the title shows the request in 8 rows, whatever its length, so the options never move while you answer.
- A longer question ends in `… N more lines · Ctrl+O shows it whole`. Ctrl+O there opens the whole conversation at the request, to read with less's keys, and `q` brings you back.
- When a question's options have previews, like code to compare, the block shows the preview of the option under the cursor.

A shorter screen gives up the box's rows first, then the block's, then the options', which scroll.
Every `…` and every row that counts hidden lines stands for text that Ctrl+O shows whole.

### Answering

A question shows its options as numbered lines between the label row and the input box.
The last item, marked `>`, is your own answer, which you write in the box.
The cursor starts on the first option.

| Key                  | On the list                                                    |
| -------------------- | -------------------------------------------------------------- |
| `j`/`k`, `↓`/`↑`     | move between the options                                       |
| `1`–`9`              | move to an option, or tick it on several choices               |
| Space                | tick the option, on several choices                            |
| Enter                | submit the option, or the ticked ones on several choices       |
| `>`                  | write your own answer in the box                               |
| `]`/`[`              | go to the next or previous question                            |
| `a` `s` `d` `f`      | go to that question                                            |
| `}`/`{`              | go to the next or previous request                             |
| `q` `w` `e` `r`      | go to that request                                             |
| Esc                  | go back to the message                                         |

A number only moves the cursor, so you see your choice before Enter answers it.
Picking the `>` item takes you into the box, in insert mode.
In the box, Enter submits your answer.
On several choices, Enter instead ticks your answer and takes you back to the list.
Esc in normal mode also takes you back to the list, and keeps your text without ticking it.
Space on your ticked answer unticks it, and keeps the text.
Every question needs an answer: to pick none of several choices, say so in your own answer.
Ctrl+N and Ctrl+P move between the options from anywhere, the box too.

Claude Code takes the answers to a call's questions together.
So Enter submits a question and moves on to the next one not submitted.
A submitted question shows its answer in green, and Enter opens it again.
Once all are submitted, the review lists the answers: Enter sends them, or opens again the ones you unticked.
`]` after the last question also reaches the review.
A call of one question has nothing to review, so Enter sends its answer at once.
Claude gets the options' labels and your words, never the numbers.
Each request keeps where you were and what you picked, so you find it as you left it.

### Plans and permissions

A plan or a call to allow is a request of one question, whose options are `y` and `n`.
`y` and `n` only move the cursor, and Enter answers.
`refuse, and stop Claude` refuses the request and stops Claude, as Ctrl+C does.
Your own answer also refuses the request, but Claude reads your words and goes on from them without stopping.

A plan shows as written, and the last row says who asked.
A call shows its input, then two rows about the request:

- After `?`, why Claude Code asks, like `A rule in your settings asks before this call`, or `no reason given`.
- After `↳`, who asked: a subagent, by its tag and task, like `#0a Review the diff`, or `main agent`.

The input shows each field after a sign:

- Bash shows `$` before its command, `#` before its description, `t` before its timeout and `&` before where it runs.
- An Edit shows `-` before what it takes out and `+` before what it puts in, in red and green.
- `@` comes before a file or a URL, and `│` before a Write's content or a WebFetch's prompt.
- A field the call leaves out shows its default in grey, like `t default`.
- Another tool's call, like an MCP tool's, shows each field by its name. An MCP tool's call starts with its server, like `mcp_server: claude.ai Google Drive`.

A call that Claude Code deems dangerous opens on `n`, as Claude Code's own prompt does.
On such a call, the option to allow reads `allow (dangerous)`, in orange, and asks for a second Enter.
The conversation shows a call you allow with the call's tag, like `allowed #01 Bash: Run the tests`.
A request Claude Code stops waiting for, like one that another client answered through Remote Control, stays where it is, so nothing moves under your keys.
Its title says `withdrawn`, its key on the label row turns orange, and the rest goes grey, since its options answer nothing.
What you picked and wrote on it stays, and Ctrl+C discards the request, with a second press when it holds your answers.
Enter drafts a message from your answers instead. It waits for a second press, since the request can go just as you press Enter for the question, and then opens the review of your answers, a plan's or a permission's reason too.
There Space unticks the ones to leave out, and Enter puts the rest in the box, a line each, like `Code style › Arrow function`, above what the box already holds, as one change that `u` takes out.
The conversation shows `withdrawn #01 Bash: Run the tests`.
A call you refuse fails, and its line shows what Claude Code tells Claude, with your words if you gave any.

## The conversation

Each tool call's line starts with a tag, like `#0a`, which its result's line repeats.
A call's line shows Claude's description of the call, or else the call's input as code.
Ctrl+O shows the whole input.

`‹‹ summarized` starts a narration: a message Claude wrote to you between tool calls.
The API sends a narration only as its own summary, so you never read Claude's exact words.

### Subagents

A subagent shows as the call that starts it, and a line as it ends, like `✓ #0a Agent: completed · 12 calls`, or `✗` with `failed` or `stopped`.
The call names the subagent's type when it is not the default, like `○ #0a Agent: code-reviewer · Review the diff`.
The subagent's own calls show only in the full view, tagged like `#0a#03`, so a search there for `#0a` finds all it did.
A subagent that Claude resumes with SendMessage keeps its tag, like `○ #0f SendMessage: #0a`.
While Claude waits for a call, the label row names its tool and tag, like `running Bash #03`.
Only the subagents that Claude starts show, since Claude Code does not report the calls of a subagent that another one starts.

### What you send

What you send, a message, a command or a shell command, waits in one line, in the order you sent it, and goes once it reaches the front.
A message and a command go to Claude Code, and a shell command starts at once.
What you send waits until what you sent before it is done: a message once Claude reads it, a command once it ran, and a shell command once it ended.
So Claude reads the output of `!npm test` before the message you sent after it, and `!npm test` sent after a message starts once Claude reads the message.
Messages that wait next to each other go as one, joined by line breaks, and get one reply.

The conversation shows a message once Claude reads it, as Claude Code tells it: at once while Claude is idle.
A message you send while Claude thinks or writes waits in Claude Code's queue, and Claude reads it beside the next call's result, or once Claude is idle.
A command runs once Claude is idle.
While something waits, the label row counts it, like `2 queued · Ctrl+Q pops`.

Ctrl+Q pops the newest of what waits: a message into the box, on the lines above your text, with the cursor after it in insert mode, and a command onto the command line.
Each press pops the next newest.
A message Claude Code already holds comes back once Claude Code drops it, usually at once: meanwhile the label row says `pop waits for Claude Code · Ctrl+C stops`, and what you type waits, then lands after the message.
Ctrl+C stops waiting, and the message then shows in the conversation as dropped, never in the box.
A shell command that runs cannot be popped: Ctrl+C stops it, and Ctrl+Z moves it to the background, where it goes on and what waits behind it goes on too.
While it runs, the label row shows the key, like `running :!npm · Ctrl+Z backgrounds`, since your message waits for it, while a call of Claude's moves to the background by itself when you send a message.
Claude gets its output once it ends, wherever it ran. While it runs in the background, `B` counts it, and Ctrl+K stops it.
Enter sends what the box holds as one message.

A key that stops Claude, like Ctrl+C, Ctrl+K or Ctrl+L, holds what waits: nothing of it goes, and what you send meanwhile joins it, in order.
The label row says so in orange, like `3 held · Enter on empty box sends · Ctrl+Q pops`.
Enter on an empty box sends what is held, on its second press, which the label row asks for with `Enter again sends 3 held`.

When Claude read a message before it could come back, the label row says `already sent` until your next key.
When Claude Code drops a queued message before Claude reads it, the conversation shows the message, so you can send it again.

### Background tasks

A message you send while Claude waits for a call moves the call to the background, where it goes on, and Claude reads your message without stopping: at once for a subagent, and within a second for a command. So does a message that waits in the queue when Claude starts a call.
With background tasks turned off, as `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS` does, the call stays, and your message waits for it to end.

A task in the background keeps its call's tag to the end.
A background task's result says `◌ #00 Bash: running in background`, and a line says how it ended, like `✓ #00 Bash: completed`.
Ctrl+O shows what Claude Code told Claude of the task, like the file its output goes to, which `tail -f` follows.

## Colors

Each color means one thing, and a character on the line says it too:

| Style | Means |
| ----- | ----- |
| The default color | what you and Claude write |
| Bold | headings, strong text, code, tool names, question names, the option under the cursor and the request that waits on the label row |
| Dim, or grey on the bar | what stays in the background, like a call's result and the suggestion of your next message |
| The bar's background | what is yours: your lines and the input box |
| Cyan | the conversation's marks: `››`, `‹‹`, the rules of `─── cleared ───`, the cursor `❯` among options and `command:` |
| Reversed | what's picked out: your selection and the request or question shown |
| Orange | what needs your attention: a warning after `!`, a key that waits for a second press, a cache that turns cold, a limit near its end |
| Red | what failed or was removed: an error after `!`, a limit reached, the lines a diff removes |
| Green | what is done or added: a submitted answer, the lines a diff adds |

Code in a language shows in the colors of its grammar, which your terminal's palette sets.

## Debug log

To see where a session went wrong, name a file in `CLAUDIO_LOG`, like `CLAUDIO_LOG=/tmp/claudio.log claudio`.
claudio adds to the end of the file.
If the log file cannot be opened, claudio exits at startup.

The log holds one record for each thing claudio exchanges with Claude Code and the terminal:

- `start`: claudio's version, arguments and process id, the Claude Code it runs, and the terminal
- `from_claude`: a line Claude Code writes, whole
- `to_claude`: a line claudio sends Claude Code
- `claude_code_stderr`: a line of Claude Code's error output
- `terminal`: a key, paste or resize the terminal sends
- `phase`: the input line goes to writing, answering or ending
- `input`: what the session acts on, like a question or Claude becoming idle
- `program`: the editor ended
- `error`: an error claudio shows
- `claude_code_exit`: Claude Code exited
- `end`: claudio ends, with its exit code, a signal like SIGHUP, or an error
- `panic`: a thread of claudio's panicked

Each record is a line of JSON that starts with its `time`, its `run` and its `event`.
The `run` is a random id that tells apart the runs that write to one file.
`jq` reads the log:

```sh
# The lines Claude Code wrote, as it wrote them
jq -c 'select(.event == "from_claude") | .body' /tmp/claudio.log
```

Each record reaches the file at once, so it is there even when claudio hangs.
When a record cannot be written, like on a full disk, the log stops, the conversation says so once, and the session goes on.

The log holds the whole conversation and every key you typed.
Only you can read a log file that claudio creates, and you should read a log before you share it.
