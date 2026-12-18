# Session dots: island and agent cursor for several sessions

Approved by Lacy on 2026-12-05. Tickets: LAC-9896 (epic), LAC-9902 (cursor), LAC-9903 (island).

![Every state](states.png)

`states.html` is the same board as a plain page. Open it in any browser to inspect exact values.
The island is drawn at 3x there. Sizes below are real (1x) unless marked.

**Where this README and the board disagree, the number that matches a constant already in the
code wins.** The board is a picture and this README is prose; neither is automatically right, but
the island code is. Only the island rows are drawn at 3x (its 48 px pill is the real 16 px
`IDLE_SHAPE` height, an 18 px dot is the real 6 px); the cursor section is 1x. Both known
disagreements resolve against a constant in `src/components/bar/island/islandModel.ts`, verified on
`origin/main` today, and they resolve in opposite directions:

- **Opened island: 360 (`ISLAND_WIDTH`). Do not measure anything off the board's opened-island
  frame; it is a schematic, not to scale.** The island rows are exactly 3x (the board's 168 x 48
  radius 24 pill is `IDLE_SHAPE` 56 x 16 radius 8, and its 18 px dot is the real 6 px), so a true
  3x opened island would be 1080 px wide. The board draws it 400 px, which is exactly the width of
  its own 400 px layout column, so that frame carries no design intent at any scale. Take its
  content and order from the board, and every pixel from this README.
- **Cursor name tag: 28 px tall at radius 14, not the 26 and 13 this README used to say.**
  `HOVER_SHAPE` is `{ width: 92, height: 28, radius: 14 }`, so the board's numbers are the island's
  existing hover-pill height and radius, and they are also what Lacy approved. Building 26 and 13
  would add a second, near-identical pill height for no reason. Corrected below.

`IDLE_SHAPE` is `{ width: 56, height: 16, radius: 8 }`, exactly as quoted here. Everywhere else,
build the numbers below.

## The rule

Every step a session takes has a visible sign, in its color, at the place it happens.
One dot per session in the island. One cursor per session on screen.

## Colors

Session colors, in start order. The five hexes are the macOS system colors in
`constants/ui.rs` `agent_cursor_colors`; the order below is this design's, not that
module's `ALL` order (which is the Settings swatch row). See "How a session gets its
color" below before implementing the table, because the code's answer differs.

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

### How a session gets its color

Verified against `origin/main` on 2026-12-05. The code already assigns session colors, and
its answer differs from the table above, so the table is a change to the roster, not a
description of it.

- The live roster is `agent_session_colors` (`SLOT_0`..`SLOT_7`, read by `agents/session.rs`).
  Its palette is a different one: `#10B981` emerald, `#F59E0B` amber, `#F43F5E` rose,
  `#8B5CF6` violet. None of the five above.
- `agent_cursor_colors` is **not** a roster. It is the single color the person picks in
  Settings, Appearance, worn by the primary cursor. Its `ALL` is the swatch row's order.
- `cursor_overlay.rs` `cursor_color()` is the live contract, pinned by two tests
  (`the_primary_cursor_wears_the_chosen_color`, `parallel_sessions_keep_their_roster_color`):
  the primary cursor wears the **Settings** color, a parallel session keeps its **roster**
  color. So session 1 is not fixed at `#0A84FF`; that is only the default.

The rule that makes the table above true without regressing the Settings choice:

1. Session 1 keeps wearing the color chosen in Settings (default `#0A84FF`, as drawn).
2. Sessions 2 and up take the next color from the table, **skipping the one session 1 is
   wearing**. On a default install that is orange, green, pink, purple, exactly as drawn.
3. The skip is required. Once the roster and the Settings picker offer the same five colors,
   a person who chooses orange collides with session 2 and breaks one color per session.
   Today they cannot collide, because the two palettes are disjoint.

Both tests above are written against the slot values by name, not against literal hexes, so
changing the roster palette does not break them. `src/lib/constants.generated.ts` is
generated from the Rust constants: regenerate it, never hand-edit it. Past 5 sessions is
undecided (the launch cap is 3). That is about which colors
sessions 6+ take, not about the island width, which grows past 5 as described above.

## Island, idle shape

Keeps today's `IDLE_SHAPE` (56 x 16, radius 8).

| State | What shows |
|---|---|
| No sessions | One grey dot, as today |
| Session working | Dot in the session color, 6 px, pulsing ring every 1.6 s |
| Session waiting | Same dot, no pulse |
| Cursor docked | Filled dot |
| Cursor out on screen | Hollow dot: 1 px ring in the session color, no fill |
| Needs you | Dot stops pulsing and stretches into a tag: session color fill, a black round
  badge with the "!" in the session color, black text "You" |

- Dots sit in the order sessions started, 4 px apart, centered.
- Up to 3 dots at launch. Past 5, the island grows wider. Dots never shrink below 6 px.
- Each dot is a real button with a label that includes the state, such as
  "Figma export: Clicking Export, working", and a hit area larger than the dot.
- The pulsing ring grows from the dot's edge to 4 px beyond it and fades out, finishing by 70% of
  the 1.6 s cycle (measured from `states.html`, which draws 12 px of spread at 3x).
- The hollow dot's 1 px ring is **inset**: drawn inside the 6 px box, not outside it, so a filled
  dot and a hollow dot occupy the identical 6 px footprint and the row never shifts when a cursor
  docks or leaves. (`states.html` uses `box-sizing: border-box` with a 3 px border at 3x.)
- Reduced motion: no pulse; working is shown by a static ring, about 2 px (the board draws 5 px at 3x).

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
- Name tag to the lower right: black pill, 28 px tall, radius 14 (the island's `HOVER_SHAPE` height and radius). Inside: 8 px dot in the session color, session name semibold, current step in `#C7C7CC`. Example: "Figma export  Clicking Export".
- The session name comes from the task, never from the color.
- Needs you: the tag turns solid in the session color, with a black round badge
  carrying the "!" in the session color, and black text, for example "Stripe needs you: sign in". The cursor parks where the person has to act.

### Name tag at screen edges, and long names

![The tag at the right edge, bottom edge and corner](edges.png)

`edges.html` draws this by running the rule below (LAC-10362).

- Default: the tag's top left corner is 14 px right of and 18 px below the cursor tip.
- If that would put the tag within 8 px of the **right** edge, mirror it: its right edge sits
  14 px left of the tip.
- If that would put it within 8 px of the **bottom** edge, move it above: its bottom edge sits
  18 px above the tip.
- Each axis is decided alone, so the bottom right corner gives upper left.
- Edges are those of the display the cursor is on (the full display, not the desktop union and
  not the area above the Dock). The left and top edges need no rule.
- The same rule covers the "needs you" tag.
- **No flicker.** Choose the side when the cursor is given a new point, from that destination.
  While it stays there, a text change never moves the tag back to the default side; it flips
  only if the current side no longer fits. The tag jumps to its new side with no animation of
  its own.
- **Long names.** The session name is at most 160 px and ends in an ellipsis. The step takes the
  rest of the tag's 320 px (at least 116 px) and also ends in an ellipsis. The full name stays in
  the island and in the tag's accessibility label.

## Docking

- When a session has nothing to point at (running a command, reading a file, calling a tool, thinking), its cursor shrinks into a dot and glides to its place in the island over about 300 ms. The island dot fills.
- The next step with a screen position sends the cursor back out. The island dot goes hollow.
- Reduced motion: cross-fade, no glide.

## States to show in the PR

No sessions, one working, two, three, cursor out, needs you, hover, open, docking, stopped, failed, session on a second display.

Four of those have no section above and are not on the board: stopped, failed, over the 3 session
cap, and a session on a second display. **Do not invent them.** Stopped and failed extend states
Juno already draws, so carry the existing treatment through per session; "overlay on every display"
is already in the epic's Step 2 list. Anything that needs a genuinely new visual goes back to Lacy
before it is built, never at QA.
