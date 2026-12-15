# Design

<!--
Written as explanation, one of the four kinds of documentation in Diátaxis
Ref: https://diataxis.fr/explanation/, "explain why things are so - design decisions, historical reasons, technical constraints"
-->

This document explains why claudio works as it does, for anyone who wonders why claudio lacks a feature, or who wants to change claudio.
It holds only the decisions that shape all of claudio.
A decision about one part of the code is in a comment on that code, and how to use claudio is in [the user guide](guide.md).

## What claudio takes on

claudio takes on only what Claude Code offers in `claude -p`, as a command the session lists or as a control request.
Of that, claudio adds a feature only once its absence gets in the way of real use, never because Claude Code offers it.
What Claude Code does only in its own interface, like `/theme` or vim mode, stays there, and `claudio claude run --resume <id>` opens the same session in it.
claudio also takes on what the conversation would otherwise hide, like a compaction of the context.
claudio prefers one general mechanism to a special case: `:` sends any command to Claude Code as written, and the answer shows as any reply does.
When Claude Code refuses a command in `claude -p`, like `/rewind`, but offers a control request that does the same job, claudio sends that control request when the user types the command's name.

- Ref: <https://github.com/agentclientprotocol/claude-agent-acp>, the adapter that runs Claude Code in Zed, which offers the commands Claude Code lists save those that `terminal_slash_commands` names as bound to Claude Code's own terminal (`src/claude-code-commands.ts`), and switches the permission mode with a control request (`src/session-mode.ts`)

A shell command the user runs with `:!` is the exception: `claude -p` runs one into the conversation only in Anthropic's cloud sessions, so claudio runs it itself, and hands Claude Code the messages its own `!` writes, as Claude Code Desktop hands it its bash mode.

- Ref: <https://unpkg.com/@anthropic-ai/claude-agent-sdk@0.3.326/sdk.d.ts>, where `shouldQuery: false` appends a message "without triggering an assistant turn", and `resumeSessionAt` names "`shouldQuery: false` transcript appends (e.g. CCD bash mode)"

So claudio leaves these out on purpose:

- a view of its own for one command, where Claude Code's reply reads well enough

## What Claude Code reports

claudio shows what Claude Code reports, once Claude Code reports it, rather than what claudio expects from what it sent.
A message or a command shows once Claude Code takes it up, a turn ends as stopped when Claude Code says an abort ended it, and the context holds the tokens Claude Code last told.
What claudio sent tells nothing of what Claude Code did with it: a message can wait in a queue, a command runs only once the turn ends, and an interrupt finds no turn to stop when the turn ended first.
claudio shows an act of its own only where Claude Code reports nothing of it, like allowing a call, and keeps a model of its own only for what Claude Code does not report, like the age of the cache.
So a refusal shows as the result Claude Code gives the refused call, rather than as a line of claudio's that hides that result.
`src/contract.rs` checks each report claudio relies on against the real Claude Code.
claudio reads a report's structure only where a line needs it, like the answers in the result of Claude's questions, and shows any other report by its text, so a change to a part claudio does not read changes nothing on screen.

- Ref: <https://github.com/kubernetes/community/blob/master/contributors/devel/sig-architecture/api-conventions.md>, where "fields in `status` should be the most recent observations of actual state", and the system is "level-based rather than edge-based", which "enables robust behavior in the presence of missed intermediate state changes"
- Ref: <https://builder.aws.com/content/3F08f7GPFiZMCgXD8gny6OjxR0Z/challenges-with-distributed-systems>, where a client "doesn’t always know if the request succeeded"
- Ref: `tool_use_result` of `SDKUserMessage` in the Agent SDK's `sdk.d.ts`, the tool's output as a structure, which says to "render from it instead of parsing the tool_result text"
- Ref: <https://martinfowler.com/bliki/TolerantReader.html>, "only take the elements you need, ignore anything you don't", so as "to allow the provider to make any change that ought not to break your code"
- Ref: <https://react.dev/reference/react/useOptimistic>, the accepted exception, a prediction shown for speed, which holds only while it waits: "Optimistic state only renders while an Action is in progress"

## Claude works, or waits for you

The user sees Claude work, or wait for them, so claudio tells everything in those terms, and never in Claude Code's turns.
A turn is one run of Claude's agent loop, from a message until Claude calls no more tools, and it is the unit Claude Code works in: a command like `/model` runs between turns, and an interrupt stops one.
But a turn takes in what the user sends while it runs, since Claude reads a message beside the next call's result, so one turn can hold many of the user's messages, and where it ends tells the user nothing they can see.
So no line, key or rule of claudio's names a turn: Ctrl+C stops Claude, and a command waits until Claude is idle.
A rule of claudio's own, like the order in which what the user sends reaches Claude, rests on what the user sends and sees, never on where a turn ends.
The code still says turn wherever it follows Claude Code, whose word it is.

- Ref: <https://code.claude.com/docs/en/interactive-mode>, "When Claude Code sends what you queued", where a message joins the turn that runs, and a command waits for it to end

## What you send

Everything the user sends, a message, a command of Claude Code's or a shell command, waits in one line, in the order sent, and goes to the one that handles it once it reaches the front.
A message and a command go to Claude Code, and a shell command to the user's shell.
What comes after an item waits until the item is done, which is when it took effect: a message once Claude read it, a command once it ran, and a shell command once it ended.
Messages that wait next to each other go as one.
The user can pop the newest item until its handler starts on it, and a stop holds the whole line until the user lets it go on.
`src/queue.rs` keeps the line, and each rule below gives its reason.

**The order is the order sent, across kinds.**
Claude Code reads a message beside the next call's result, but runs a command only once Claude is idle, so a message sent after `/model` would reach Claude before the model changes.
And Claude should read the output of a shell command before the message that asks about it.
So every item holds what comes after it until it took effect.
An item that only reached Claude Code is not done: a shell command that went on once the messages before it were sent started before Claude read them, and showed before them in the conversation.

- Ref: <https://code.claude.com/docs/en/interactive-mode>, "When Claude Code sends what you queued": messages join Claude's work "within the same turn", while commands and shell commands wait for it to end
- Ref: <https://github.com/anthropics/claude-code/issues/87037>, where that difference made queued input run out of the order typed
- Ref: <https://github.com/anthropics/claude-code/issues/105689>, a request to queue commands and messages "that runs in order", which Claude Code's queue answers

**Nothing waits for Claude, only for what the user sent before.**
A shell command with nothing before it starts at once, while Claude works too, and one after a message waits only until Claude reads the message, at its next pause.
Claude Code's `!` waits for Claude to be idle, which users ask to change.

- Ref: <https://github.com/anthropics/claude-code/issues/34995>, for `!` "even while Claude is actively processing"
- Ref: <https://github.com/anthropics/claude-code/issues/64105>, where the only ways to run a quick command during Claude's work are to cancel it or to switch to another pane

**Messages that wait together go as one.**
Messages that wait in the line next to each other, as after a stop, go as one message, joined by line breaks, so Claude reads them together and replies once.
Handed on one by one, the first would reach a Claude that is idle alone, and the rest would get a reply of their own after it.
A message the user sends while the one before it waits in Claude Code goes on at once, and Claude Code joins the two itself as it takes them up.
This follows Claude Code, which also delivers the messages queued during Claude's work as one.
Codex delivers each queued message as a turn of its own instead, and users of Claude Code ask for that, to queue independent tasks and step away, which claudio does not offer: such tasks go one at a time, each after Claude replied to the one before.

- Ref: <https://github.com/anthropics/claude-code/issues/73661>, which says Claude Code delivers queued messages "at once as a single combined user message", and asks for "one message = one turn" as Codex does
- Ref: `queued_turn_count` in `sdk.d.ts`, where "Queued sends may coalesce into fewer turns"
- Ref: <https://www.cuestash.com/guides/steer-vs-queue-ai-coding-agents>, which compares how coding agents queue and steer

**A shell command reaches Claude with its output.**
claudio runs the command itself, as `src/shell.rs` tells, and hands Claude Code the command and its output once it ended, in the messages Claude Code's own `!` writes then.
Claude reads a command it gets without its output as a request, and runs it itself.
How claudio hands them over is in "What claudio takes on".

**A stop holds the line.**
Ctrl+C is what the user presses when something went wrong, so it never lets what they queued run, not even sooner than it would have.
It holds the whole line instead: what Claude Code has not taken up comes back into the line, in order, and nothing goes, while what the user sends meanwhile joins the back.
Nothing goes to the box either, which holds one message and could not keep a command in its place.
Enter on an empty box lets the line go on, on its second press, since a second Enter right after sending would otherwise let it go by accident.

- Ref: Claude Code, whose Esc stops Claude and then sends the next queued message at once, as seen in its terminal
- Ref: <https://forge.lthn.ai/core/core-agent-ide/commit/f2603a4e505ba3f0c682ee44d2d6c99daf3a1c5c>, Codex's Esc, which takes queued messages back into the composer, as Codex queues no shell command
- Ref: <https://docs.warp.dev/agents/local-agents/interacting-with-agents/prompt-queueing/>, Warp, which never queues a shell command

**A pop puts the newest item back where the user wrote it.**
Ctrl+Q pops the newest item, a message into the box and a command onto the command line, as long as its handler has not started on it: Claude Code drops an item it holds, of any kind, until it takes it up.
A shell command starts as it reaches the front, so only one that waits behind another can be popped, and one that runs is stopped, or moved to the background with Ctrl+Z.

**A shell command that runs holds the line until it ends, or until the user moves it to the background.**
Claude's own calls move to the background by themselves when the user sends a message, since a message steers Claude's work rather than asking about the call's output.
A shell command the user ran keeps its place instead, since a message sent after it is usually about its output, like `fix what fails` after `!npm test`.
So the label row shows the key that moves it, Ctrl+Z, for as long as it runs, as a shell shows a job in the foreground, while Claude's calls show none.

- Ref: <https://www.gnu.org/software/bash/manual/html_node/Job-Control-Basics.html>, where Ctrl+Z takes the foreground job out of the way, and `bg` lets it go on in the background

- Ref: `SDKControlCancelAsyncMessageRequest` in `sdk.d.ts`, which "drops a pending async user message from the command queue by uuid"
- Ref: <https://ampcode.com/docs/cli/keybindings>, Amp, which edits a queued message with the arrows

**A shell command sent with `:&` starts in the background at once, and is the one item that starts without waiting for the items sent before it.**
It is for what is known to run long, like a dev server, which would otherwise hold the line until the user moves it with Ctrl+Z.
It is a prefix rather than a trailing `&`, since a trailing `&` cannot be told from `2>&1` or `&&` without parsing the command.
When it ends, Claude gets the command with its output right away, not behind what waits in the line, as Claude Code hands Claude a `!` command moved to the background once it ends.

- Ref: <https://www.gnu.org/software/bash/manual/html_node/Lists.html>, where a command ended by `&` runs asynchronously, and the shell does not wait for it
- Ref: <https://www.gnu.org/software/emacs/manual/html_node/emacs/Single-Shell.html>, Emacs, which runs a command asynchronously with `M-&` beside `M-!`

## The scrollback

The conversation is meant to be read again later, in the scrollback, by search or as a copy.
The test for every line is whether it would matter to someone reading the scrollback then.

Three parts of the code apply this test, each in its own comment:

- `render.rs`: claudio only appends whole lines, and the terminal wraps them to its width.
- `cut.rs`: only a noisy line is cut, and Ctrl+O shows it whole.
- `wording.rs`: every line is as wide as its text, whatever the terminal's width.

Each line claudio writes in its own words also makes sense without the lines around it, so a line found by a search still reads whole.
For example, the command that resumes a session is on the line that ends it.
Only a mark's row, like `››`, and the text a notice quotes depend on the lines around them.

A redraw never loses a line of the conversation, in any terminal.
Where claudio cannot know where a resize moved its rows, it leaves a copy of its live rows rather than risk the conversation: of the label row, the box, or the start of the line Claude is still writing, as `climb.rs` explains.

The label row and the input box are below the conversation and are drawn again on every key, so they may use the terminal's width.
The state of the input box, like vi's mode, may even show only through the cursor's shape, since only the person typing needs it.

## What the user writes

Only the user's keys change what the user writes and how: the box, the command line, the pick of a question, and a vi command they started.
What Claude Code reports shows above the box and on the label row and never changes what the user writes, however often it wakes claudio, since a change the user did not make lands under the keys they type next.
The one change claudio makes there itself is to put back what a key of the user's took, like a message that Ctrl+Q popped, and it does so before it reads the next key.
A pop of what Claude Code holds waits for Claude Code to drop it, and the keys typed meanwhile wait too, then act in order once it is back, where they would have acted had it come back at the key.
Ctrl+C stops that wait, and what Claude Code then drops shows in the conversation, never in the box.
The one thing of Claude Code's that shows in the box is its suggestion, past the text, whose change leaves the text, the cursor, the mode and a vi command as they were.

The compiler holds this, in `src/typed.rs`: what the user writes can be read anywhere, but only code that acts on what the terminal sent holds the proof that lets it change it, and the code that acts on what Claude Code reports has none.
A reading's resets, like closing the command line, take the proof that a key ended the reading before, so they run once per key and never on a report.

- Ref: <https://google.github.io/comprehensive-rust/idiomatic/leveraging-the-type-system/token-types.html>, a token with a private field that proves the code holding it may act
- Ref: <https://w3.pppl.gov/info/readline/Redisplay.html>, readline, whose output from elsewhere goes above the line and redraws it, never into the line's buffer
- Ref: <https://en.wikipedia.org/wiki/Focus_stealing>, where a program that takes the keyboard while the user types sends their keys somewhere they did not mean

## Notices

A notice on the label row stays until the user's next key, or until the state it tells of ends, never for a set time.
A notice that goes after a set time can go before the user reads it, so the user misses what happened, and the user must not miss what claudio tells, like a key that did nothing.
A notice that waits for the user also leaves the label row as it was once the user acts.

- Ref: <https://www.nngroup.com/articles/indicators-validations-notifications/>, where a user missed an error that faded after 5 seconds, so a notice that goes by itself suits only what the user can miss
- Ref: <https://www.w3.org/WAI/WCAG22/Understanding/timing-adjustable.html>, WCAG 2.2.1, on time limits the user cannot turn off, adjust or extend
- Ref: <https://ux.redhat.com/patterns/alert/accessibility/>, which prefers a notice that stays until dismissed, and keeps critical information out of a notice that goes after a set time
- Ref: <https://design.sis.gov.uk/components/toast/accessibility>, which never lets a notice with an action go after a set time

## Places that keys name

Where a key names a place, like `q w e r` name the requests that wait, each place keeps what it holds for as long as the user is on that screen.
A request the user answers, refuses or discards stays in its place, marked, and the view moves on to the next one that needs the user, so the next key lands where the user expects.
The settled requests go once the user leaves the view, and the places fill again when it opens.
Browsers keep tabs in place the same way while the user closes one after another, and lay them out again once the pointer leaves the tab strip.

- Ref: <https://wiki.mozilla.org/Firefox/Features/Close_tabs_without_resize>, Firefox's feature for closing many tabs without moving the mouse pointer
