# Relay design system

Direction: **a relay track at night**. Relay hands an agent one goal after
another, like runners passing a baton. The screen is quiet graphite; one
vermilion baton marks the leg that is running and the leg that takes it next.
Tokens live in `app/src/theme.rs`; this file explains them.

Reading: a dense desktop tool for developers. Energy 2 (confident, with its own
character), rhythm 1 (uniform panels; the content varies), motion 1 (hover and
focus only, plus the spinner on the running leg).

## Color

Checked against WCAG 2.2: text ≥ 4.5:1, borders and rings ≥ 3:1. Ratios are on
`surface` (`#16191E`) unless noted.

| Token | Value | Role |
|---|---|---|
| `canvas` | `#121418` | Window and top bar |
| `sunken` | `#0E1013` | Terminal |
| `surface` | `#16191E` | Side panels |
| `raised` | `#1C1F26` | Cards, menus |
| `selected` | `#232730` | Selected row, running card, hover |
| `line` | `#262A32` | Dividers (decorative, no contrast floor) |
| `line_field` | `#6B7280` | Borders, waiting leg rings, 3.6:1 |
| `text` | `#E7E9EE` | Primary text, 14.5:1 |
| `text_2` | `#C9CDD5` | Secondary text, 11.1:1 |
| `muted` | `#9BA2AE` | Metadata, 6.4:1 on `raised` |
| `baton` | `#FF6A3D` | The single accent: running leg, next leg, primary action, focus. 6.2:1 |
| `baton_text` | `#FF7A4D` | Baton for small text, 5.8:1 on `selected` |
| `done` | `#4FB57A` | Finished legs, idle agent. 6.9:1 |
| `brick` | `#F07A6E` | Destructive confirmation only. 6.1:1 on `raised` |

### Light theme

The sidebar's menu switches to a light palette with the same roles
(`theme::LIGHT`): canvas `#F4F5F7`, surface `#ECEEF2`, cards `#FFFFFF`, text
`#1A1D23` (14.5:1), muted `#5B6270` (5.3:1), borders `#80879A` (3.1:1), baton
`#C8401A` (5.0:1 on white; `baton_text` `#B83A16` for small text), done
`#1E7444`. The terminal gets a darker ANSI set, each color >= 4.5:1 on its
`#FBFBFC` background, except the two bright ones kept for emphasis.

Rules:

- **The baton is the only accent.** It marks what runs now and what runs next,
  and the primary button, because they are the same idea. Nothing decorative.
- **Color never stands alone.** Legs carry numbers and words ("Running",
  "Next"), finished legs a `✔`, the agent state a word inside its pill.
- No pure black or white. No gradients, glows or blur.

## Type

Bundled Noto fonts (OFL, `app/assets/fonts`), so Relay looks the same on every
machine.

| Style | Font | Size | Use |
|---|---|---|---|
| `body` | Noto Sans Regular | 14 | Labels, card text (dense app UI) |
| `small` | Noto Sans Regular | 12 | Metadata only, never paragraphs |
| `title` | Noto Sans Medium | 14–15 | Panel titles, the running leg's text |
| `mono` | Noto Sans Mono | 14 | Terminal, paths |

Sentence case everywhere; no tracked uppercase eyebrows.

## Space, shape, elevation

- 4 px grid: 4, 8, 12, 16, 24. Space between groups is at least twice the space
  inside them.
- Radii: **6** for controls, **8** for cards.
- No shadows except popups and the dragged card, where they mark elevation.
- Controls are at least 24 px high.

## Motif: the relay

1. **The track**: the goals panel is a vertical rail of numbered legs. The
   running leg is a filled baton disc with a baton line down to the next leg;
   the next leg is a baton ring; the rest are grey rings.
2. **Leg progress** in the top bar: "Leg 3 of 6" and one segment per leg
   (done green, running baton, waiting grey).
3. **The mark**: a baton tilted 30 degrees beside the name.
4. **Words**: "Pass now" sends a leg at once; "Auto-pass" hands the baton on
   when a leg finishes.

## Layout

```
┌ top bar: baton Relay · project / path / session · Leg n of m ▬▬▬ · state ┐
├ sidebar ┬ terminal tabs ───────────────────────────┬ Relay ────────────┤
│ project │ terminal                                 │ (3) running       │
│  path   │                                          │ (4) next          │
│   sess  │                                          │ (5) (6) queued    │
│         │                                          │ Finished · 2      │
└─────────┴──────────────────────────────────────────┴───────────────────┘
```

- Goals are typed in Claude's own prompt; the stacking hook moves them to the
  queue.
- Row actions live in a `⋯` menu, so rows show names, not button clutter.

## Interaction

- Queued legs drag to a new place; the card follows the pointer and a baton
  line marks the drop slot. Every move also has a menu item.
- Delete is two steps: the menu item arms it, then a brick "Confirm delete"
  button appears for 3 s.
- Focus ring: 2 px baton. Hover: `selected` background, no motion.
