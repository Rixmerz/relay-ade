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
