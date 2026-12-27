---
name: goal-stacking
description: Use when the session runs inside relay (env RELAY_SESSION_ID is set) or when the user works with a /goal queue. Explains how to finish a goal so relay can move its card to Done with a useful summary.
---

# Goal stacking

relay keeps the user's requests as a queue of goals and sends them one by one as
`/goal <text>`. The next goal arrives only after the `/goal` evaluator marks the
current one met, so:

- Work on the current goal only. Do not start queued work you were not sent.
- When the goal is met, end the turn with a closing message that relay copies to
  the card as its summary:
  - First line: one sentence with the outcome.
  - Then what changed (files, commands), what was checked, and anything left open.
- If the goal cannot be met, say why in the first line. Do not mark it done.
  If only the user can unblock it (a decision, a permission, credentials,
  a device), tell Relay at once instead of looping on the `/goal`:

  ```sh
  "$RELAY_BIN" ctl --json '{"cmd":"blocked","reason":"<what the user must decide>"}'
  ```

  Add `"holds_queue":true` only when the queued legs after it depend on
  this one (they build on its result); otherwise the queue goes on without
  it. Then say what the user must decide and stop working on it. Relay
  clears the `/goal` and sets the leg aside; if you do not call it, Relay
  does the same after a few idle turns.
- A message that arrives mid-goal without `/goal` is a complement from the user:
  fold it into the current goal; it does not replace it.

## Sizing a request

Decide the shape before working. One leg is one `/goal`: a single checkable
outcome that lands as about one commit.

- **Small: just do it.** One outcome, one area of the code, one check proves
  it (a bug fix, a rename, a new flag, a UI tweak). Work it as the current
  goal. Do not plan it and do not split it into legs.
- **Several small, related items: one leg.** Things that touch the same
  files and pass the same check (three copy fixes on one screen) are one goal.
  Splitting them costs a round trip each for no gain.
- **Several small, unrelated items: one leg each, no plan.** Independent
  outcomes in different areas (fix the login bug, bump a dependency, add a
  README section) go to the queue one by one, so each is checked and closed
  on its own:
  `"$RELAY_BIN" ctl --json '{"cmd":"add","text":"<outcome>"}'`.
- **Large: propose a plan.** Any of these makes it large: more than about
  five legs; more than one layer or phase (spec, port, UI, backend, deploy);
  a migration or rewrite; or steps that depend on what an earlier step finds
  out. Use the plan below.

Ambiguous cases:

- **Unsure between small and large:** count the legs you would need. Up to
  five with one check is small enough to work as legs; more is a plan.
- **The later steps depend on a result** (an experiment, a benchmark, a
  spike: "measure whether X helps, then integrate the winner"): it is a plan
  whose first milestone is the measurement, with a leg that writes the
  decision down. Write later milestones as outcomes ("the chosen model runs
  on the board"), not as a guess at the winner, and say the plan is revised
  after the first milestone.
- **The request can be read two ways and the readings lead to different
  work:** ask once in one line before sizing it.
- **A leg needs something only the user can give** (a decision, a
  production permission, credentials, money, a purchase, a physical device,
  real people): the `/goal` evaluator would keep Claude looping on it.
  Write the leg so Claude can meet it alone ("verified end to end locally
  against the deployed code"), and put what needs the user in a leg of its
  own that starts with "User:" and says what they must do. Relay never
  sends a "User:" leg to Claude; the queue runs past it.
- **A complement mid-goal** that adds a new, separate outcome: finish the
  current goal and add the new outcome as its own leg; fold it in only when
  it changes the current one.

## Proposing a plan for a large goal

When asked to plan a large goal (a migration, a rewrite, a new feature that
spans the stack), do not implement it. The user can also ask with
`/relay:plan <goal>`, which runs these same steps. Propose milestones to Relay, which
shows them to the user as a draft; nothing queues until they approve.

- For a migration or a rewrite, "done" means, as it applies to this project: a
  spec of current behavior, 1:1 logic, UI and backend parity, test coverage,
  real and load tests, a local deploy. How the code is written is up to the
  project's rules (`.claude/rules`), where it has them.
- Each milestone has legs written as checkable outcomes and, when the
  project has one, the command that checks it (`cargo test`, `npm test`).
  When the project has a linter, put it in the gate too
  (`cargo clippy --all-targets -- -D warnings && cargo test`): the usual check
  runs tests only. Leave `gate` out to use it, or `hk verify`. A project
  without tests cannot pass that check: give such a milestone its own gate.

```sh
"$RELAY_BIN" ctl --json '{"cmd":"plan","goal":"Migrate the API to Axum","milestones":[
  {"name":"Spec of current behavior","legs":["every endpoint has a recorded request and response"]},
  {"name":"Port 1:1","gate":"cargo test --workspace","legs":["each endpoint answers the recorded requests the same"]}
]}'
```

Then end the turn saying the plan waits for the user's approval.
