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
- A message that arrives mid-goal without `/goal` is a complement from the user:
  fold it into the current goal; it does not replace it.

## Proposing a plan for a large goal

When asked to plan a large goal (a migration, a rewrite, a new feature that
spans the stack), do not implement it. The user can also ask with
`/stacking:plan <goal>`, which runs these same steps. Propose milestones to Relay, which
shows them to the user as a draft; nothing queues until they approve.

- Follow the good-practices rules for what "done" means: a spec of current
  behavior, 1:1 logic, UI and backend parity, test coverage, real and load
  tests, a local deploy, as they apply to this project.
- Each milestone has legs written as checkable outcomes and, when the
  project has one, the command that checks it (`cargo test`, `npm test`).
  Leave `gate` out to use the project's usual check or `hk verify`.

```sh
"$RELAY_BIN" ctl --json '{"cmd":"plan","goal":"Migrate the API to Axum","milestones":[
  {"name":"Spec of current behavior","legs":["every endpoint has a recorded request and response"]},
  {"name":"Port 1:1","gate":"cargo test --workspace","legs":["each endpoint answers the recorded requests the same"]}
]}'
```

Then end the turn saying the plan waits for the user's approval.
