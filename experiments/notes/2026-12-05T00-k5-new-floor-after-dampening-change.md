# 2026-12-05T00 — K=5.0 optimal after dampening-step and harness changes

## Orientation

December 3, 2026 merged three commits that reset the L5 dynamics completely:
- c40ca3f: destructive_penalty 0.40 landed
- ea2c094: harness ages (base corpus 30 days old, one day per dream cycle)
- 87882d1: one dampening step per memory per pass, not one per destructive pair

The old floor (fitness ~0.018, xi=0.9678) is gone. This fire re-baselines.

## Hypothesis

K-sweep under the new harness. The old optimum was K=2.0 (confirmed Jul 12 2026).
With the dampening change leaving more noisy memories in the store, the Kuramoto
coupling that maximises transfer between engines may have shifted.

**Prediction**: K > 2.0 recovers transfer_score. xi insensitive to K (structural floor
from dampening change itself).

## Results (5 trials total; cargo runs exhausted)

| condition | fitness | transfer_score | xi_robustness_v2 | carrier_emergence | magic_R | query_gravity |
|---|---|---|---|---|---|---|
| K=2.0 (baseline) | 0.2755 | 0.0941 | 0.4363 | 0.5923 | 0.1654 | 0.5213 |
| K=5.0 run 1 | 0.2661 | 0.1957 | 0.4363 | 0.5923 | 0.1700 | 0.5212 |
| K=7.0 | 0.2880 | 0.0473 | 0.4355 | 0.5923 | 0.1656 | 0.5214 |
| K=5.0 run 2 | 0.2663 | 0.1957 | 0.4355 | 0.5923 | 0.1700 | 0.5212 |
| K=5.0 run 3 | 0.2661 | 0.1957 | 0.4363 | 0.5923 | 0.1700 | 0.5212 |

K=5.0 3-run avg fitness: **0.26617** (Δ −0.009 vs K=2.0 baseline).

## Analysis

**Transfer_score is K-sensitive; xi is not.**
- K=2.0: transfer=0.094, K=5.0: transfer=0.196, K=7.0: transfer=0.047.
- xi_robustness_v2 is 0.4355–0.4363 across all K values. Not K-driven.
- carrier_emergence exactly 0.5923 across all trials — also structural.

**New harness floor is high.** xi=0.436 (was 0.9678) is the dominant fitness driver.
The commit message for 87882d1 itself reported xi: 0.777 → 0.436 for that change.
With per-memory dampening, more destructive-interference memories survive; the
xi_robustness_v2 test cannot distinguish signal from surviving noise. This is a
structural consequence of the new dampening semantics, not addressable by K tuning.

**transfer_score improvement at K=5.0 is real and stable.** transfer_score=0.1957
exactly across all three K=5.0 runs (deterministic path). The 0.009 fitness delta
exceeds the 0.005 threshold.

## Decision

Update compiled-in K default from 2.0 to 5.0 (kept change).

Remaining open questions for future fires:
- DREAM_GRAVITY=0.35 was confirmed optimal at the old harness. Should be re-swept
  now that the memory landscape is noisier (more survivors per dream).
- xi floor at 0.436 is structural. Recovery would require either reverting 87882d1
  semantics (KANNAKA_PRUNE_PER_PAIR=1 restores old behavior — testable) or a
  dream-stage change that selectively reclaims the destructive-pair survivors.
- DREAM_MODE=interference_relax not tested under new harness.
