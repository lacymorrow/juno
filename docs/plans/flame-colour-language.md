# The bar flame: one colour language (LAC-9850, for LAC-9842)

Status: design, awaiting Lacy's approval. No code. DRI: Designer (spec), CTO (implementation scope).

## The one sentence

The flame says **who has the floor right now**: you, Juno, or nobody can move until you act. Five colours, one for each answer, and motion says how it is going.

Today every working state is blue (`docs/plans/media/flame-today-working-blue.png`: `agent_responding` is the same blue as `listening`). Lacy is right.

## The meaning set

| Colour | Means | What you do differently |
|---|---|---|
| Blue | Juno is listening to you | Talk to Juno |
| Green | Your words are becoming text | Talk; the words go to the app you are in |
| Purple | Juno is working or speaking | Leave it alone |
| Amber | Juno is stopped and waiting for you | Go and press Allow or Don't |
| Red | It did not work | Look at the message, then try again |

Every colour changes what a person does. That is the test, and it is why some of Lacy's list is not here (see "What I removed").

Five, not four. I would not defend five against someone who has tested four: I have not tested hue discrimination at the edge of vision, and the blue/purple pair is the weakest. Two things make five workable. Only one state is ever lit at a time, so nobody learns a legend, they learn "what just changed". And the neighbouring colours never carry the same motion (see the motion table). If Lacy finds blue and purple too close on a real display, the fallback is working = a cool white at the same motion, not a sixth hue.

## Hex values

MacOS system colours, so they match the dot and the rest of the bar. Dark is what the bar draws on today.

| Meaning | Dark | Light |
|---|---|---|
| Blue | `#0A84FF` | `#007AFF` |
| Green | `#30D158` | `#34C759` |
| Purple | `#BF5AF2` | `#AF52DE` |
| Amber | `#FF9F0A` | `#FF9500` |
| Red | `#FF453A` | `#FF3B30` |

Purple sits 72 degrees of hue from blue (283 vs 211); green and red are 120 apart but both trouble red/green colour blindness, so they get different motion (below), not just different hue. The light values are the system light palette; the flame is additive glow, so check them on the contact sheet before build (light shots are not in this PR, see "Evidence").

## What intensity and motion carry

Three axes, each with one job. Colour = who. Intensity = how engaged. Motion = the kind of activity.

**Intensity** (unchanged scale): 0.07 ambient, 0.20 engaged, 0.24 needs attention.

**Motion**, with the period in real seconds. Note the code today computes `sin(t / 1100)`, which is a 6.9 s period, not 1.1 s, and a fixed +/-0.06 swing, which is +/-86% of the 0.07 ambient flame and +/-27% of 0.22. Both should become named values (period in seconds, depth as a fraction of intensity).

| Motion | Means | Used by |
|---|---|---|
| Steady | A channel is open between you and Juno | listening, dictating, speaking, error |
| Breath, 4 s, +/-20% | Juno is busy | working, transcribing |
| Breath, 7 s, +/-60% | Ambient, waiting | always listening |
| Beckon, 2.4 s, +/-40% | Waiting for you | approval |
| Arrival flare | A new thing needs you: one 400 ms rise to 1.5x intensity, then settle | error, approval, only |

The arrival flare is the one added axis. It earns its place because it separates error (steady red) from dictating (steady green) for anyone who cannot tell them apart by hue, and the periphery reads an onset better than a level.

## Trying, but something is wrong (Q3)

I agree with the CTO: degradation is a trend, not a hue. Purple stays purple. Across retries the breath stretches from 4 s toward 8 s and the intensity eases to 0.6x, so Juno looks tired rather than alarmed. When the last retry fails the flame goes red with the arrival flare. No yellow.

The fallback if the slowing does not read at the edge of vision: drift the hue from purple toward red over the same retries. It is one extra interpolation and still needs no new colour.

Either way a backend signal is needed, because nothing says "retrying" today (`error_recovery.rs`, `rate_limiter.rs` and the cloud reconnect loop all retry silently). Smallest useful shape: an event `agent-retrying { attempt, max }` and a clear on success or failure. Without it a stalled turn and a healthy one look identical for minutes. Recommendation: build it, but ship the palette first without it. The CTO scopes this.

## Coding vs agent run (Q2): one state, and no green for coding

One state, purple. I cannot name an action a person takes differently, so a second colour would be decoration. There is also a collision: green already means your dictation. Two greens that mean opposite things (you talking, Juno typing code) is the worst available outcome. So no tool classification is needed and none should be built. If Lacy wants to know what Juno is doing, the tool name belongs in words on the bar, not in hue.

## Error vs cannot-answer (Q4): one red, two surfaces

Both mean "it did not work", so both are red. They differ in duration, and the surfaces already split that cleanly:

- The **dot** shows the standing condition (no internet, provider down, signed out). It stays red as long as that is true.
- The **flame** shows what is happening this second. At rest while offline the flame is dark: a glow that is always on is nagging, and the dot already says it. The moment someone sends a message and it fails, the flame goes red.

## Reconciling with `pillStatus.ts`

The rule that ends the seam: **the dot is Juno's standing condition; the flame is the current moment.** They share two colours with the same meaning (blue: a mic is open to Juno; red: it did not work) and the flame adds three the dot never uses (green, purple, amber). The dot keeps its three meanings.

One real disagreement exists today: while dictating, the dot is blue and the flame is green. Fix: the dot's "a mic is open" tone takes the flame's hue (green when dictating). The dot still has three meanings; it just stops contradicting the glow beside it. Also, `dictation_ready` is missing from the dot's `LISTENING_STATES`, so the dot goes neutral while the mic is open; add it.

## Every bar state, assigned

| State | Flame |
|---|---|
| `default` | None. At rest. |
| `dictation_ready` | Green, 0.10, steady. An open mic is always lit; this is the armed-and-not-yet-heard moment. Rises to 0.20 on `dictating`. |
| `always_listening` | Blue, 0.07, ambient breath (7 s). Unchanged. |
| `listening` | Blue, 0.20, steady. Unchanged. |
| `dictating` | Green, 0.20, steady. Unchanged. |
| `transcribing` | Colour of whoever spoke (green after dictation, blue after a request), 0.13, breath 4 s. Unchanged. |
| `input` | None. Typing in the composer is not activity. |
| `expanding`, `shrinking` | No opinion. They fall through to whatever working state is underneath, so geometry never flickers the flame. |
| `submitting`, `loading`, `agent_responding` | Purple, 0.22, breath 4 s. Replaces the session colour. |
| `speaking` | Purple, 0.16, steady. Juno has the floor and the voice channel is open; steady, not breathing, because it is no longer thinking. |
| `success` | None. The fade-out is the "done". A success colour would need a sixth meaning. |
| `finishing` | None. Falls through; the flame fades. |
| `stopping` | None. Escape was pressed, so the flame should start leaving, not hold. |
| `error` | Red, 0.24, steady, with the arrival flare. |

Signals that are not bar states:

| Signal | Flame |
|---|---|
| Tool approval waiting (`tool-approval-request`) | Amber, 0.24, beckon (2.4 s), arrival flare. Cleared on `tool-approval-resolved`. Takes priority over purple. This is the state that most changes what a person does, and it has no colour today. |
| `connectivity-changed` | None; the dot owns it. A failed send becomes `error`. |
| `startup-readiness-changed` | None; the slow blue pulse on the dot owns it. |
| Juno has the pointer | No new hue. Purple intensity rises 0.22 to 0.30 (brighter = more engaged, already the rule), and the bar already says it in words. Optional; cut it if it reads as noise. |
| `agent-tool-call` classification | Not built. See Q2. |
| Updater `held` / `readyToRestart` | Out of scope, as ruled. |

Priority when several apply: error > approval > mic states > working. A session colour is no longer used by the flame.

## Q1: how many meanings, and why five

Four is the safer cap, and the first one to go is green (dictation), but it is already shipped and taught, and it is the only state where words go to another app. I kept it. Everything beyond five went to motion.

## What I removed, and what I considered and cut (Jobs Standard)

Removed:
- **The per-session flame colour.** The focused session's `display_color` was the working fallback, which is why single-session users saw blue all the time. The roster still shows each session's colour; the flame no longer does. A parallel-sessions user loses "which session is working" from the glow and keeps it in the roster. If that matters, it belongs in a small chip, not in hue.
- **Green for coding.** Collides with dictation; no behaviour differs from purple.
- **Yellow, and any hue for degradation.** It is a trend (Q3).
- **A success colour and a flash on success.** The fade is the signal.
- **A separate red for "cannot answer".** The dot has it.
- **Tool classification as a backend project.**
- **The pointer colour.** Words already say it.
- **A legend or settings.** No per-state colour setting; the defaults are the language.

Considered and cut: orange for "Juno is writing a file" (same as coding); a distinct hue for always-listening versus listening (intensity and breath already differ); pink or teal for speaking (no behaviour change).

## Demo test

1. Ten seconds: you tap the key, a green glow appears and holds while you speak. You ask Juno something, the glow goes blue while it hears you, then purple and breathing while it works. A tool needs approval and the glow turns amber and beckons. It finishes and fades.
2. Removed and cut: above.
3. One primary action per colour: the table at the top.
4. Defaults: one language, no settings.
5. States: every bar state assigned above, including the dark ones. Offline at rest is dark by design.
6. Instant: colour eases in about 150 ms and never delays a state.
7. Seams: the dot disagreement (green vs blue while dictating) is named with its fix.
8. Stage test: honestly "not yet proven at the edge of vision." The call is Lacy's, on real colour in a real room.
9. Evidence: see below.
10. DRI: Designer for the palette, CTO for implementation.

## Evidence

- `media/flame-today-working-blue.png`: today, `agent_responding`. It is the blue-for-everything problem Lacy named.
- Captured and viewed, not saved: dictating (green flame) from `/__bar-preview?appearance=island&state=dictating&theme=dark`.
- **Not done in this pass:** a contact sheet of all 17 states in light and dark, and a recording of the retry slowdown. The preview can only show today's colours, so those shots would show blue, not the proposal. They belong with the build, where each state can be staged in the proposed colour. Lacy is approving a palette and a rule set, not pixels.

## What happens if approved

The CTO scopes the build: `flameForState` gains the table above (one pure function, plus an approval input), `BarFlameBorder` takes a period and a depth instead of a boolean, the dot takes the flame's hue for mic states, and the retry event is a separate backend task.
