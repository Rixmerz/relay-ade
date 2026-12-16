# relay

A desktop ADE (Agentic Development Environment) written entirely in Rust, UI
included, built around **goal stacking**: you queue goals for a Claude Code
session and relay feeds them one at a time with `/goal`, moving each card through
a Queue / Doing / Done board.

## Why

When several requests are stacked inside Claude Code, some stay pending or get
forgotten. relay keeps the queue outside Claude, knows which terminal each goal
belongs to, sends the next goal only when the previous one is met, and sends
`/goal clear` after the last one so the session never waits forever.

## Features

- **Projects > paths > sessions**, saved in SQLite (`$XDG_DATA_HOME/relay/relay.db`).
  Projects can be reordered. Nothing launches at startup: a session starts when
  you click it (`claude --resume <id>` when it has history).
- **Real terminals** (alacritty_terminal + egui), Claude sessions or plain shells.
- **Goal board** per session:
  - Enter stacks a goal; *Run queue* sends queued goals one after another.
  - Reorder queued cards, delete with a two-click confirmation, or *Send now*.
  - Done cards show Claude's closing message and the `/goal` evaluator's reason.
- **Send now** (Ctrl+Enter) for complements: if a Bash tool is running it is sent
  to the background first (Ctrl+B), then the turn is interrupted (Esc) and the
  message is typed. The current goal keeps running.

## How completion is detected

No second agent and no hooks are needed. relay launches Claude with a known
`--session-id` and tails its transcript
(`~/.claude/projects/*/<id>.jsonl`):

- `goal_status` attachment with `met: true` and a matching condition: the goal is done.
- `stop_hook_summary`: the turn ended, the next goal may be sent.
- `[Request interrupted by user]`: the agent is idle again.

The `Stop` hook is not enough on its own: it fires per turn, and the `/goal`
evaluator writes its verdict about two seconds after it.

Only goals that relay sent move cards; a `/goal` typed by hand in the terminal is
left alone. After a restart, *Run queue* is off and a goal that was running goes
back to the head of the queue.

## Plugin

`plugin/stacking` is a Claude Code plugin with the `goal-stacking` skill, which
tells Claude how to close a goal so its card gets a useful summary.

## Build

```sh
cargo run --release -p relay
cargo test
```

Linux (Wayland or X11). Uses `fc-match` when present to add symbol fonts.

## Design

The visual language (warm workbench, one amber accent, goals as a pile of
index cards) is documented in [DESIGN.md](DESIGN.md); tokens live in
`app/src/theme.rs`. Fonts are bundled Noto (SIL OFL 1.1, `app/assets/fonts`).

## Layout

- `crates/relay-core`: transcript parser and goal queue engine (pure, tested).
- `crates/relay-store`: SQLite persistence.
- `app`: the egui app (terminal widget, sidebar, board).
