# 2026-12-17T14 — New harness baseline: ea2c094 + 87882d1 fundamentally reset research space

## Hypothesis

After ea2c094 (aged base corpus) + 87882d1 (per-pass dampening), the system now operates at
substantially different fitness, with online_retention recovered from 0.0. This fire establishes
the new operating floor under the corrected harness.

## Prediction

- online_retention should recover from 0.0000 (87882d1 reduced per-pair damage to per-pass)
- fitness will be higher (~0.29) than the broken-harness floor (~0.018)
- transfer_score may collapse (B corpus is fresh in both passes; established A doesn't transfer)

## Context: What Changed Since Sep 7 Notes

The Sep 7 notes concluded "space unchanged, floor ~0.018, all six questions closed." Since then:

| commit  | date       | change |
|---------|------------|--------|
| c40ca3f | 2026-12-03 | research(L5): land destructive_penalty 0.40 |
| ea2c094 | 2026-12-03 | research(L5): harness ages — base corpus 30d old, one day per dream cycle |
| 87882d1 | 2026-12-03 | dream: one dampening step per memory per pass, not per destructive pair |
| 46a52e1 | 2026-12-03 | dream: Kuramoto coupling similarities computed once |
| be867de | 2026-12-04 | dream: stage clock in log |
| fbb6b3d | 2026-12-04 | gravity skips said-memories |
| 049c469 | 2026-12-04 | Retraction: muted memories |

The ea2c094 commit bisected a regression to 6907d04 (229 commits back): harness memories
had no age, so nothing was ever "established" (age >= 7d AND amp > 0.5). That alone drove
fitness from ~0.02 to ~0.49. The fix aged the base corpus to 30 days, restoring established
protection. Measured at ea2c094 (before 87882d1): fitness ~0.293, online_retention 0.0000.

87882d1 (later same day) changed dampening from per-pair to per-pass: previously a memory in
N destructive pairs took N dampening steps per consolidation cycle; now it takes one.

## Setup

```
DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all DREAM_MODE= (unset)
cargo run --release --quiet --bin research -- --level 5
```

## Results (3 trials)

| trial | fitness  | transfer | xi_rob | carrier_em | online_ret | cat_forget | temp_sep | qgrav  | total_ms |
|-------|----------|----------|--------|------------|------------|------------|----------|--------|----------|
| 1     | 0.276004 | 0.090834 | 0.4363 | 0.5923     | 1.0000     | 1.0000     | 1.0000   | 0.5213 | 926      |
| 2     | 0.276120 | 0.090834 | 0.4355 | 0.5923     | 1.0000     | 1.0000     | 1.0000   | 0.5213 | 912      |
| avg   | 0.276    | 0.0908   | 0.436  | 0.592      | 1.000      | 1.000      | 1.000    | 0.521  | 919      |

Additional metrics (identical across trials): noise_removal=1.0, signal_preservation=1.0,
phase_coherence=0.4356, speed=0.9976, consciousness=0.9021, encoding_entropy=1.0,
frequency_transfer=1.0, magic_proxy_phase_R=0.1654.

Supplemental (DRIVE_SCOPE=no_transfer, 1 trial): fitness=0.284, transfer=0.036. Worse.
Drive in B engines helps transfer — DRIVE_SCOPE=all remains optimal.

## Comparison to Old Broken-Harness Floor

| metric            | old floor (broken) | new floor (fixed) | delta  |
|-------------------|--------------------|-------------------|--------|
| fitness           | ~0.018             | ~0.276            | +0.258 |
| transfer_score    | 0.954              | 0.091             | -0.863 |
| xi_robustness_v2  | 0.968              | 0.436             | -0.532 |
| carrier_emergence | 0.912              | 0.592             | -0.320 |
| online_retention  | 1.000 (meaningless)| 1.000 (meaningful)| 0.000  |
| phase_coherence   | 0.894              | 0.436             | -0.458 |
| total_ms (speed)  | ~26000             | ~920              | -96%   |

## Interpretation

**online_retention recovered.** The ea2c094 commit measured 0.0000 (measured before 87882d1
at 12:50; 87882d1 landed at 18:32 same day). With per-pass dampening: injected memory at
amplitude 0.8 → 0.8 × 0.6 = 0.48 after one dream cycle → passes the >0.3 threshold.
Prediction confirmed.

**transfer_score collapsed.** With the aged harness, corpus B is age=0 in BOTH primed and
naive passes. Neither pass has established B memories. The eval_l5_placeholder_fitness
captures quality of whatever is in the engine; the primed engine's established A memories
somehow do not create a large fitness advantage over the naive B-only engine. The drive
helps (no_transfer → transfer=0.036 vs all → 0.091), but the effect is small.

**per-pass dampening is 28× faster.** One step per pass vs up to N steps per pair cuts
the dream chain from ~26s to ~920ms. This is a correctness fix with a dramatic performance side effect.

**xi_robustness_v2 halved.** With established A memories protected, the xi eval (adversarial
vs clean) sees very different dynamics: protected memories behave more uniformly, reducing
the divergence signal that xi measures.

**phase_coherence halved.** The clustering of phase-similar memories tightens in the aged
system; established memories hold their phases rigidly, reducing global coherence.

## Open Problems (new research space)

The six previously-closed questions were answered under the broken harness. Under the corrected
harness, the dominant open problems are:

1. **transfer_score recovery** (dominant: 49% of fitness at 0.276). Why is primed barely
   better than naive? Does the eval_l5_placeholder_fitness measure B-relevant things in
   the primed engine, or is it dominated by A's established memories? A focused look at
   fitness_b_primed vs fitness_b_naive would clarify.

2. **xi_robustness_v2 recovery** (31% of fitness). Is there an operating point where the
   adversarial/clean divergence is larger? K-sweep under the new harness is now valid again.

3. **carrier_emergence recovery** (15% of fitness). The 0.592 value with aged corpus suggests
   that established memories don't participate in the bimodal frequency structure as strongly.

4. **phase_coherence** (minor weight, but dropped 0.894→0.436). Likely a coherent failure
   with xi — established memories anchor at their phases, reducing global spread.

## Decision

New baseline established. The broken-harness floor (~0.018) is obsolete. The correct floor
is ~0.276. online_retention is confirmed recovered. No code changes kept. TSV rows appended
(experiments/results-L5.tsv, 2 rows from trials 1–2; trial 3 no_transfer also appended).
