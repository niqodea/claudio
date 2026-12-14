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
