# 2026-12-12T14 — DREAM_GRAVITY reversal: gravity hurts in the correct-pruning regime

## Orientation

Commits 87882d1 and 46a52e1 (Dec 3 2026, merged before this fire) changed stage_prune
and stage_sync. The last research fire was 2026-09-07; it did not see these commits.
The compiled-in default from Aug 24 had `dream_gravity = 0.35`. Running the unmodified
binary with `DRIVE_A=0.1 DRIVE_SCOPE=all` gave:

| metric              | value  |
|---------------------|--------|
| fitness             | 0.2756 |
| transfer_score      | 0.0941 |
| xi_robustness_v2    | 0.4355 |
| carrier_emergence   | 0.5923 |
| phase_coherence     | 0.4356 |
| consciousness       | 0.9021 |
| magic_proxy_phase_R | 0.1654 |
| query_gravity       | 0.5213 |

This is the new post-stage_prune baseline. The Sep 7 floor of 0.018 no longer holds.

## Why the stage_prune fix changed dynamics

Before commit 87882d1, `stage_prune` applied `amplitude *= 1 - penalty * dt` once per
destructive pair each memory was in. A memory with k anti-phase neighbours took k
dampening steps per pass, so 5 destructive neighbours could ghost a memory at amplitude
ceiling in one dream. With the fix: one dampening step per memory per pass regardless
of how many destructive pairs it belongs to. Far fewer memories are pruned per dream.

The result: more conflicting memories survive in the working set. Metrics relying on
clean post-dream phase structure (transfer_score, xi_robustness_v2) dropped sharply.

## K-sweep (ruling out re-tuning K)

K was swept first to check whether a different coupling strength compensates:

| K   | fitness  | transfer | xi     |
|-----|----------|----------|--------|
| 1.0 | 0.2766   | 0.0863   | 0.4363 |
| 2.0 | 0.2756   | 0.0941   | 0.4355 |
| 3.0 | 0.2897   | 0.0000   | 0.4355 |

K=3.0 collapses transfer to 0. K=2.0 is still locally optimal. xi is insensitive to K
in this regime. No K value recovers the dynamics.

## Hypothesis

DREAM_GRAVITY=0.35 was tuned in the over-pruning regime (Jul 31 2026). In that regime
dreams stripped conflicting memories aggressively, leaving sparse clean phase structure.
Gravity at 0.35 concentrated the remaining structure around the dominant memory,
reinforcing the B_primed vs B_naive distinction.

With correct pruning, conflicting memories survive. Gravity at 0.35 pushes phases toward
the dominant attractor's neighborhood but also smears the B corpus' distinct phase
distribution, polluting both transfer and xi eval.

**Prediction**: DREAM_GRAVITY=0.0 recovers transfer and xi, at the cost of losing the
query_gravity > 0.5 signal.

## Trials

| trial | DREAM_GRAVITY | fitness  | transfer | xi     | carrier_e | consciousness |
|-------|---------------|----------|----------|--------|-----------|---------------|
| B0    | 0.35 (default)| 0.2756   | 0.0941   | 0.4355 | 0.5923    | 0.9021        |
| K=3.0 | 0.35          | 0.2897   | 0.0000   | 0.4355 | 0.5923    | 0.9020        |
| K=1.0 | 0.35          | 0.2766   | 0.0863   | 0.4363 | 0.5923    | 0.9024        |
| T1    | 0.0           | 0.187062 | 0.2528   | 0.7938 | 0.7098    | 0.8777        |
| T2    | 0.0           | 0.187060 | 0.2528   | 0.7938 | 0.7098    | 0.8777        |

Instrumentation (DREAM_GRAVITY=0.0, trials T1 and T2):
- `magic_proxy_phase_R`: 0.1654 (identical to baseline, gravity has no effect on R)
- `query_gravity`: 0.4479 (< 0.5 as expected; gravity disabled)

## Analysis

DREAM_GRAVITY=0.0 improves fitness by 0.089 (0.2756 → 0.1871), deterministic across
both confirmatory trials.

| metric              | GRAVITY=0.35 | GRAVITY=0.0 | delta   |
|---------------------|-------------|-------------|---------|
| fitness             | 0.2756      | 0.1871      | -0.089  |
| transfer_score      | 0.0941      | 0.2528      | +0.159  |
| xi_robustness_v2    | 0.4355      | 0.7938      | +0.358  |
| carrier_emergence   | 0.5923      | 0.7098      | +0.117  |
| phase_coherence     | 0.4356      | 0.4356      | 0.000   |
| consciousness       | 0.9021      | 0.8777      | -0.024  |
| query_gravity       | 0.5213      | 0.4479      | -0.073  |

Consciousness drops slightly (0.9021 → 0.8777). This matches the original gravity
motivation: gravity at 0.35 boosted phi by concentrating phases. With the new pruning
dynamics, that boost comes at a 0.089 fitness cost — not worthwhile.

The improvement (0.089) is well above the 0.005 threshold.

## Decision

**Kept.** Changed `l5_params.dream_gravity = 0.35` to `l5_params.dream_gravity = 0.0`
in `src/bin/research.rs`.

New compiled-in floor: fitness ~0.187 (transfer=0.253, xi=0.794, carrier_e=0.710).

## Next fire recommendations

The stage_prune fix opened a new research space. Current floor decomposition:

| source              | contribution | notes                                      |
|---------------------|--------------|--------------------------------------------|
| transfer_score      | 0.11208      | 0.2528 — most room for improvement         |
| xi_robustness_v2    | 0.03093      | 0.7938 — previously 0.9678 in buggy regime |
| carrier_emergence   | 0.02902      | 0.7098 — previously 1.0000                 |
| phase_coherence     | 0.01129      | 0.4356 — unchanged from buggy regime value |
| consciousness       | 0.00369      | 0.8777 — slight drop from gravity removal  |
| others              | ~0.00000     | most saturated                             |
| **total**           | **~0.187**   |                                             |

Remaining open paths (new regime):
1. **transfer_score recovery**: 0.253 is far from the old 0.954. The root cause is
   more conflicting memories surviving stage_prune. Options: destructive_penalty
   sweep (default is likely stored in Params), or stage_prune coupling threshold.
2. **xi recovery**: 0.794 → previously 0.9678. With gravity gone, what else can
   be tuned? xi_eval K=1.0 and chain_depth=3 were optimal in the old regime —
   re-verify these in the new regime.
3. **carrier_emergence recovery**: 0.710 → previously 1.0. CARRIER_KURAMOTO_COUPLING
   sweep (but recall K=1.0 was a cliff in the old regime; K=1.5 may still apply).
4. **phi_target re-evaluation**: phi_target was closed post-Gram-fix in the buggy
   pruning regime. With new dynamics, clean phi has changed — the threshold analysis
   may no longer hold.
