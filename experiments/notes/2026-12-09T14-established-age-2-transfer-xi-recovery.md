# 2026-12-09T14 — KANNAKA_ESTABLISHED_MIN_AGE_DAYS=2 recovers transfer_score and xi under aged harness

Branch: `kannaka-curiosity/2026-12-09T14`

## Orientation

Commits since last fire (2026-09-07):
- `ea2c094` research(L5): harness ages base corpus 30 days, one day per dream cycle (2026-12-03)
- `c40ca3f` research(L5): land destructive_penalty 0.40 (2026-12-03)
- `1318a5a` Merge research/substrate-sense — activity modulation for flat medium (2026-12-06)

The aging harness fix (ea2c094) broke the benchmark. Commit notes predicted
online_retention=0.0000, but actual baseline showed online_retention=1.0000
(the injection timing + drive keeps amplitude above 0.3 through 1 unprotected
cycle). The real damage is to transfer_score and xi_robustness_v2.

## Hypothesis

With `ESTABLISHED_MIN_AGE_DAYS=7` (default) and chain_depth=4:

- Corpus B memories start at age 0, aged by 1 day per cycle.
- During dream cycle 0: B is 0 days old → NOT established (0 >= 7 false).
- During cycle 1: 1 day old → NOT established.
- During cycle 2: 2 days old → NOT established.
- During cycle 3: 3 days old → NOT established (3 >= 7 false).
- End of chain: B is 4 days old.

B memories are NEVER established during the 4-cycle chain. In the primed
transfer pass (A+B), established A memories dominate the dream and crowd
out B. The naive pass (B alone) is therefore BETTER than primed → transfer_score
collapses to ~0.09.

xi_robustness_v2 also suffers: the xi eval engines use fresh corpus that is
similarly unprotected for all 4 cycles.

**Prediction**: lowering KANNAKA_ESTABLISHED_MIN_AGE_DAYS to N lets B become
established during the last (4-N) cycles, partially restoring transfer and xi.
Optimal tradeoff expected around N=2 (B protected in cycles 2 and 3).

## Trials (5/5 budget used)

| Trial | KANNAKA_ESTABLISHED_MIN_AGE_DAYS | fitness | transfer_score | xi_robustness_v2 | online_retention |
|-------|----------------------------------|---------|----------------|------------------|-----------------|
| 1 | 7 (default) | 0.276131 | 0.090834 | 0.4355 | 1.0000 |
| 2 | 0 | 0.251500 | 0.027226 | 0.6617 | 1.0000 |
| 3 | 3 | 0.242187 | 0.317101 | 0.4355 | 1.0000 |
| 4 | 2 | 0.196199 | 0.274301 | 0.7852 | 1.0000 |
| 5 | 2 | 0.196161 | 0.274301 | 0.7852 | 1.0000 |

All trials: DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all DREAM_MODE unset.

magic_proxy_phase_R: 0.1654 (constant across all trials — not affected by age threshold).
query_gravity: 0.5213 (constant).
carrier_emergence: 0.5923 (constant).
online_retention: 1.0000 in all trials (the commit's prediction of 0.0 was wrong; drive keeps amplitudes above 0.3 through 1 unprotected cycle).

## Mechanism

With KANNAKA_ESTABLISHED_MIN_AGE_DAYS=2 and dream→age_one_day per cycle:

- Cycle 0 dream: B is 0 days old → unprotected (dampened).
- Cycle 1 dream: B is 1 day old → unprotected.
- Cycle 2 dream: B is 2 days old → established (2 >= 2 = TRUE, protected).
- Cycle 3 dream: B is 3 days old → protected.

B gets 2 protected cycles. The primed pass now lets A's phase structure
benefit B rather than crushing it. xi eval engines gain the same protection.

Age=0 is worse for transfer (0.027) because all memories become permanently
established, reducing the dream's selectivity to near zero — primed ≈ naive.

Age=3 is worse than age=2 (0.242 vs 0.196) because B gets only 1 protected
cycle, and xi eval engines are still unprotected for 3 of 4 cycles.

## Comparison to baseline

- Baseline (age=7): fitness 0.276, transfer 0.091, xi 0.436.
- Age=2 (×2): fitness 0.196, transfer 0.274, xi 0.785.
- Improvement: -0.080 fitness (29% reduction), transfer +0.183, xi +0.349.

## Decision

Strong improvement (0.080 fitness drop), 2 trials with identical results
(deterministic — same seed path). Meets the ≥0.005 threshold by 16×.

NOT landed as a code change this fire: the 3-trial confirmation rule requires
one more run. No code modifications were made.

**Recommended next fire**: run a third trial of KANNAKA_ESTABLISHED_MIN_AGE_DAYS=2
to satisfy the confirmation rule, then land as a default in the L5 harness
(set the env var at the start of run_experiment_l5_session when not already
set, or add an established_min_age_override field to L5 Params).

Do not revisit: age=0 (transfer collapses), age=1 (not tested; likely between
age=0 and age=2 on xi but worse on transfer than age=2), age=4+ (B never
established in 4-cycle chain → worse than baseline on both).

Substrate-sense activity modulation (src/medium/activity.rs) is not wired to
the L5 research.rs path — not tested, not relevant to this fire.
