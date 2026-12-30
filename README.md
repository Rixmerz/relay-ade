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

## The method: goal stacking with gates

Relay is the visible part of a method for working with a coding agent without
babysitting it. It rests on six rules.

1. **Stack, don't interrupt.** A new idea while the agent works goes to the
   queue, not into the running turn. Type it in Claude's prompt (it stacks on
   its own while Claude is busy) or start the line with `>>`.
2. **One leg, one verifiable goal.** Each leg is sent as `/goal <condition>`,
   so Claude's own evaluator decides when it is met. Write legs as outcomes
   you could check ("the login redirect returns to the page you came from"),
   not as activities ("work on login"). A leg that finds something out ends
   with a report whatever the result, and names its budget: "the benchmark ran
   3 times and the report says which won". A short leg is fine: Relay adds a
   fixed clause to what it sends, so the evaluator marks the leg met only
   when Claude's closing message names the checks it ran and their results.
   The card keeps your text as typed.
3. **Milestones follow the kind of project.** Legs are grouped into the usual
   path for the folder: Spec → Core → Tests → Release for Rust, Sections →
   Responsive → Performance → Publish for a Shopify theme, Outline → Draft →
   Review → Export for a document, and so on. The path is a starting point;
   rename, add or delete steps.
4. **Gates check, they never block.** When a milestone's legs are all done,
   its check runs in the background while the queue keeps moving. A failure
   adds one fix leg at the end; after two it stops and asks you. A check that
   cannot run, or that tested nothing, is reported as "Not checked": it never
   counts as passed.
5. **"Done" is defined outside the agent.** The agent does not grade its own
   work: the project's tests and the rule files do.
6. **The human decides at chosen points.** Review stops halt the queue where
   you want to look; "Needs you" marks a session waiting on a permission or a
   decision. Everything else runs on its own.

### The triad

The method works best with three pieces, each usable on its own:

| Piece | Role |
|---|---|
| **Relay** (this repository) | Organises: projects, sessions, the queue of legs, milestones, gates. |
| [**hook-n-hooks**](https://github.com/Rixmerz/hook-n-hooks) (`hk`) | Verifies: it runs Relay's gates (`hk verdict`) and says whether anything was tested; inside each turn its Stop hook already runs the tests of the changed files, and a leg that ends on red stops the queue. Its request ledger records each prompt; when a leg's `/goal` is met, Relay closes the request that stacked it. |
| [**good-practices-rules**](https://github.com/Rixmerz/good-practices-rules) | Defines how the code is written: rule files Claude loads by file type, from named linters. Relay shows which ones are installed, and the organization standards block above the project, if any; fix legs point to them. |

Without `hk`, gates run the command directly and trust its exit code: a run
without tests then counts as a pass, and the milestones view says so. Relay
finds the `hk` of the plugin by the path it leaves in its data folder
(`bin-path`), or one on `PATH`, or `HK_BIN`. It never changes either project's
files, except to mark in `hk`'s ledger the requests it holds or finished.

**Requests that stacked a leg.** `hk` records every prompt you submit
(slash commands aside) as an open request of that Claude session. A prompt
Relay's hook stacks never reaches Claude, but `hk`'s hook runs on the same
submit and records it. Relay's hook tells `hk` that it holds it (`hk requests
hold`), so `hk` does not remind Claude of work that waits in the queue. The leg
is later sent as `/goal`, which `hk` skips: nothing would close the request. So
when a leg's `/goal` is met, Relay runs `hk requests list --json` in the
session's folder and closes, with `hk requests done <id> --evidence "relay: goal met: <leg>"`,
the open requests of that session whose prompt stacked the leg (the same
text once `>>` and spacing are set aside; a pasted list closes once all its
legs are done). It runs in the background and never holds the queue; a
failure is only logged. Legs sent as a plain prompt (Pass now, questions)
have no evaluator verdict and stay open in `hk`.

**Organization standards.** good-practices-rules can keep requirements that
apply to every repository of an organization in a `CLAUDE.md` *above* the
project folder (so it is never committed), inside a marked block:

```markdown
<!-- good-practices:org-standards name="acme" -->
# Organization standards: acme
- Every service logs as JSON (source: log-lint)
<!-- /good-practices:org-standards -->
```

The milestones view shows the nearest one, looking from the project's parent
up to your home folder: "Organization standards: acme — 1 requirement
(path)". Lines that start with `- ` count as requirements.

### Which effort for a leg

Relay leaves the effort to Claude Code, whose default for Opus 5.6 is medium.
To change it, put `--effort <level>` in the session's extra flags; it applies
the next time the session starts, to all its legs.

- **low**: the leg is a clear outcome and the project has tests that prove it.
- **medium**: the default, for legs whose result you will not check closely.
- **high** or **xhigh**: migrations, permissions, and bugs with easily missed
  cases. Give these legs a session of their own.

In a pilot with Opus 5.6 on two real bugs sent as `/goal`, low and medium
passed the same hidden tests. On the one both finished, low took 634 s against
1,045 s and cost 44% less. That is one run each, with an advisor model helping
both, so take it as a hint: the
[data and its limits](https://github.com/Rixmerz/good-practices-rules/blob/main/docs/opus-5-6.md)
are in good-practices-rules.

### A working session

1. Create a project for the folder and open its first session.
2. Open Milestones (Ctrl+Shift+M) and take the suggested path.
3. Type the legs of the first milestone under it, as checkable outcomes.
4. Turn on *Auto-pass* and go do something else. Stack more legs as they
   occur to you; a review stop marks where you want to look.
5. Come back when a notification says a milestone passed, failed twice, or a
   session needs you.

## Features

- **Projects > folders > sessions**, saved in SQLite
  (`$XDG_DATA_HOME/relay/relay.db`). "New project" asks for a folder and a
  name and creates a first Claude session. Nothing launches at startup;
  a session starts when you click it. "Reopen the last session on start"
  relaunches the one you were in.
- **Stack from Claude's own prompt.** A bundled `UserPromptSubmit` hook moves
  anything typed while Claude is busy, or any line starting with `>>`, into
  Relay's queue. Slash commands always pass. Stacking turns *Auto-pass* on,
  unless the queue stopped for you: failing tests or a review stop.
  A pasted list (`- item`, `1. item`) stacks one leg per item; prose stays
  one leg. It is on in every session Relay opens, with nothing to set up;
  "Stack prompts typed while Claude works" in Settings
  turns it off for all sessions at once, running ones included.
- **The relay track** per session: numbered legs, running → next → queued →
  finished. Drag to reorder, double-click to edit, *Pass now* to run a leg at
  once, *Run again* on a finished one, delete with *Undo*. Finished legs show how
  long they took, the tokens they spent, the files they changed and Claude's
  closing message. Deleting shows an *Undo* toast.
- **What is happening now.** The running leg shows the tool Claude uses and
  its file, the `/goal` evaluator's latest "not yet" reason, its tokens and
  the context size. *Stop* puts it back in the queue.
- **Needs you.** A Notification hook marks a session with a "!" badge (and a
  desktop notification) when Claude asks for permission or a decision.
  Sidebar rows and the rail show each session's state and
  finished/total legs.
- **Compact between legs.** When a leg is met and the next is about to go,
  and the context passed 150,000 tokens, Relay first sends
  `/compact Keep only what the next goal needs: <next leg>`, waits until the
  transcript shows the command finished (or failed), then sends the leg. A
  leg is compacted for once, so a compaction that frees little never loops.
  "Compact between legs" in Settings turns it off.
- **Long legs take stock.** After 2 hours of work on one leg (sleep and usage
  limits do not count), Relay asks Claude, in the turn under way, to stop at a
  safe point and tell you what is done, what is missing and a smaller goal. You
  get a notification, and it asks again every 2 hours. If the evaluator then
  finds the goal not met twice, Relay stops the leg and the queue waits. "Take
  stock of long legs" in Settings turns it off.
- **Your interruption counts.** When you interrupt a leg (Esc) and Claude only
  answers you or asks you something, its `/goal` no longer sends it back to
  work: Relay stops the leg, the queue waits, and the card offers to send it
  again or to mark it done. A correction that Claude acts on does not stop it.
- **Review stops** halt auto-pass at a chosen point. A per-session **leg
  time limit** stops a leg that runs too long. A **usage limit** holds the
  queue and resumes it at the reset time Claude names (or after 30 min).
- **Command palette** (*Search* in the top bar, or Ctrl+Shift+P): go to any session, add legs, queue a
  saved template, add a review stop, split the view, switch theme, show or
  hide the panels, and
  search every leg ever run.
- **All sessions** (Ctrl+Shift+O): one card per session, the ones that need
  you first.
- **Chat** (Ctrl+Shift+J): ask a small Claude about your sessions: what each
  is doing, a summary of the day, what is pending for production. It runs
  only when you write to it. It sees every session's state, legs and recent
  conversation (closed ones too), and can put a question to an open session
  without queueing it; the answer comes back to the chat, which notes whom it
  asked. It never asks a session that shows a dialog or where you are
  writing. Besides your to-do list, it has no other tool: it cannot run commands, edit files or queue
  legs, and it loads none of your hooks, plugins or `CLAUDE.md`. Sonnet at low
  effort by default; pick the model and effort at the top. Clicking a
  link offers to copy or open it (Ctrl+click opens it), and each answer, and
  each text meant for a session, has a Copy button. A question costs the
  asked session one turn over its whole context, so the chat reads first
  and asks last.
- **To do**: while the chat is open, the panel on the right is your own list
  of things to remember, across sessions. Write in it, or tell the chat to
  ("remind me to approve the pipeline tomorrow"): an item can have a day and a
  session, which opens with a click. Click its text to change or delete it.
  *History* lists what you finished, by
  day; unticking one puts it back. It sends no notifications and queues
  nothing.
- **Milestones** (Ctrl+Shift+M): a project's legs grouped into steps on a
  track. Relay reads the folder (Cargo.toml, package.json, a Shopify theme,
  pyproject.toml, go.mod, deno.json, pom.xml or build.gradle, .sln or .csproj,
  composer.json, Gemfile, Package.swift, .docx) and offers the usual path for that
  kind of project, plus the good-practices rule files that apply. Put a leg in
  a milestone from its card menu, or type it under the milestone.
- **Gates that never hold the queue**: once every leg of a milestone is done,
  Relay runs its check in the background through hook-n-hooks: the project's
  usual tests, with its own package manager or runner
  (`cargo test --workspace`, `pnpm run test`, `uv run pytest -q`,
  `./gradlew test`), or what `hk verify` picks, from the commit the milestone's
  first leg started on, when there are none; each milestone can name its own. The
  usual tests cover one language: what the milestone changed in another one of the
  same repository is checked too. The queue
  keeps going meanwhile; a check that fails while another leg changes files
  runs again once the folder is quiet, before any fix is queued. A
  failure adds one fix leg at the end of the queue (the failing output stays
  on the milestone); after 2 fixes it stops adding them and marks the milestone "Needs you". A
  check that cannot run (it does not start, 10 min timeout), or that tests
  nothing (a build only, no tests, a run that found none) marks it
  "Not checked".
- **A leg cut short is never repeated by itself.** If Relay or the session
  closes while Claude works on a leg, opening the session reads what the
  conversation says since: a leg Claude finished is done. Otherwise the queue
  waits, and the card offers to send it again or to mark it done.
- **Earlier conversations**: adding a folder Claude already worked in lists
  its conversations by Claude's title, with how long ago and how many
  prompts each had; the ones you tick become sessions,
  and none launches until you click it ("Earlier conversations…" in the
  folder's ⋯ menu opens the list again).
- **Split view**: a second terminal beside the first ("Open beside").
- **Per-session settings**: model, permission mode and extra `claude` flags,
  such as `--effort low` (see [Which effort for a leg](#which-effort-for-a-leg)).
- Legs move between sessions ("Move to session"); finished legs copy as
  Markdown; files dropped on the window (from a file manager or a browser's
  downloads, on Wayland too) type their paths into the terminal.
- **Pass now** types the leg into the running turn as a plain prompt; the
  running leg keeps going. It leaves the queue once Claude takes it, marked
  "Sent, not checked". While Claude is idle and Auto-pass is off, *Start* sends
  the next leg as its card says, `/goal` included.
- **A finished leg says how it ended.** A green ✔ means the `/goal` evaluator
  marked it met. "Tests fail" means it did, but the project's tests failed when
  the leg ended (needs hook-n-hooks): the queue stops, says so, and offers
  *Send again* and *Go on anyway*. "Not checked" marks a plain prompt.
- **The queue says why it waits**: Auto-pass is off, the session is closed,
  Claude waits for an answer, a review stop, or a usage limit.
- **Each card says how it goes**: "sends as /goal" or "sends as a prompt"
  (questions default to a prompt); switch it in the card's ⋯ menu. A leg
  already waiting in the queue is not queued twice, and a long one shows its
  start with "Show all".
- **The sidebar says what each session is doing**: "needs you",
  "working 2/5", "done 5/5". Projects and sessions with a running terminal
  go to the top, by name; the rest stay below in your own order.
- **Unused sessions fold away.** A closed session nobody used for 3 days
  moves under "Inactive" at the end of the sidebar, a whole project once all
  its sessions did. Opening one brings it back. A session with legs still to
  run never folds on its own, and the filter finds folded ones too. Change the
  time, or turn it off, in Settings. To fold one now, choose "Move to Inactive"
  in its ⋯ menu: its terminal stops, its legs are kept, and it stays there
  until you open it or choose "Move out of Inactive".
- **A real terminal** (alacritty_terminal in egui): Nerd Font icons for prompt
  themes such as Oh My Posh, powerline separators drawn as exact shapes, bold,
  italic, underline and strikeout, a palette tuned to the theme, mouse
  selection and copy, find in scrollback. Links and `file:line` paths
  underline under the pointer; a click offers "Open in browser" or "Open" /
  "Show in file manager" / "Copy", Ctrl+click opens at once.
  Programs that read the mouse get clicks and drags; hold Shift to select
  text there. A middle click pastes the selected text, programs can copy to
  the clipboard (also over ssh) but never read it, and input methods compose
  at the cursor.
- **Desktop notifications** when a leg finishes while Relay is in the
  background, and once when Claude waits on you or the queue reaches a
  review stop. "Notify only when Claude
  needs you" (Settings) silences finished legs.
- **Plans for large goals**: type one under Milestones ("migrate the API to
  Axum"), or `/relay:plan <goal>` in a Claude session, and Claude splits it into milestones, checkable legs and the check
  of each, following the good-practices rules. It arrives as a draft
  (`relay ctl plan`): untick what to leave out, then approve. Nothing queues
  before that, so the agent never signs off on its own definition of done.
  Closing the draft keeps it: *Review plan* in the top bar brings it back, and
  lists them all when several wait (until Relay closes).
  "Use the migration path" starts from Spec of current behavior → Port 1:1 →
  UI parity → Backend parity → Test coverage → Real-world tests → Load tests
  → Local deploy.
- **Night shift** (All sessions, or the palette): open sessions with queued legs run them on
  their own. Back at the window, "Night shift report" lists what finished,
  which milestones still fail after 2 fixes and which sessions wait on you.
  A queue that stopped for failing tests or a review stays stopped.
- **Undo a leg**: when a leg starts in a git folder, Relay notes HEAD and a
  snapshot of uncommitted work. "Undo this leg" in a finished card's ⋯ menu
  resets the folder there and queues the leg again; what the folder held is
  stashed first (`git stash list`), and commits made since stay on a
  `relay/undone-…` branch. It refuses, changing nothing, on another branch or
  when it would overwrite a file git ignores.
- **Hand off**: a finished card's ⋯ → "Hand off to" queues its outcome and
  changed files in another session as a prompt.
- **Same-file warning**: the legs panel warns when another session in the
  folder edited the same files in the last 6 hours; All sessions lists the
  files touched in the last day and by which sessions.
- **Stack templates**: "Save as one stack" in Add legs keeps several legs as
  one template (`run the tests → fix what fails → commit`) that queues them
  in order.
- **Themes** (Settings → Theme, or the palette): EDS dark (the default), light
  and high contrast, Relay dark and light, the four Catppuccin flavors and
  Monokai. "Import a theme…" reads any
  [base16](https://github.com/tinted-theming/schemes) `.yaml` file. Relay
  adjusts a color only when it is too close to its background to read.
- **Phone page** (Settings): each queue with a Pass now button. It listens
  on 127.0.0.1 only (port 8765, or the next free one) and needs its secret
  link ("Copy the phone link"); reach it through a tunnel such as Tailscale
  or SSH. Turning it off stops it at once.
- **Updates** (Settings): Relay checks GitHub for a newer release once a
  day (or on "Check for updates") and shows "Update to vX" in the top bar,
  only once that release's file for this computer is fully uploaded (a
  release still being built is not offered). The download must match the
  size and SHA-256 GitHub lists for it, then mount or extract, before
  anything installed is touched. On Linux it swaps its own binary in place;
  on macOS it swaps Relay.app for the dmg's (or, when it cannot write there,
  opens the dmg). It never restarts itself: the new version runs the next
  time you start Relay.
- Claude sessions run Claude Code's classic renderer, even over a saved
  `/tui fullscreen`, so the conversation stays in the terminal's scrollback
  (scroll bar, search, links). Setting `CLAUDE_CODE_NO_FLICKER` before
  starting Relay keeps your own choice; in fullscreen the mouse wheel goes
  to Claude Code, which scrolls on its own.
- The sidebar gets a filter once it holds six sessions (Ctrl+Shift+K shows
  and focuses it at any size); finished legs past
  the latest three fold under "N earlier".

## Keys

| Keys | Action |
|---|---|
| Ctrl+1 … Ctrl+9 | Switch between running sessions |
| Ctrl+Shift+P | Command palette |
| Ctrl+Shift+K | Filter projects and sessions in the sidebar |
| Ctrl+Shift+O | All sessions overview |
| Ctrl+Shift+M | Milestones of the current project |
| Ctrl+Shift+J | Chat about your sessions |
| Ctrl+Shift+Enter | Pass the next leg now |
| Ctrl+Shift+B / Ctrl+Shift+G | Fold the sidebar / the queue |
| Ctrl+= / Ctrl+- / Ctrl+0 | Terminal zoom (remembered per session) |
| Ctrl+Shift+F | Find in the terminal's scrollback |
| Click / Ctrl+click | On a link or path: choose what to do / open it |
| Ctrl+C | Copy the selection; without one, interrupt the program |

## How completion is detected

No second agent is needed. Relay launches Claude with a known `--session-id`
and tails its transcript (`~/.claude/projects/*/<id>.jsonl`, or under `CLAUDE_CONFIG_DIR`):

- `goal_status` attachment with `met: true` and a matching condition: the leg is done.
- `stop_hook_summary`: the turn ended, the next leg may be sent.
- `[Request interrupted by user]`: the agent is idle again.
- `compact_boundary`, then the `/compact` command's output: a compaction
  Relay sent between legs is over, and the next leg may be sent. Nothing is
  typed while it runs, since keys typed during a compaction are lost.

The `Stop` hook is not enough on its own: it fires per turn, and the `/goal`
evaluator writes its verdict about two seconds after it.

A `/goal` typed by hand is applied by Claude at once and replaces the
running goal; the hook never sees it. Relay reads it from the transcript and
shows it as the running leg (the leg it replaced goes back to the head of the
queue), so the board always says what Claude works on. To queue instead, type
the text without `/goal`.

## Install

macOS (Apple Silicon): download `relay-<version>-arm64-macos.dmg` from the
releases and drag Relay to Applications. The app is signed ad hoc, not
notarized by Apple, so the first launch is blocked: right click Relay in
Applications → Open → Open. If macOS says it is damaged, run
`xattr -dr com.apple.quarantine /Applications/Relay.app` once. Relay takes
`PATH` from your login shell, so `claude` and `hk` installed with Homebrew or
in `~/.local/bin` are found.

Arch Linux, from a checkout:

```sh
cd packaging && makepkg -si
```

Elsewhere, build it and copy `packaging/relay.desktop` and
`packaging/relay-ade.svg` to your applications and icons folders:

```sh
cargo build --release -p relay   # target/release/relay
```

A new version in `Cargo.toml` is tagged when it reaches `main`, which runs
`.github/workflows/release.yml`: it tests, builds and attaches a Linux tarball
and a macOS disk image to a GitHub release. Running that workflow by hand on a
branch builds both as artifacts without publishing.

Optional on Linux: a Nerd Font (for prompt icons), `libnotify`
(notifications) and `xdg-utils` (links).

## Develop

Building needs Rust 1.95 or newer, which the locked dependencies ask for.

```sh
cargo run -p relay
cargo test
cargo test -- --ignored   # renders screenshots to target/, real-Claude tests
```

After a Claude Code update, check that Relay still reads its transcripts:
`RELAY_CANARY=<a new transcript.jsonl> cargo test -p relay-core --test replay
canary -- --ignored`. Take the transcript of an interactive session: `claude -p`
does not record the end of a turn.

Then run the stacking tests against a real Claude, in a folder you already
trust in Claude Code (they spend a few short turns):

```sh
cargo build -p relay
RELAY_BIN="$PWD/target/debug/relay" RELAY_E2E_DIR=<a trusted folder> \
  cargo test -p relay typing_ -- --ignored --test-threads=1
```

Linux (Wayland or X11) and macOS on Apple Silicon. `fc-match` finds symbol and
Nerd Fonts on Linux; macOS uses its own symbol fonts.

### Driving a running Relay: `relay ctl`

Relay listens on a local socket (`$XDG_RUNTIME_DIR/relay/control.sock`, owner
only) so an agent or a script can test it the way a person uses it: read the
state, add and pass legs, type into a terminal, read its screen, and follow a
trace of every event in and action out. Requests run the same code a click
does.

```sh
relay ctl help
relay ctl state
relay ctl add session=1 text="Fix the footer links"
relay ctl card session=1 action=pass id=3
relay ctl screen session=1
relay ctl log after=0
```

A Relay you work in accepts prompts from `ctl`, not keystrokes: control
characters, arrows and text starting with `!` are refused, since they could
change Claude's permission mode or run a shell command without its permission
check. An instance with its own `RELAY_DATA_DIR` accepts them.

Test against an instance of your own, never your real sessions:

```sh
export RELAY_DATA_DIR=/tmp/relay-test/data RELAY_RUNTIME_DIR=/tmp/relay-test/run RELAY_QUIET=1
relay &
relay ctl --socket /tmp/relay-test/run/control.sock add_project name=t dir=/tmp/relay-test/proj
```

A change to how Relay types into a terminal (sending legs, Pass now, clearing
the input box, the hook) must be checked live this way against a real Claude:
unit tests cannot see Claude's input box, its dialogs or its transcript timing.

## Design

The visual language (a relay track at night, one baton as the accent) is
documented in [DESIGN.md](DESIGN.md). Shared tokens come from EDS as
`app/src/eds.rs`; Relay's roles live in `app/src/theme.rs`. Fonts are bundled:
Inter, JetBrains Mono and Noto (SIL OFL 1.1, `app/assets/fonts`).

## Layout

- `crates/relay-core`: transcript parser and leg queue engine (pure, tested).
- `crates/relay-store`: SQLite persistence.
- `app`: the egui app (terminal widget, sidebar, relay track, hook).
- `plugin/relay`: the Claude Code plugin bundled into the binary.
- `packaging`: desktop entry, icon and PKGBUILD.

## License

Relay is released under the [MIT License](LICENSE), and so is the method
described above: use it, adapt it, build on it.

The binary bundles third-party code under its own permissive licenses:
Rust crates under MIT, Apache-2.0, BSD, Zlib, Unicode, BSL-1.0 and MPL-2.0
(`cargo metadata` lists each), and the Inter, JetBrains Mono and Noto fonts
under the SIL Open Font License 1.1 (`app/assets/fonts`).
