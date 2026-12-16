# Relay

A desktop ADE (Agentic Development Environment) written entirely in Rust, UI
included, built around **goal stacking**: you queue goals for a Claude Code
session and Relay hands them over one leg at a time with `/goal`, like runners
passing a baton.

## Why

When several requests are stacked inside Claude Code, some stay pending or get
forgotten. Relay keeps the queue outside Claude, knows which terminal each goal
belongs to, sends the next goal only when the previous one is met, and sends
`/goal clear` after the last one so the session never waits forever.

## Features

- **Projects > folders > sessions**, saved in SQLite
  (`$XDG_DATA_HOME/relay/relay.db`). "New project" asks for a folder and a
  name and creates a first Claude session. Nothing launches at startup unless
  "Reopen sessions on start" is on: a session starts when you click it.
- **Stack from Claude's own prompt.** A bundled `UserPromptSubmit` hook moves
  anything typed while Claude is busy, or any line starting with `>>`, into
  Relay's queue. Slash commands always pass. Stacking turns *Auto-pass* on.
  A pasted list (`- item`, `1. item`) stacks one leg per item; prose stays
  one leg.
- **The relay track** per session: numbered legs, running → next → queued →
  finished. Drag to reorder, double-click to edit, *Pass now* to run a leg at
  once, *Run again* on a finished one, two-step delete. Finished legs show how
  long they took, the tokens they spent, the files they changed and Claude's
  closing message. Deleting shows an *Undo* toast.
- **What is happening now.** The running leg shows the tool Claude uses and
  its file, the `/goal` evaluator's latest "not yet" reason, its tokens and
  the context size. *Stop* puts it back in the queue.
- **Needs you.** A Notification hook marks a session with a "!" badge (and a
  desktop notification) when Claude asks for permission or a decision.
  Sidebar rows, tabs and the rail show each session's state and
  finished/total legs.
- **Review stops** halt auto-pass at a chosen point. A per-session **leg
  time limit** stops a leg that runs too long. A **usage limit** holds the
  queue and resumes it at the reset time Claude names (or after 30 min).
- **Command palette** (Ctrl+Shift+P): go to any session, add legs, queue a
  saved template, add a review stop, split the view, switch theme, and
  search every leg ever run.
- **All sessions** (Ctrl+Shift+O): one card per session, the ones that need
  you first.
- **Milestones** (Ctrl+Shift+M): a project's legs grouped into steps on a
  track. Relay reads the folder (Cargo.toml, package.json, a Shopify theme,
  pyproject.toml, go.mod, deno.json, .docx) and offers the usual path for that
  kind of project, plus the good-practices rule files that apply. Put a leg in
  a milestone from its card menu, or type it under the milestone.
- **Gates that never hold the queue**: once every leg of a milestone is done,
  Relay runs its check in the background through hook-n-hooks: `hk run` with
  the project's usual command (`cargo test --workspace`, `npm test`,
  `pytest -q`, `go test ./...`, `deno test -A`), or `hk verify` when there is
  none; each milestone can name its own. The queue keeps going meanwhile. A
  failure adds one fix leg at the end of the queue with the failing output;
  after 2 fixes it stops adding them and marks the milestone "Needs you". A
  check that cannot run (missing tool, 10 min timeout) marks it "Not checked".
- **Split view**: a second terminal beside the first ("Open beside").
- **Per-session settings**: model, permission mode and extra `claude` flags.
- **Worktrees**: "New session in a worktree" checks out a new branch in a
  sibling folder, so parallel sessions never edit the same files.
- Legs move between sessions ("Move to session"); finished legs copy as
  Markdown; files dropped on the window type their paths into the terminal.
- **Pass now** interrupts politely: a running Bash tool is sent to the
  background (Ctrl+B), the turn is interrupted (Esc), then the leg is sent.
- **A real terminal** (alacritty_terminal in egui): Nerd Font icons for prompt
  themes such as Oh My Posh, powerline separators drawn as exact shapes, bold,
  italic, underline and strikeout, a palette tuned to the theme, mouse
  selection and copy, Ctrl+click links and `file:line` paths, find in
  scrollback.
- **Desktop notifications** when a leg finishes while Relay is in the
  background.

## Keys

| Keys | Action |
|---|---|
| Ctrl+1 … Ctrl+9 | Switch between running sessions |
| Ctrl+Shift+P | Command palette |
| Ctrl+Shift+O | All sessions overview |
| Ctrl+Shift+M | Milestones of the current project |
| Ctrl+Shift+Enter | Pass the next leg now |
| Ctrl+Shift+B / Ctrl+Shift+G | Fold the sidebar / the relay panel |
| Ctrl+= / Ctrl+- / Ctrl+0 | Terminal zoom (remembered per session) |
| Ctrl+Shift+F | Find in the terminal's scrollback |
| Ctrl+click | Open the link or path under the pointer |
| Ctrl+C | Copy the selection; without one, interrupt the program |

## How completion is detected

No second agent is needed. Relay launches Claude with a known `--session-id`
and tails its transcript (`~/.claude/projects/*/<id>.jsonl`):

- `goal_status` attachment with `met: true` and a matching condition: the leg is done.
- `stop_hook_summary`: the turn ended, the next leg may be sent.
- `[Request interrupted by user]`: the agent is idle again.

The `Stop` hook is not enough on its own: it fires per turn, and the `/goal`
evaluator writes its verdict about two seconds after it.

A `/goal` typed by hand while Claude is busy is applied by Claude at once and
replaces the running goal; the hook never sees it. To queue, type the text
without `/goal`.

## Install

Arch Linux, from a checkout:

```sh
cd packaging && makepkg -si
```

Elsewhere, build it and copy `packaging/relay.desktop` and
`packaging/relay.svg` to your applications and icons folders:

```sh
cargo build --release -p relay   # target/release/relay
```

Pushing a `v*` tag runs `.github/workflows/release.yml`, which tests, builds
and attaches a Linux tarball to a GitHub release.

Optional: a Nerd Font (for prompt icons), `libnotify` (notifications) and
`xdg-utils` (links).

## Develop

```sh
cargo run -p relay
cargo test
cargo test -- --ignored   # renders screenshots to target/, real-Claude tests
```

Linux (Wayland or X11). `fc-match` finds symbol and Nerd Fonts when present.

## Design

The visual language (a relay track at night: graphite, one vermilion baton) is
documented in [DESIGN.md](DESIGN.md); tokens live in `app/src/theme.rs`. Fonts
are bundled Noto (SIL OFL 1.1, `app/assets/fonts`).

## Layout

- `crates/relay-core`: transcript parser and leg queue engine (pure, tested).
- `crates/relay-store`: SQLite persistence.
- `app`: the egui app (terminal widget, sidebar, relay track, hook).
- `plugin/stacking`: the Claude Code plugin bundled into the binary.
- `packaging`: desktop entry, icon and PKGBUILD.
