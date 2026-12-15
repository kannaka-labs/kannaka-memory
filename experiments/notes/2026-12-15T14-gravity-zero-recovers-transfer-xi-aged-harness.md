# 2026-12-15T14 — DREAM_GRAVITY=0.0 recovers transfer+xi under aged harness

## Hypothesis

`DREAM_GRAVITY=0.35` was confirmed optimal Jul 31 2026 under the _fresh_ corpus harness.
Commit `ea2c094` (Dec 3 2026) aged the base corpus to 30 days and fixed dampening (#1208),
producing a fundamentally different fitness landscape: transfer_score collapsed from ~0.938
to 0.090 and xi_robustness_v2 from ~0.955 to 0.436.

**Prediction**: with 30-day-old established memories, gravity over-reinforces the
highest-amplitude memory and reduces the primed/naive phase-space divergence that
transfer_score measures. Setting DREAM_GRAVITY=0.0 should recover both transfer and xi,
lowering fitness from the new harness baseline of ~0.276.

## Setup

- Branch: `kannaka-curiosity/2026-12-15T14-gravity-zero-aged-harness`
- Base config: `DRIVE_A=0.1 DRIVE_SCOPE=all DREAM_MODE=` (unset)
- Varied: `DREAM_GRAVITY` env (0.35 default vs 0.0)

## Results

| trial | DREAM_GRAVITY | fitness | transfer_score | xi_robustness_v2 | carrier_emergence | online_retention | magic_R | query_gravity |
|---|---|---|---|---|---|---|---|---|
| baseline | 0.35 (default) | 0.2760 | 0.0908 | 0.4363 | 0.5923 | 1.0000 | 0.1654 | 0.5213 |
| K=3.0 check | 0.35 | 0.2896 | 0.0000 | 0.4363 | 0.5923 | 1.0000 | 0.1657 | 0.5218 |
| hyp T1 | 0.0 | 0.1872 | 0.2528 | 0.7926 | 0.7098 | 1.0000 | 0.1654 | 0.4479 |
| hyp T2 | 0.0 | 0.1871 | 0.2526 | 0.7938 | 0.7098 | 1.0000 | 0.1654 | 0.4479 |
| hyp T3 | 0.0 | 0.1871 | 0.2526 | 0.7938 | 0.7098 | 1.0000 | 0.1654 | 0.4479 |

**3-trial avg DREAM_GRAVITY=0.0**: fitness=0.1871, transfer=0.2527, xi=0.7934, carrier=0.7098

## Comparison to baselines

| measure | old harness floor | new harness GRAVITY=0.35 | new harness GRAVITY=0.0 | Δ (0.35→0.0) |
|---|---|---|---|---|
| fitness | ~0.018 | 0.276 | 0.187 | -0.089 |
| transfer_score | ~0.938 | 0.090 | 0.253 | +0.163 |
| xi_robustness_v2 | ~0.955 | 0.436 | 0.793 | +0.357 |
| carrier_emergence | ~0.592 | 0.592 | 0.710 | +0.118 |
| online_retention | 1.000 | 1.000 | 1.000 | 0.000 |

## Mechanism

Under the fresh harness, gravity sharpened the primed-pass phase topology by pulling
phase-neighbors of the strongest memory together, amplifying the primed/naive distinction
(higher transfer). Under the aged harness, the strongest memory is _established_ (30 days
old, amplitude >> 0.5), so gravity concentrates reinforcement on memories that are already
at the amplitude ceiling — it narrows the effective phase diversity, reducing the information
difference between primed and naive passes. Without gravity, the dream's natural Kuramoto
relaxation spreads phase influence more evenly, maintaining diversity and improving both
transfer and xi.

## Decision

**Improvement confirmed**: 3-trial avg fitness=0.187, improvement 0.089 above new harness
baseline (0.276). DREAM_GRAVITY=0.0 kept. Default updated in `src/bin/research.rs:3501`.

query_gravity dropped from 0.521 to 0.448 (expected — gravity=0 means no associative
attractor pass, so the gravity metric naturally measures near-chance). This is consistent,
not a regression.

## Open questions from this fire

1. Can the new harness fitness floor go below 0.187? The old floor was 0.018. The gap is
   largely xi=0.793 (not yet 1.0) and transfer=0.253 (not yet 0.938). Both may respond to
   further tuning once the landscape is better characterized.
2. The K-sweep (K=3.0 collapsed transfer to 0.000) shows K=2.0 remains optimal in the new
   landscape. The transfer sensitivity to K is higher now than in the old harness.
3. magic_R=0.165 is much lower than the Aug 2026 baseline of ~0.355. The aged+dampened
   harness produces lower phase coherence at the Kuramoto level.
