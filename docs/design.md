# Design

<!--
Written as explanation, one of the four kinds of documentation in Diátaxis
Ref: https://diataxis.fr/explanation/, "explain why things are so - design decisions, historical reasons, technical constraints"
-->

This document explains why claudio works as it does, for anyone who wonders why claudio lacks a feature, or who wants to change claudio.
It holds only the decisions that shape all of claudio.
A decision about one part of the code is in a comment on that code, and how to use claudio is in [the user guide](guide.md).

## What claudio takes on

claudio takes on something only when, without it, the user would switch to the interactive Claude Code.
claudio also takes on what the conversation would otherwise hide, like a compaction of the context.
claudio adds a feature only once its absence gets in the way of real use, never because Claude Code's docs list it.
claudio prefers one general mechanism to a special case for each command: `:` sends any command to Claude Code as written, and the answer shows as any reply does.
claudio need not do everything Claude Code does, since `claudio claude run --resume <id>` opens the same session in the interactive Claude Code.

So claudio leaves these out on purpose:

- a view of its own for one command, where Claude Code's reply reads well enough
- a key or a list for what Claude Code's settings already set, like the permission mode
- completion and checks that need a list of Claude Code's commands, since such a list goes stale with each new version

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

The label row and the input box are below the conversation and are drawn again on every key, so they may use the terminal's width.
The state of the input box, like vi's mode, may even show only through the cursor's shape, since only the person typing needs it.
