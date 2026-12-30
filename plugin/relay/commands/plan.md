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
4. Size it first, as the goal-stacking skill's "Sizing a request" says. If
   it is small (one outcome, one check, up to about five legs), do not send
   a plan: say in one line that it fits as one goal or a few legs, list
   them, and stop. If later steps depend on what an early step finds out,
   make that measurement the first milestone and write the rest as outcomes.
   A leg that finds something out (a benchmark, a calibration, a spike) ends
   with a report whatever the result, names its budget in runs and hours, and
   starts with a small pilot, as "Legs that build and legs that find out" says.
   Otherwise split the goal into 2 to 7 milestones in order, fewer for a
   smaller goal. Each has:
   - `name`: a short outcome.
   - `legs`: 1 to 5 checkable outcomes, each small enough for one `/goal`,
     with one end, and met by Claude alone. Anything that needs the user (a decision,
     production access, credentials, a purchase, a device, real people)
     goes in its own leg starting with "User:".
   - `gate` (optional): the command that proves the milestone is done
     (`cargo test --workspace`, `npm test`), with the project's linter
     before it when there is one. Leave it out to use the project's usual
     tests; without any, name a gate or the milestone ends "Not checked".
   For a migration or a rewrite, "done" means, as it applies here: a spec of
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
