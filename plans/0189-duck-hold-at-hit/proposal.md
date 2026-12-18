# 0189 proposal: hold the duck gain until the hit

## Goal

A sidechain duck should leave the ducked orbit at full level between one recovery and the next
hit. Today, when the recovery ends before the next hit, the gain slides down across the whole gap
instead. A kick-ducked sub bass then swells after each kick and fades to nothing before the next
one, so it sounds staccato where it should pump.

Andrew heard it in tnk's `imerion-placement`. The same slide is in every tnk song that ducks with a
gap after the recovery: `imerion`, `imerion-midnight` and `khizan-boss`.

## Cause

`offlineDuck` (`src/lib/audio/offline.ts`) schedules each duck as `cancelAndHoldAtTime(t)`, then a
ramp to the ducked value at `t + onset` and a ramp back to 1 at `t + onset + attack`. Web Audio
inserts a hold only when a ramp spans `t`. When the previous recovery has already ended, nothing
lies after `t`, so the cancel does nothing. The new fall then starts from the last event, the end
of that recovery, and runs all the way to `t + onset`.

The Rust engine's `Orbit::duck` (`crates/strudeland-engine/src/orbit.rs`) ports `offlineDuck` call
for call, so it does the same. The engine micro case `duck-gap-ramp` recorded the slide as the
intended behaviour, and the Chromium refs and the goldens encoded it.

The first duck after a pause had the same flaw: its fall ran from the pause frame to `t`.

## Target

Real-time superdough is the parity target. Its `Orbit.duck` callback
(`vendor/strudel/packages/superdough/superdoughoutput.mjs`, `duck`) runs
`cancelScheduledValues(now)` and then `setValueAtTime(currVal, now)` before the ramps. The fall
starts at the hit, or about 10 ms before it in real time. The legacy tnk offline renderer
(`shared/music/render-offline.html`, its duck patch) also starts the fall at the hit, so the slide
came only from the offline patch in this repo.

`offlineDuck`'s fallback branch, for browsers without `cancelAndHoldAtTime`, already called
`setValueAtTime(held, t)`. The branch Chromium takes skipped it.

## Change

1. `offlineDuck`: after the cancel, in both branches, call `setValueAtTime(held, t)`. `held` is the
   curve model's value at `t`, which the model already assumed was held there.
2. `Orbit::duck`: the same call (`set_value_at_time`) after `cancel_and_hold_at_time`.
3. Docs: the `offlineDuck` comment, the `Orbit::duck` and module comments, the engine README's duck
   line, and the `duck-gap-ramp` micro case's description.

When a duck lands inside an earlier recovery, the cancel still inserts its hold event, and the set
then pins the same value from the JS curve model. The micro case `duck-cancel-hold` covers this,
and the engine still matches Chromium there.

## Evidence

A real Chromium `OfflineAudioContext` (Playwright's build), with kicks every 0.5 s, onset 0.001,
attack 0.15 and depth 1. Gain after a kick:

| after the kick | 0 ms | 20 | 100 | 150 | 200 | 320 | 480 | 499 |
|---|---|---|---|---|---|---|---|---|
| `cancelAndHoldAtTime` alone | 0.010 | 0.018 | 0.209 | 0.970 | 0.525 | 0.108 | 0.013 | 0.010 |
| with `setValueAtTime(held, t)` | 1.000 | 0.018 | 0.209 | 0.970 | 1.000 | 1.000 | 1.000 | 1.000 |

The legacy tnk renderer on the same bass (the duck-on render's level over the duck-off render's,
averaged over beats): 0.012 at the kick, 0.229 at 100 ms, 1.0 from 150 ms to the next kick. The
engine before the fix rose to about 1.0 at 150 ms and fell back to about 0.01 by the next kick.

## Tests and regenerated data

- Rust: `duck_holds_unity_between_a_finished_recovery_and_the_next_hit` (orbit). The tests that
  pinned the old event lists now pin the hold at `t`: `duck_first_call_pins_the_hold_at_t`, the
  duck error tests, and the render tests for the pause frame, job order and a throwing duck.
- TS: `tests/render-offline.test.ts` checks the pinned hold after a finished recovery, and
  `tests/engine-vectors.test.ts` checks four calls per duck.
- `bun run engine:vectors --write`: only `duck-gain-at.json` changes.
- `bun run engine:refs --write`: the six duck micro cases and the `duck`, `fx-native` and
  `late-feedback` fixture refs change. Nothing else.
- `bun run render:check duck fx-native late-feedback --update-goldens`: the goldens of the three
  fixtures that duck.

## Out of scope

- Re-rendering the tnk songs. The tnk side does that with the CLI built from this change.
- The real-time callback's early start (about 10 ms before `t`) and its jitter. Offline keeps the
  fall at `t`, as before.
- Live playback on superdough. It runs the original callback, which never had the slide. Live
  playback on the Rust engine shares `Orbit::duck` and is fixed with it.

## Risks

Every song that ducks with a gap after the recovery gets louder between hits, as written. Renders
already shipped from Strudeland change when they are rendered again.
