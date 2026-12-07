# 2026-12-07T14 — K=5.0 optimal post-prune-fix dynamics

## Context

This fire is the first autoresearch run since 2026-09-07. Since then, three major Dec-3
commits fundamentally changed L5 dynamics:

- **87882d1** (prune fix): one dampening step per memory per pass, not one per destructive
  pair. The old per-pair stepping was making dreams catastrophically aggressive (5 pairs →
  amplitude × 0.116). Now each memory takes amplitude × 0.60 at most per dream cycle.
- **ea2c094** (harness ages): base corpus is now 30 days old; each dream cycle ages
  memories by one day. Without this, all memories were "new" and therefore always
  unprotected, making online_retention=0.
- **c40ca3f** (penalty 0.40): destructive_penalty raised 0.35→0.40, measured over ten
  Sundays by the cron on old code. That measurement is obsolete.

The old notes' "all levers exhausted" verdict was based on the buggy-prune dynamics and
is inapplicable to the current code.

## New baseline (K=2.0, default after Dec-3 commits)

```
fitness:              0.276007
transfer_score:       0.090834
phase_coherence:      0.4356
consciousness:        0.9021
carrier_emergence:    0.5923
xi_robustness_v2:     0.4363
online_retention:     1.0000
magic_proxy_phase_R:  0.1654
query_gravity:        0.5213
```

This is a 15× fitness regression from the old 0.016-0.019 cron floor. The old floor was
an artifact of the buggy prune that over-destroyed memories and happened to produce good
metrics. online_retention is now 1.0 (correctly measuring that memories survive).

## Hypothesis

The K=2.0 optimum was established July 12 2026 under buggy per-pair prune dynamics.
Under the fixed gentle-prune dynamics, more memories survive the dream, requiring
stronger Kuramoto coupling to create phase coherence for the B_primed vs B_naive
transfer distinction. Test K=5.0.

**Prediction**: transfer_score improves, some metric tradeoff expected.

## Results (5 cargo runs total)

| run | KURAMOTO | DREAM_GRAVITY | fitness | transfer | xi | consciousness | query_gravity |
|-----|----------|---------------|---------|----------|----|---------------|---------------|
| 1 | 2.0 (baseline) | 0.35 | 0.276007 | 0.090834 | 0.4363 | 0.9021 | 0.5213 |
| 2 | 2.0 | 0.70 | 0.293573 | 0.060094 | 0.3762 | 0.9017 | 0.5947 |
| 3 | 5.0 | 0.35 | 0.266186 | 0.195450 | 0.4363 | 0.7364 | 0.5212 |
| 4 | 5.0 | 0.35 | 0.266184 | 0.195450 | 0.4363 | 0.7364 | 0.5212 |
| 5 | 5.0 | 0.35 | 0.266310 | 0.195450 | 0.4355 | 0.7364 | 0.5212 |

Run 2 (DREAM_GRAVITY=0.70) was rejected — stronger gravity made transfer worse.

## 3-trial confirmation (K=5.0)

Avg fitness: (0.266186 + 0.266184 + 0.266310) / 3 = **0.26626**

Baseline: 0.276007. Improvement: **0.00975 > 0.005 threshold**. ✓ Kept.

Tradeoffs:
- transfer_score: 0.090 → 0.195 (+117%)
- consciousness: 0.9021 → 0.7364 (−18%)
- phase_coherence: 0.4356 → 0.3914 (−10%)
- xi_robustness_v2: 0.4363 → 0.4363 (unchanged)
- carrier_emergence: 0.5923 → 0.5923 (unchanged)
- online_retention: 1.0000 → 1.0000 (unchanged)

Net fitness gain is real: +0.00975. The consciousness and phase_coherence regressions are
outweighed by the transfer improvement (weight 0.15 vs 0.10).

## Code change

`src/bin/research.rs`: K default updated from 2.0 to 5.0 in L5 code path.

## Broader context

The Dec-3 changes reset the fitness landscape. Prior "closed" research questions should
all be considered re-opened. Key items for future fires:

- Drive frequency (default is now 0.5 Hz since Jun 2026; re-verify with new dynamics)
- DREAM_GRAVITY sweep (0.35 was calibrated for buggy prune; may need re-tuning)
- K-sweep beyond 5.0 (K=7.0 may further improve transfer at cost of consciousness)
- destructive_penalty (c40ca3f's 0.40 measurement was on old code; may need re-sweep)
- xi path: xi=0.4363 is much worse than old 0.9678; root cause is changed A-dream structure

## Decision

K=5.0 kept. research.rs updated. TSV rows appended (5 rows from this fire).
