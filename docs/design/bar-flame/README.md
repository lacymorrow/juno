# The bar flame: the session colour stays the identity (LAC-10414)

Status: design, revised after Lacy rejected the 2026-12-05 proposal (LAC-9850). DRI: Designer.
Supersedes `docs/plans/flame-colour-language.md` on the LAC-9850 branch, which is not merged.

![Contact sheet](contact-sheet.png)

`contact-sheet.html` is the same sheet as a page. Every shot is the real Island at
`/__bar-preview`, dark, no Rust. "Now" is `main` today. "Proposed" is this branch.

## What Lacy said

> The approved session dots give each session one colour across dot, cursor, needs-you tag and
> chat header. The flame proposal replaces the session colour with a fixed purple whenever Juno is
> working, which breaks that. Revise so the session colour stays the identity while working, and
> state signals (error, retry, dictation) ride on intensity, pulse rate or a short accent rather
> than repainting the whole flame.

## The one sentence

**The flame is always the session's colour. A state changes how it moves, never what colour it is.**

Three axes, one job each:

| Axis | Says | Values |
|---|---|---|
| Colour | Whose session | The focused session's colour: `#0A84FF` `#FF9F0A` `#30D158` `#FF375F` `#BF5AF2`, in start order. Never anything else. |
| Intensity | How engaged | 0.07 ambient, 0.10 armed, 0.13 converting, 0.14 dictating, 0.20 listening, 0.22 working, 0.24 needs you |
| Rate | What kind of activity | Steady: a channel is open. 7 s: ambient wait. 4 s: Juno is busy. 2.4 s: waiting for you. 1.6 s: it did not work |
| Accent | Something new just happened | One short lift toward a signal colour (under 700 ms), then back. Never held |

## The three scope points

**1. Session colour stays the identity while working.** Working, transcribing, retrying and
waiting all wear the focused session's colour. The fixed purple is gone. A green session (S3) now
works in green, which is correct: green is that session's colour, not "dictation".

**2. Error, retry and dictation ride on intensity, rate or a short accent.**

| Signal | What it does | What it does not do |
|---|---|---|
| Error | Intensity 0.24, breath quickens to 1.6 s (nervous, against Juno busy's 4 s), a red accent for 700 ms in two beats, then back to the session colour | Stay red. The bar's words ("Connection unavailable") and the dot carry the standing message |
| Retry | Breath stretches 4 s toward 8 s and the glow eases to 0.6x across attempts: tired, not alarmed. Last retry fails, so the error row above fires | Change hue. Needs the backend event `agent-retrying { attempt, max }`; until it exists the flame is the ordinary working flame |
| Dictation | Intensity 0.14, quieter than listening's 0.20 because your words are going to another app, not to Juno. A 450 ms green accent on start | Paint the flame green |
| Approval | Intensity 0.24, breath 2.4 s (beckoning), an amber accent for 500 ms | Paint the flame amber |

**3. Same palette, same states, fewer jobs for hue.** Hue now has exactly one job (whose session),
so it can be read at the edge of vision without learning a legend.

## Every bar state

| State | Flame |
|---|---|
| `default`, `input`, `success`, `finishing`, `stopping` | None. `expanding` and `shrinking` fall through to whatever is underneath |
| `dictation_ready` | Session colour, 0.10, steady |
| `always_listening` | Session colour, 0.07, breath 7 s, depth 60% |
| `listening` | Session colour, 0.20, steady |
| `dictating` | Session colour, 0.14, steady, green accent on start |
| `transcribing` | Session colour, 0.13, breath 4 s. Not recoloured by whoever spoke any more |
| `submitting`, `loading`, `agent_responding` | Session colour, 0.22, breath 4 s, depth 20% |
| `speaking` | Unchanged: falls through to the working flame while a turn is live |
| `error` | Above |
| Tool approval waiting | Above. Priority: error, approval, mic states, working |

The CTO correction about `1fba56de5` (LAC-9841, PR #1190) holds: an interrupted step is `stopped`,
not failed. The flame reads the **bar** state `error` only, never a step row, so an Escape
mid-step never flashes. `stopping` has no flame.

## Where it still fails, said plainly

- **Dictation vs listening for anyone who cannot see the accent** rests on intensity (0.14 vs 0.20)
  and the bar's own words and level bars. If that is too quiet, the next step is a 3 s breath
  for dictation, not a colour.
- **A green session dictating**: the green accent is invisible on a green flame. Intensity
  carries it. It is the one place the signal colour disappears and it is deliberate.
- **A red-ish session (S4 pink) erroring**: the red accent is a short step from pink. The rate
  change (4 s to 1.6 s) and the two-beat flare carry it.
- Stills cannot show rate. The sheet draws each state's intensity over 8 s beside the shot.
- Reduced motion: breath and accent are dropped; intensity stays, so state still reads.

## Removed (Jobs Standard)

The fixed purple. Amber, green and red as flame colours. A recolour for transcribing. Any setting
for flame colours: the session colour is already a setting (Appearance).

## Build

Done on this branch: `flameForState` (pure, tested), `BarFlameBorder` takes `breath` and `accent`,
`useFlameSignal` (approval live, retry waiting on the backend event), harness `session=` and
`signal=` parameters. Not done: the `agent-retrying` event in Rust (CTO scopes it).
