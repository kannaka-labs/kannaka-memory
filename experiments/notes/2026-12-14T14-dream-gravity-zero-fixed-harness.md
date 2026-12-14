# 2026-12-14T14 — DREAM_GRAVITY=0.0 recovers transfer and xi on fixed harness

## Context

Three commits landed since the last note (2026-09-07) changed the L5 harness substantially:

- **ea2c094** (2026-12-03): The harness had been broken since KANNAKA_ESTABLISHED_MIN_AGE_DAYS was
  introduced in production (~2026-09-13): memories were created at age 0 so established protection
  never fired. Fixed: base corpus A is now 30 days old, B is fresh, 1 day added per dream cycle.
  Post-fix fitness without other changes: ~0.293.

- **87882d1** (2026-12-03): stage_prune was taking one dampening step per *destructive pair* instead
  of one per memory. A memory with k anti-phase neighbors lost (1-penalty)^k amplitude per dream.
  Fixed to one step per memory. Post-fix fitness: ~0.278. online_retention recovered to 1.0.

The old "floor of ~0.018" was on a broken harness. All prior confirmed optima are invalid under the
fixed harness.

## Hypothesis

Under the fixed harness, DREAM_GRAVITY=0.35 is counter-productive. With corpus A fully established
(30 days old), the gravity pull at 0.35 locks phase-topology too strongly, forcing fresh B memories
into A's dominant attractor lane at priming-dream time. This likely hurts xi_robustness (by biasing
the phase distribution away from interference diversity) and may paradoxically hurt transfer_score
(by over-constraining B's interference pattern before it has settled).

**Prediction**: DREAM_GRAVITY=0.0 will recover transfer_score and xi_robustness substantially.
query_gravity metric will fall (as expected; gravity is off). Net fitness should improve.

## Results (5 trials total; 1 at each condition tested)

| condition                     | fitness | transfer_score | xi_robustness_v2 | carrier_emergence | magic_R | query_gravity | online_retention |
|-------------------------------|---------|----------------|------------------|-------------------|---------|---------------|-----------------|
| DRIVE_A=0.1 GRAVITY=0.35 (baseline) | 0.2761 | 0.0908 | 0.4355 | 0.5923 | 0.165 | 0.521 | 1.0000 |
| DRIVE_A=0.2 GRAVITY=0.35      | 0.2860 | 0.0270 | 0.4082 | 0.6308 | 0.165 | 0.514 | 1.0000 |
| DRIVE_A=0.1 GRAVITY=0.5       | 0.2868 | 0.0924 | 0.3762 | 0.5726 | 0.165 | 0.553 | 1.0000 |
| DRIVE_A=0.1 K=1.0 GRAVITY=0.35 | 0.2774 | 0.0818 | 0.4363 | 0.5923 | 0.169 | 0.521 | 1.0000 |
| **DRIVE_A=0.1 GRAVITY=0.0**   | **0.1873** | **0.2526** | **0.7926** | **0.7098** | 0.165 | 0.448 | 1.0000 |

DREAM_MODE was unset for all trials. DREAM_GRAVITY was set via env var (overrides compiled-in 0.35).

## Observations

- Gravity increase (0.35 → 0.5) consistently hurt xi and overall fitness; suggests gravity is a drag
  on xi_robustness under the fixed harness.
- Higher DRIVE_A (0.2) hurt transfer further; the optimal drive amplitude is not higher than 0.1.
- Lower K (1.0) had negligible effect; the coupling landscape is flat here.
- **DREAM_GRAVITY=0.0 is the standout result**: fitness 0.187 vs 0.276 baseline (Δ=-0.089).
  - transfer_score: 0.091 → 0.253 (3× improvement)
  - xi_robustness_v2: 0.436 → 0.793 (1.8× improvement)
  - carrier_emergence: 0.592 → 0.710 (improvement)
  - query_gravity drops from 0.521 → 0.448, as expected (gravity off, no attractor reinforcement)

## Why gravity may hurt under the fixed harness

Under the broken harness, all memories were age=0 and fresh — no memory was established. Stage_prune
was effectively a no-op for strong memories. The gravity pull at 0.35 helped distinguish B_primed
from B_naive because A's phase topology was available as a scaffold.

Under the fixed harness: A memories are 30 days old and established. Stage_prune works properly
(one step per memory). B memories are fresh and unprotected. The gravity pull reinforces A's dominant
attractor heavily, pulling phase distribution away from the flat/diverse geometry that xi requires.
With xi_robustness weighted 0.15 and transfer_score weighted 0.15, this penalty dominates.

At GRAVITY=0.0, there is no attractor forcing — each dream cycle consolidates independently,
preserving more phase diversity. transfer_score improves probably because the primed dream is
no longer competing with the gravity pull when B tries to settle.

## Decision

**Not landed** (only 1 trial at DREAM_GRAVITY=0.0; 3 needed for confirmation).

Recommended next fire: run 3 confirmatory trials at DRIVE_A=0.1 DRIVE_SCOPE=all DREAM_GRAVITY=0.0.
If avg fitness < 0.272 (baseline 0.276 minus 0.005 threshold) across 3 trials, update the
compiled-in default from 0.35 to 0.0:

```rust
// research.rs line ~3501
l5_params.dream_gravity = 0.0;
```

The improvement magnitude (0.187 vs 0.276, Δ=-0.089) makes this high-confidence pending confirmation.
No code changes made this fire; nothing to revert.
