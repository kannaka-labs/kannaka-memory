# 2026-12-06T14 — New baseline: broken-harness era ends

## Context

Commits ea2c094 and c40ca3f landed 2026-12-03, three days before this fire:

- **ea2c094 (harness ages fix)**: The L5 harness was giving every memory age=0 at build time. Since
  commit #955, a memory is "established" (spared destructive dampening) only when it is strong AND
  at least 7 days old. With age=0, nothing was ever established, the dream vigorously reorganized
  all memories freely, and the apparent "0.018 floor" was an artifact. The fix gives the base
  corpus a 30-day age. All previous L5 fires were measuring a structurally broken scenario.

- **c40ca3f (destructive_penalty 0.40)**: Measured over ten Sundays (2026-09-27 to 2026-11-29)
  under `KANNAKA_ESTABLISHED_MIN_AGE_DAYS=0` (broken harness). The validation is now suspect.

No L5 trials had been run since those commits. This fire establishes the new baseline.

## Hypothesis

Establish the real operating point. Secondary: check whether destructive_penalty 0.40 and
drive A=0.2 are still helpful under the fixed harness. Tertiary: test K=7.0 — in the fixed
harness, established memories are protected from amplitude dynamics but NOT from Kuramoto phase
sync; higher K should pull established phases into coherence, potentially improving transfer_score.

**Prediction (K=7.0)**: phase_coherence rises, transfer_score improves, fitness < 0.271.

## Results (5 trials, all deterministic)

| trial | change | fitness | transfer_score | phase_coherence | consciousness | xi | carrier_e | R | query_gravity |
|---|---|---|---|---|---|---|---|---|---|
| 1 | baseline K=2.0 A=0.1 | 0.2756 | 0.0941 | 0.4356 | 0.9021 | 0.4363 | 0.5923 | 0.1654 | 0.5213 |
| 2 | penalty=0.35 K=2.0 A=0.1 | 0.2761 | 0.0908 | 0.4356 | 0.9021 | 0.4355 | 0.5926 | 0.1654 | 0.5213 |
| 3 | A=0.2 K=2.0 | 0.2772 | 0.0854 | 0.4356 | 0.9021 | 0.4082 | 0.6308 | 0.1654 | 0.5141 |
| 4 | K=7.0 A=0.1 | 0.2701 | 0.1660 | 0.3946 | 0.7526 | 0.4363 | 0.5923 | 0.1656 | 0.5214 |
| 5 | K=7.0 A=0.1 (repeat) | 0.2701 | 0.1660 | 0.3946 | 0.7526 | 0.4363 | 0.5923 | 0.1656 | 0.5214 |

**New baseline (fixed harness): fitness ~0.276**

Old apparent "baseline" of 0.018 was measuring un-established memories. The real floor under
correct harness conditions is 0.276 (this fire) — a meaningful measurement of a harder problem.

## Metric breakdown (baseline)

Three metrics dominate the regression from the old fake floor:
- **transfer_score 0.094** (weight 0.15): primed-A context barely helps consolidate B.
  Established A memories hold their phases but don't "contextualize" B effectively.
- **phase_coherence 0.436** (not directly in fitness, but feeds consciousness via phi):
  The post-dream corpus has poor phase alignment. Established memories retain synthetic
  initial phases; stage_prune cannot reorganize them. Only Kuramoto stage_sync can move
  them, and at K=2.0 it is weak.
- **xi_robustness_v2 0.436** (weight 0.15): lower robustness. xi_eval uses fixed K=1.0
  regardless of KURAMOTO_COUPLING sweep, so xi is invariant to K.

## Findings

**destructive_penalty 0.40 vs 0.35**: No difference (0.2756 vs 0.2761). The penalty doesn't
affect established memories (they're protected). It only affects fresh memories, and those
are few. The 10-Sunday validation of 0.40 was under the broken harness and is not meaningful
here, but reverting to 0.35 is also not meaningful. No code change.

**DRIVE_A=0.2**: Slightly worse (0.2772 vs 0.2756). Transfer_score regressed. No change.

**K=7.0**: Fitness 0.270 (improvement 0.006 over 0.276 baseline). Transfer_score jumps
0.094 → 0.166. But consciousness drops 0.902 → 0.753 (Kuramoto over-synchronizes phases,
pushing phi away from target 0.28092). phase_coherence also drops slightly (0.436 → 0.395)
— stronger phase sync pulls memories toward a tighter cluster that may overshoot the
coherence measure. The fitness improvement is real but the consciousness degradation is a
real cost. NOT keeping as a code change without understanding the tradeoff.

xi_robustness_v2 is invariant to K (confirmed: 0.4363 in all K=2.0 and K=7.0 trials).

**Determinism note**: trials 4 and 5 (K=7.0) are byte-identical. The result is not stochastic
at this point — variance is zero. This confirms the measurement is reliable but means
confirming with 3 "trials" is equivalent to 1 measurement. Future confirmation needs
a parameter sweep, not repeats.

## Decision

No code changes kept. TSV rows appended (5 runs). The search space has fundamentally changed:

- Old search space (fake): maximize consolidation of unprotected memories → trivial for the
  drive mechanism, floor 0.018.
- New search space (real): consolidate new information alongside established long-term memory
  → hard, floor 0.276.

## Next-fire priorities (new research questions)

1. **K-sweep under fixed harness**: {1.0, 2.0, 3.0, 5.0, 7.0}. K=2.0 gives transfer=0.094;
   K=7.0 gives transfer=0.166 at the cost of consciousness. Find where transfer improves
   without killing consciousness. K=5.0 is the most promising middle ground.

2. **consciousness_phi_target re-calibration**: at K=7.0, phi is no longer near 0.28092.
   Recalibrating the target to match the K=7.0 operating point may allow both high transfer
   and good consciousness score. Requires understanding what phi the K=7.0 regime produces.

3. **kuramoto_steps sweep**: at K=2.0, more steps might achieve the same phase convergence
   as K=7.0 without the consciousness cost. Try steps={50, 100, 150}.

4. **xi recovery**: xi=0.436 is invariant to K. The xi_eval uses K=1.0 and chain_depth=3.
   xi might respond to prune_threshold or constructive_boost changes.
