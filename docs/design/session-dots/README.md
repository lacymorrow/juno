# Session dots: island and agent cursor for several sessions

Approved by Lacy on 2026-12-05. Tickets: LAC-9896 (epic), LAC-9902 (cursor), LAC-9903 (island).

![Every state](states.png)

`states.html` is the same board as a plain page. Open it in any browser to inspect exact values.
The island is drawn at 3x there. Sizes below are real (1x) unless marked.

## The rule

Every step a session takes has a visible sign, in its color, at the place it happens.
One dot per session in the island. One cursor per session on screen.

## Colors

Session colors, in start order (from `constants/ui.rs` `agent_cursor_colors`):

| Session | Hex |
|---|---|
| 1 | `#0A84FF` blue |
| 2 | `#FF9F0A` orange |
| 3 | `#30D158` green |
| 4 | `#FF375F` pink |
| 5 | `#BF5AF2` purple |

- Island and tags: `#000000`. Selected tab and buttons: `#26262A`.
- Text on black: current `#FFFFFF`, done steps `#A9A9AF`, next step `#8E8E93`, secondary `#C7C7CC`.
- Idle dot with no sessions: `#8E8E93`.
- The same color is used for a session's dot, cursor, tag and chat header.

## Island, idle shape

Keeps today's `IDLE_SHAPE` (56 x 16, radius 8).

| State | What shows |
|---|---|
| No sessions | One grey dot, as today |
| Session working | Dot in the session color, 6 px, pulsing ring every 1.6 s |
| Session waiting | Same dot, no pulse |
| Cursor docked | Filled dot |
| Cursor out on screen | Hollow dot: 1 px ring in the session color, no fill |
| Needs you | Dot stops pulsing and stretches into a tag: session color fill, black "!" badge, black text "You" |

- Dots sit in the order sessions started, 4 px apart, centered.
- Up to 3 dots at launch. Past 5, the island grows wider. Dots never shrink below 6 px.
- Each dot is a real button with a label such as "Figma export: Clicking Export", and a hit area larger than the dot.
- Reduced motion: no pulse; working is shown by a static ring.

## Hover or keyboard focus on a dot

- The island widens to show that session: its dot with a ring, the session name in semibold, then " · " and the current step in `#C7C7CC`.
- The other dots shrink to two thirds and slide to the right end.
- On screen, that session's cursor tag gets a ring and the other cursors dim to 45%.

## Click a dot

The island opens on that session (360 wide, as `ISLAND_WIDTH`):

1. Tabs row: one tab per session (dot plus name). Selected tab has a `#26262A` pill.
2. Steps: done steps in `#A9A9AF`, the current step in white semibold with a small pulsing dot, then "Next: ..." in `#8E8E93`.
3. Actions: Stop, Take over.

Clicking the same dot or pressing Escape closes it. Clicking another dot switches session.
Build the step list on the activity block from PR #1190, keyed by session.

## Cursor on screen

- Arrow in the session color with a white 1 px outline.
- Name tag to the lower right: black pill, 26 px tall, radius 13. Inside: 8 px dot in the session color, session name semibold, current step in `#C7C7CC`. Example: "Figma export  Clicking Export".
- The session name comes from the task, never from the color.
- Needs you: the tag turns solid in the session color with a black "!" badge and black text, for example "Stripe needs you: sign in". The cursor parks where the person has to act.

## Docking

- When a session has nothing to point at (running a command, reading a file, calling a tool, thinking), its cursor shrinks into a dot and glides to its place in the island over about 300 ms. The island dot fills.
- The next step with a screen position sends the cursor back out. The island dot goes hollow.
- Reduced motion: cross-fade, no glide.

## States to show in the PR

No sessions, one working, two, three, cursor out, needs you, hover, open, docking, stopped, failed, session on a second display.
