# Relay design system

Direction: **a relay track at night**. Relay hands an agent one goal after
another, like runners passing a baton. The screen is quiet graphite; one
vermilion baton marks the leg that is running and the leg that takes it next.
Relay's roles live in `app/src/theme.rs`; this file explains them.

**Shared tokens come from EDS**, the design system Relay shares with other
products. `app/src/eds.rs` is its generated `dist/rust/eds.rs`: never edit it
here. A change to a shared color, radius or state must be made in EDS and
copied over; `themes::shared` maps it to Relay's roles.

Reading: a dense desktop tool for developers. Energy 2 (confident, with its own
character), rhythm 1 (uniform panels; the content varies), motion 1 (hover and
focus only, plus the spinner on the running leg).

## Color

The default theme is EDS dark. The table is "Relay dark", which shows the same
roles with Relay's first palette.

Checked against WCAG 2.2: text ≥ 4.5:1, borders and rings ≥ 3:1. Ratios are on
`surface` (`#22262D`) unless noted.

| Token | Value | Role |
|---|---|---|
| `canvas` | `#1D2027` | Window and top bar |
| `sunken` | `#191C21` | Terminal |
| `surface` | `#22262D` | Side panels |
| `raised` | `#2A2E37` | Cards, menus |
| `selected` | `#333844` | Selected row, running card, hover |
| `line` | `#383D48` | Dividers (decorative, no contrast floor) |
| `line_field` | `#7F8696` | Borders, waiting leg rings, 3.7:1 |
| `text` | `#E7E9EE` | Primary text, 12.5:1 |
| `text_2` | `#C9CDD5` | Secondary text, 9.5:1 |
| `muted` | `#A3AAB5` | Metadata, 5.8:1 on `raised` |
| `baton` | `#FF6A3D` | The single accent: running leg, next leg, primary action, focus. 5.3:1 |
| `baton_text` | `#FF8255` | Baton for small text, 4.8:1 on `selected` |
| `waiting` | `#E5B45A` | An agent that waits for the user |
| `done` | `#56BE82` | Legs a check marked met. 6.6:1 |
| `brick` | `#F4857A` | Failing tests, errors and destructive confirmation. 5.5:1 on `raised` |
| `selection` | `#44506B` | The current tab and selected text, under `text` (6.6:1) |

### Light theme

"Relay light" is a palette with the same roles
(`theme::LIGHT`): canvas `#F4F5F7`, surface `#ECEEF2`, cards `#FFFFFF`, text
`#1A1D23` (14.5:1), muted `#5B6270` (5.3:1), borders `#798093` (3.1:1 on `selected`), baton
`#C8401A` (5.0:1 on white; `baton_text` `#B83A16` for small text), done
`#1E7444`. The terminal gets a darker ANSI set, each color >= 4.5:1 on its
`#FBFBFC` background.

### Other themes

`themes.rs` derives the Catppuccin, Monokai and imported themes from a base16
scheme: `base00` is the terminal, the panels step from it towards `base05`
(text), and `baton`, `done` and `brick` come from `base09`, `base0B` and
`base08`. A color that falls short of 4.5:1 for text, or 3:1 for edges, on any
background it can sit on moves towards white or black until it reaches it. A
new role must be added there too, with its contrast in `assert_readable`.

Rules:

- **The baton is the only accent.** It marks what runs now and what runs next,
  and the primary button, because they are the same idea. It also marks
  focus and the drop line. A session that needs you is `waiting`, not baton, so
  "it works" and "it waits for you" never look alike. Links, inline code, dates
  and review stops take text colors. Nothing decorative.
- **Color never stands alone.** Legs carry numbers and words ("Running",
  "Next"), the agent state a word inside its pill. A finished leg has a mark
  and words for how it ended: `✔` "Met", `✖` "Tests fail", `→` "Sent, not
  checked". Only a checked leg gets the green `✔`.
- **Text fields have a `line_field` edge** (`theme::field`): their fill alone is
  about 1.1:1 against the panels.
- No pure black or white. No gradients, glows or blur.

## Type

Bundled Inter and JetBrains Mono (OFL, `app/assets/fonts`), so Relay looks the
same on every machine. Noto follows for the scripts and symbols they leave out.

| Style | Font | Size | Use |
|---|---|---|---|
| `body` | Inter Regular | 14 | Labels, card text (dense app UI) |
| `small` | Inter Regular | 12 | Metadata only, never paragraphs |
| `title` | Inter Medium | 14–15 | Panel titles, the running leg's text |
| `mono` | JetBrains Mono | 14 | Terminal, paths |

Sentence case everywhere; no tracked uppercase eyebrows.

## Space, shape, elevation

- 4 px grid: 4, 8, 12, 16, 24. Space between groups is at least twice the space
  inside them.
- Radii: **5** for controls, **8** for cards, from EDS.
- No shadows except popups and the dragged card, where they mark elevation.
- Controls are at least 28 px high (`theme::CONTROL_H`).

## Motif: the relay

1. **The track**: the goals panel is a vertical rail of numbered legs. The
   running leg is a filled baton disc with a baton line down to the next leg;
   the next leg is a baton ring; the rest are grey rings.
2. **Leg progress** in the top bar: "3 of 6 done" and one segment per leg
   (done green, tests failing brick, running baton, waiting grey).
3. **The mark**: a baton tilted 30 degrees beside the name.
4. **Words**: a leg is one task for Claude; the panel is the "Queue".
   "Start" sends a leg as its card says, "Pass now" sends its text at once
   with no check, and "Auto-pass" sends the next leg when one finishes. A label
   never promises what the queue will not do: with Auto-pass off, the next leg
   "waits for you".

## Layout

```
┌ top bar: baton Relay · project / path / session · n of m done ▬▬▬ · state ┐
├ sidebar ┬ terminal ────────────────────────────────┬ Queue ────────────┤
│ project │ terminal                                 │ (3) running       │
│  path   │                                          │ (4) next          │
│   sess  │                                          │ (5) (6) queued    │
│         │                                          │ Finished · 2      │
└─────────┴──────────────────────────────────────────┴───────────────────┘
```

- Goals are typed in Claude's own prompt; the stacking hook moves them to the
  queue.
- Row actions live in a `⋯` menu, so rows show names, not button clutter. It
  shows on hover and on focus; a right click is never the only way.
- App-wide settings are under a labelled "Settings" button, not a `⋯`.
- An empty view is one line that says what goes here, and the button that
  starts it. No illustration.

## Interaction

- Queued legs drag to a new place; the card follows the pointer and a baton
  line marks the drop slot. Every move also has a menu item.
- Deleting a leg is one click with an 8 s Undo. Projects, folders and sessions
  take two: the menu item arms it, then a brick "Confirm delete" button appears
  for 3 s.
- Focus ring: 2 px baton. Hover: `selected` background, no motion.
