# relay design system

Direction: **a warm workbench**. relay is where you keep a stack of work for an
agent, so the screen reads like a desk under a lamp: warm graphite surfaces,
one amber light for what is happening now, and goals as index cards in a pile.
Tokens live in `app/src/theme.rs`; this file explains them.

Reading: a dense desktop tool for developers. Energy 2 (confident, with its own
character), rhythm 1 (uniform panels; the content varies), motion 1 (hover and
focus only).

## Color

All values are checked against WCAG 2.2: text ≥ 4.5:1, input borders and focus
≥ 3:1. The ratios below are measured on `surface` (`#211E1B`) unless noted.

| Token | Value | Role |
|---|---|---|
| `canvas` | `#1A1816` | Terminal and window background |
| `surface` | `#211E1B` | Side panels |
| `raised` | `#2B2824` | Cards, menus |
| `sunken` | `#161412` | Text inputs |
| `line` | `#3A3530` | Dividers (decorative, no contrast floor) |
| `line_field` | `#756C61` | Input borders, 3.2:1 |
| `text` | `#EDE6DC` | Primary text, 13.4:1 |
| `text_2` | `#B8AEA1` | Secondary text, 7.6:1 |
| `muted` | `#A09689` | Metadata, 5.0:1 on `raised` |
| `amber` | `#E9A23B` | The single accent: running goal, primary action, focus. 7.7:1 |
| `sage` | `#93B885` | Done, live session. 7.5:1 |
| `brick` | `#E57A68` | Destructive confirmation only. 5.8:1 |

Rules:

- **One amber thing per view**: the running goal and the primary button share it
  because they are the same idea (what moves next). Nothing decorative is amber.
- **Color never stands alone.** Card state also has a text label and a glyph
  (`●` running, `✔` done); live sessions also say "live" on hover.
- No pure black or white. No gradients, glows or blur.

## Type

Bundled Noto fonts (OFL, `app/assets/fonts`), so relay looks the same on every
machine and never falls back to egui's 300-weight default.

| Style | Font | Size | Use |
|---|---|---|---|
| `body` | Noto Sans Regular | 14 | Labels, card text (dense app UI) |
| `small` | Noto Sans Regular | 12 | Metadata only, never paragraphs |
| `title` | Noto Sans Medium | 14 | Panel and section titles, card titles |
| `mono` | Noto Sans Mono | 14 | Terminal, paths, command text |

Section titles are sentence case, not tracked uppercase eyebrows.

## Space, shape, elevation

- 4 px grid: 4, 8, 12, 16, 24. Space between groups is at least twice the space
  inside them.
- Radii: **4** for controls (buttons, inputs), **6** for cards. Nothing round.
- No shadows except popups (menus, tooltips), where they mark elevation.
- Controls are at least 24 px high; buttons have 10×5 px padding.

## Motif: the stack

Goals are index cards in a pile. The motif appears in:

1. **Card spine**: every goal card has a 3 px left spine in its state color
   (queued `line_field`, running `amber`, done `sage`).
2. **Queue as a pile**: queued cards after the next one are inset 6 px per step
   (up to 3), so the queue reads as a stack waiting to be dealt.
3. **Stack count**: sessions in the sidebar show their open goals as a small
   pile of tick marks, not a bare number.
4. **Empty states**: an outline of three offset cards with one line of guidance.

## Layout

```
┌ top bar: relay · project / path / session · agent state ────────────┐
├ sidebar ┬ terminal tabs ─────────────────────────┬ goals ──────────┤
│ project │ terminal                               │ Running         │
│  path   │                                        │ Queue (pile)    │
│   sess  │                                        │ Done            │
└─────────┴────────────────────────────────────────┴─────────────────┘
```

- Goals are typed in Claude's own prompt; the stacking hook moves them to the queue.
- The goals panel reads top to bottom as time: running, next, done.
- Row actions live in a `⋯` menu, so rows show names, not button clutter.

## Interaction

- Delete is two steps: the menu item arms it, then a brick "Confirm delete"
  button appears for 3 s.
- Focus ring: 2 px amber. Hover: `raised` background, no motion.
- Busy state: egui spinner next to the running card only.
