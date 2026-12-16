# 2026-12-16T14 — New harness baseline recharacterization (ages + destructive_penalty)

## Context

This is the first autoresearch fire since the December 2026 harness overhaul. Two
critical commits since the last fire (Sep 7, 2026):

- `ea2c094` research(L5): base corpus is now 30 days old, each dream cycle ages memories
  by one day. Before this, every memory was age=0, so `protect_established` never
  activated during consolidation. All prior results were measured against a broken
  harness where destructive dampening was always applied to everything.
- `c40ca3f` research(L5): destructive_penalty=0.40 landed; kept changes that cannot be
  pushed now fail the run.

The Sep 7 "no new hypothesis" closure was correct for the broken harness. The entire
parameter landscape is now different.

## Hypothesis

The new harness requires a fresh baseline characterization. All six research questions
are re-open pending re-measurement.

## Trials run (5 total)

| trial | DRIVE_A | notes                        | fitness  | transfer_score | xi    | carrier_e | R     |
|-------|---------|------------------------------|----------|----------------|-------|-----------|-------|
| 1     | 0.1     | default baseline             | 0.276031 | 0.0908         | 0.436 | 0.592     | 0.165 |
| 2     | 0.1     | default baseline repeat      | 0.276140 | 0.0908         | 0.436 | 0.592     | 0.165 |
| 3     | 0.1     | default + B_primed/B_naive   | 0.276018 | 0.0908         | 0.436 | 0.592     | 0.165 |
| 4     | 0.2     | higher drive hypothesis      | 0.277101 | 0.0854         | 0.409 | 0.631     | 0.165 |
| 5     | 0.0     | drive role characterization  | 0.290487 | 0.0000         | 0.376 | 0.681     | 0.165 |

DREAM_MODE unset, DRIVE_SCOPE=all for all trials.

## Key findings

**New baseline: fitness ~0.276** (3-run avg: 0.276063). This is not comparable to the
old ~0.018 — that was under the broken harness where protection never fired.

**Dominant bottleneck: transfer_score = 0.091**, contributing 0.136 out of 0.276 total
fitness (0.15 × (1 − 0.091) = 0.1364). Previously this metric was 0.938 under the
broken harness.

**transfer_score decomposition:**
- fitness_B_primed = 0.078345 (primed with corpus A, 30-day established memories)
- fitness_B_naive = 0.086173 (B dreamed in isolation, age=0)
- transfer_score = 1 - 0.078345/0.086173 = 0.091
- The gap is small: only 9% improvement from priming.

**Drive is essential but bounded:**
- DRIVE_A=0.0: transfer_score = 0.000 (primed pass 0.102 > naive 0.086 — priming HURTS
  without drive). The drive is what enables A to help B at all.
- DRIVE_A=0.1: best transfer_score (0.091)
- DRIVE_A=0.2: transfer_score 0.085, xi 0.409 — worse on both axes
- Conclusion: DRIVE_A=0.1 remains optimal for transfer; higher drive amplification hurts
  xi without improving transfer.

**xi_robustness_v2 collapsed: ~0.44** (was ~0.97 under broken harness). The adversarial
xi test now operates against properly protected established memories, which changes the
consolidation dynamics in the xi chain evaluation.

**magic_proxy_phase_R = 0.165** across all configurations. Very low and constant. This
may indicate the dream under the new harness reaches lower R (less phase synchrony) than
the old harness.

**query_gravity ≈ 0.52** — stays just above 0.5 (attention-as-gravity working marginally).

## Comparison to baseline reference in prompt

The prompt stated a 3-run avg fitness ≈ 0.18 (old optimum, broken harness). That figure
is obsolete. New floor is ~0.276, dominated by transfer_score = 0.091 and xi = 0.44.

## Decision: no code changes kept

DRIVE_A=0.1 DRIVE_SCOPE=all DREAM_MODE unset is still the operational optimum — the
same configuration as before, now measured correctly.

No improvement achieved relative to the new baseline (0.276 is the floor as found, no
trial beat it). TSV rows appended for all 5 trials.

## Open questions for next fire

1. **xi recovery**: why did xi collapse from 0.97 to 0.44? Is there a K-sweep or
   chain_depth configuration that recovers xi under the new harness? (K=1.0 was optimal
   before — retest under new harness.)
2. **transfer_score structure**: fitness_B_naive = 0.086173 is deterministic (identical
   across all 5 runs). What is limiting B_primed from getting much lower than 0.078?
3. **R stuck at 0.165**: magic_proxy_phase_R is constant and very low. Under the broken
   harness R was 0.355. The age-based protection changes the dream end-state.
4. **Activity modulation knob**: commit `a0e9629` adds coupling_gain, damping_gain,
   phase_perturbation to the medium — not yet exposed to the L5 harness, but could open
   new axes once plumbed.
