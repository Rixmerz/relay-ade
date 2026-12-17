---
description: Propose a milestone plan for a large goal to Relay; nothing queues until the user approves it
argument-hint: <the large goal, e.g. "migrate the API to Axum">
---

Plan this goal for Relay, without implementing any of it: $ARGUMENTS

1. If `RELAY_BIN` is not set, this session is not running inside Relay: say so
   in one line and stop. Relay supplies `RELAY_BIN` and `RELAY_SESSION_ID`;
   `relay ctl` targets this session by default, so pass no session.
2. If the goal above is empty, ask the user for it in one line and stop.
3. Read only what the plan needs: the project's manifest and README, its test
   and build commands, and the code the goal touches. Do not change files.
4. Split the goal into 3 to 7 milestones in order. Each has:
   - `name`: a short outcome.
   - `legs`: 1 to 5 checkable outcomes, each small enough for one `/goal`.
   - `gate` (optional): the command that proves the milestone is done
     (`cargo test --workspace`, `npm test`). Leave it out to use the
     project's usual check.
   Follow the good-practices meaning of done as it applies here: a spec of
   current behavior before changing it, 1:1 logic, UI and backend parity,
   tests, real and load tests, a local deploy.
5. Send it in one call, with the JSON in single quotes (escape any single
   quote inside the text as `'\''`):

```sh
"$RELAY_BIN" ctl --json '{"cmd":"plan","goal":"<the goal>","milestones":[
  {"name":"<milestone>","gate":"<command>","legs":["<outcome>","<outcome>"]},
  {"name":"<milestone>","legs":["<outcome>"]}
]}'
```

6. If it answers with an error, fix the JSON and send it again once.
7. End the turn with the milestones as a short numbered list and one line
   saying the plan waits for the user's approval in Relay.
