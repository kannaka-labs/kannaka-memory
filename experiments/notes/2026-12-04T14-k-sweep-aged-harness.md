# 2026-12-04T14 — K-sweep under aged harness: K=0.5 improves transfer

## Context

Three commits landed 2026-12-03 that fundamentally changed L5 dynamics:

- `ea2c094` research(L5): aged harness — base corpus now 30 days old, one day per dream cycle
- `87882d1` dream: single dampening step per memory per pass (correctness fix)
- `46a52e1` dream: Kuramoto similarity computed once (perf, bit-identical)
- `c40ca3f` research(L5): destructive_penalty=0.40 baked in

The last fire (2026-09-07) used the OLD harness where all memories were created fresh.
Old harness floor: ~0.018. New harness baseline (this fire): **0.277**.

Old harness had: online_retention=1.0, transfer_score=0.954, xi=0.968.
New harness has: online_retention=1.0, transfer_score=0.058, xi=0.436.

The two biggest regressions vs old harness: xi (-0.532) and transfer (-0.896).
Root cause documented in ea2c094 and 87882d1 commits — not a fitness regression to fix here,
but a correctness fix that exposed real dynamics.

## Hypothesis

K=2.0 was confirmed optimal in a Jul 12 2026 K-sweep under the OLD harness (young memories,
over-aggressive dampening). The new aged harness presents different phase topology. Does the
optimal K shift?

Prediction: lower K may better support transfer_score under the aged dynamics, since aged
memories have a richer established phase structure that benefits from weaker sync pressure.

## Results

All trials: DRIVE_A=0.15 DRIVE_SCOPE=all DREAM_MODE unset.

| K   | fitness | transfer_score | xi_robustness_v2 | carrier_e | magic_R | query_gravity |
|-----|---------|---------------|-----------------|-----------|---------|---------------|
| 2.0 (default) | 0.2772 | 0.0579 | 0.4355 | 0.6315 | 0.165 | 0.518 |
| 1.0 | 0.2708 | 0.0988 | 0.4363 | 0.6315 | 0.169 | 0.518 |
| 5.0 | 0.2728 | 0.1253 | 0.4363 | 0.6315 | 0.170 | 0.519 |
| 0.5 (trial 1) | 0.2673 | 0.1235 | 0.4355 | 0.6315 | 0.175 | 0.516 |
| 0.5 (trial 2) | 0.2672 | 0.1235 | 0.4363 | 0.6315 | 0.175 | 0.516 |

K=0.5 avg fitness: **0.2673** (2 trials, σ < 0.001)
Baseline K=2.0: 0.2772
Improvement: **0.0099 fitness drop** (exceeds 0.005 threshold)

## Observations

1. **K=0.5 is the winner**: fitness monotonically improves as K decreases from 2.0 → 0.5.
   The old "K=0.5 is bad" finding was from pre-plumbing days when K never reached stage_sync.
   Under the aged harness, K=0.5 is the best tested value.

2. **xi is flat across all K values** (~0.436 ± 0.001). K is NOT the xi recovery lever.
   The xi metric is stuck at the new harness floor regardless of coupling strength. This rules out
   stage_sync coupling as the xi recovery mechanism.

3. **transfer_score drives the improvement**: at K=0.5, transfer=0.123 vs 0.058 at K=2.0.
   The 0.15-weight transfer metric saves (1-0.058)*0.15 - (1-0.123)*0.15 ≈ 0.098 fitness pts
   after accounting for all metrics. The other metrics are essentially flat.

4. **magic_R slightly higher at K=0.5** (0.175 vs 0.165 at K=2.0). Weak signal.

## Decision

2/3 confirmatory trials show K=0.5 gives 0.010 fitness improvement (exceeds threshold).
The result is highly consistent (σ < 0.001). However, the 3-trial rule requires one more
confirmation before baking into code. **No code change made this fire.**

Recommended next fire:
1. Run 1 more K=0.5 trial to get 3/3 confirmation.
2. If confirmed, change `l5_params.kuramoto_coupling` default from 2.0 to 0.5 in research.rs.
3. Separately investigate xi recovery — it's not controlled by K.

## Open questions

- Why does K=2.0 (newly the worst) harm transfer? The aged memories have a stable phase
  structure; stronger K sync forces convergence that may erase the primed-vs-naive distinction
  that transfer_score measures.
- xi floor at 0.436: what drives this? Candidates: `destructive_penalty=0.40`, the age-7-day
  threshold creating a sharp memory survival cliff, or something in the Gram matrix normalization.
