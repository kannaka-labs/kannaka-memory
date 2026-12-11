# 2026-12-11T14 — Ages harness + protect_established: regression mapped

## Hypothesis

The ea2c094 ages fix (30-day base corpus) + `protect_established: true` in
`run_l5_dream_chain` creates a regime where established base memories cannot be
pruned. Under the new one-step-per-pass dampening (87882d1), destructive pairs
involving protected memories are never resolved. This should collapse
transfer_score and xi_robustness_v2.

Prediction: setting `KANNAKA_ESTABLISHED_MIN_AGE_DAYS=100` (above the 30-day
corpus age) removes the protection, restoring dream pruning of base memories
and partially recovering fitness.

## Context

Since 2026-09-07 (last research fire: "all levers exhausted, floor ~0.018"),
three major changes landed that together fundamentally altered L5 dynamics:

| commit  | date       | change                                                 |
|---------|------------|--------------------------------------------------------|
| c40ca3f | 2026-12-03 | destructive_penalty 0.35 → 0.40                       |
| ea2c094 | 2026-12-03 | ages harness: base corpus 30 days old                  |
| 87882d1 | 2026-12-03 | dampening: one step per memory per pass, not per pair  |

The "0.018 floor" from Sep 2026 was measured under a BROKEN harness where all
memories were 0 days old and therefore never met the established threshold
(strong + >= 7 days). After the ages fix, 30-day base memories ARE established
and protected from pruning in the L5 dream chain (`protect_established: true`,
set at line ~1930 of research.rs).

## Trials (5 runs, within budget)

| trial | DRIVE_A | KANNAKA_ESTABLISHED_MIN_AGE_DAYS | KURAMOTO_COUPLING | fitness  | transfer | xi     | carrier |
|-------|---------|----------------------------------|-------------------|----------|----------|--------|---------|
| 1 (baseline) | 0.1 | 7 (default) | 2.0 | 0.2760 | 0.0908 | 0.4363 | 0.5923 |
| 2     | 0.1     | 100                              | 2.0               | 0.1857   | 0.2014   | 0.7104 | 0.9603 |
| 3     | 0.1     | 100                              | 1.0               | 0.2066   | 0.0571   | 0.7104 | 0.9603 |
| 4     | 0.1     | 100                              | 3.0               | 0.2110   | 0.0000   | 0.7104 | 0.9603 |
| 5 (confirm) | 0.1 | 100                         | 2.0               | 0.1857   | 0.2014   | 0.7104 | 0.9603 |

Runs 2 and 5 are deterministic (identical to 6 decimal places).

## Findings

**1. The old 0.018 floor is gone.** The current default operating point
(`DRIVE_A=0.1 DRIVE_SCOPE=all`) gives fitness 0.276. The old "0.018" was an
artifact of the broken zero-age harness; established protection was never
active, so the dream pruned freely. Under correct ages (30 days), protection
fires for all strong base memories, crippling dream reorganization.

**2. `KANNAKA_ESTABLISHED_MIN_AGE_DAYS=100` partially recovers.** Setting the
min-age threshold above the corpus age (30 days) removes the protection,
restoring 0.1857 fitness, 0.9603 carrier_emergence, and 0.7104
xi_robustness_v2. This is 0.090 better than the 0.276 baseline.

**3. K=2.0 remains optimal in both regimes.** K=1.0 hurts transfer (0.057 vs
0.201), K=3.0 kills transfer completely (0.000). The K=2.0 optimum from the
Jul 2026 K-sweep persists across the regime change.

**4. The 0.1857 ceiling itself reflects the new gentler dampening.** Even with
protection disabled, transfer_score is only 0.201 (was 0.954). The old per-pair
dampening gave up to 317 steps per memory in one pass; the new per-pass gives
exactly 1. With chain_depth=4 cycles, the total effective dampening is 4 steps
max. The old system could apply 100+ steps in 4 cycles.

## Causation diagram

```
ea2c094 (30-day base corpus)   87882d1 (1 step per pass, not per pair)
    ↓                               ↓
 all base memories             far fewer ghosts per cycle
 are established               → more destructive pairs survive
    ↓                               ↓
 protect_established=true       → primed engine A+B has unpruned
 in run_l5_dream_chain            A-B destructive pairs
    ↓                               ↓
 base memories immune          → fitness_B_primed ≈ fitness_B_naive
 from stage_prune               → transfer_score ≈ 0
```

## Decision

**No code change committed.** `KANNAKA_ESTABLISHED_MIN_AGE_DAYS=100` is a
diagnostic env-var finding, not a production-valid improvement. The 0.1857
fitness under it does not represent production dynamics (production uses 7-day
threshold, so 30-day memories ARE correctly protected).

The old "0.018 floor" was an artifact. The TRUE production-correct floor is
~0.276. The 0.1857 figure is a research bound that holds only when age
protection is weakened beyond the production setting.

## Open questions

- Should the L5 harness use `protect_established: false`? The ea2c094 commit
  argues `true` is correct. But dream optimization research benefits from an
  unprotected regime to find structural optima.
- Could a research-specific corpus age (e.g., 5 days: strong but not yet
  established) bridge production realism and research utility?
- With the gentler per-pass dampening, can anything other than more dream
  cycles (not currently env-var controlled in L5) recover the old 0.95 transfer?
