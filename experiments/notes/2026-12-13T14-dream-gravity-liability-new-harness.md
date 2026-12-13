# 2026-12-13T14 — DREAM_GRAVITY=0.35 is a liability on the new harness

**Result: strong single-trial signal (Δfitness −0.084). Needs 3-trial confirmation before landing.**

## Orientation

The December 2026 commits reset the L5 operating space:
- `ea2c094` (Dec 3): corpus aging — base corpus 30 days old, one day per dream cycle
- `c40ca3f` (Dec 3): destructive_penalty 0.35 → 0.40 (confirmed cron benefit, landed)
- `87882d1` (Dec 3): one dampening step per memory per pass, not per pair (bug fix)
- `73bfdef` (Dec 4): skip post-particle callosal coupling under belief phase
- `049c469` (Dec 4): retraction feature (muted memories)

No L5 runs had been recorded since these changes. The TSV still shows the old operating point (~0.018 fitness) which was from the broken un-aged harness.

New compiled-in defaults: DRIVE_A=0.15, DRIVE_FREQ_HZ=0.5, DREAM_GRAVITY=0.35 (l5_params hard-coded).

## Five trials

### Trial 1 — Baseline (DRIVE_A=0.15 DRIVE_SCOPE=all DREAM_GRAVITY=0.35)
fitness=0.270191, transfer_score=0.104, carrier_emergence=0.6315, xi_robustness_v2=0.436, magic_proxy_phase_R=0.165, query_gravity=0.518

Dominant costs: transfer (0.134 of 0.270 total = 50%), xi (0.085 = 31%), carrier (0.037 = 14%).
magic_proxy_phase_R=0.165 is much lower than old harness ~0.355.

### Trial 2 — DRIVE_A=0.2 (test: higher amplitude → more R → better xi)
fitness=0.277, transfer_score=0.085, carrier_emergence=0.631, xi_robustness_v2=0.408, magic_proxy_phase_R=0.165, query_gravity=0.514

**Refuted.** R is LOCKED at 0.165 regardless of DRIVE_A. Higher amplitude hurts transfer and xi. R is not drive-amplitude-sensitive under the new harness.

### Trial 3 — DRIVE_SCOPE=no_transfer (test: B-pass isolation improves transfer)
fitness=0.286, transfer_score=0.001, carrier_emergence=0.631, xi_robustness_v2=0.436, magic_proxy_phase_R=0.165, query_gravity=0.518

**Refuted.** Drive in B passes is REQUIRED for transfer. Without it, B_primed loses its advantage over B_naive entirely (transfer collapses to 0.1%). The drive amplifies established A memories, pulling phase-similar B memories into constructive interference.

### Trial 4 — DRIVE_A=0.1 (test: transfer optimum shifted from 0.15 → 0.1)
fitness=0.276, transfer_score=0.091, carrier_emergence=0.592, xi_robustness_v2=0.436, magic_proxy_phase_R=0.165, query_gravity=0.521

**Refuted.** DRIVE_A=0.15 remains optimal. Lower drive also hurts carrier_emergence (0.592 vs 0.632). Drive sweep: A=0.1 (0.276) < A=0.2 (0.277) < A=0.15 (0.270). 0.15 is the minimum.

### Trial 5 — DREAM_GRAVITY=0.0 (env override; test: gravity suppresses xi under new harness)
fitness=**0.186**, transfer_score=**0.313**, carrier_emergence=0.622, xi_robustness_v2=**0.794**, magic_proxy_phase_R=0.165, query_gravity=0.444

**Strong positive signal.** Δfitness = −0.084 (31% improvement from baseline 0.270).

## Summary table

| Setting | fitness | transfer | xi | carrier_e | magic_R | query_g |
|---------|---------|----------|-----|-----------|---------|---------|
| A=0.15, G=0.35 (baseline) | 0.270 | 0.104 | 0.436 | 0.631 | 0.165 | 0.518 |
| A=0.20, G=0.35 | 0.277 | 0.085 | 0.408 | 0.631 | 0.165 | 0.514 |
| A=0.15, no_transfer | 0.286 | 0.001 | 0.436 | 0.631 | 0.165 | 0.518 |
| A=0.10, G=0.35 | 0.276 | 0.091 | 0.436 | 0.592 | 0.165 | 0.521 |
| A=0.15, G=0.00 | **0.186** | **0.313** | **0.794** | 0.622 | 0.165 | 0.444 |

## Why gravity hurts the new system

Under the **old harness** (un-aged corpus, catastrophic pruning):
- Memories were catastrophically wiped out every dream
- Gravity at 0.35 protected high-amplitude memories by biasing phase dynamics toward them
- Gravity was NECESSARY to get any signal — Jul 31 2026 confirmation was real in that regime

Under the **new harness** (aged corpus, fixed single-step pruning):
- Memories survive well (online_retention=1.0, catastrophic_forgetting=1.0)
- Gravity biases the dream toward the phase-neighborhood of the dominant A-corpus memory
- This creates a predictable attractor that the adversary (xi eval) can target, destroying xi
- It also causes B memories to collapse toward A's dominant structure, reducing B_primed's advantage over B_naive

With gravity OFF, the dream runs the standard Kuramoto phase dynamics without an external bias, producing diverse natural attractors that are harder to attack and more useful as transfer templates.

## Structural observation: magic_proxy_phase_R locked at 0.1654

R=0.1654 is constant across ALL five trials regardless of DRIVE_A, DRIVE_SCOPE, or DREAM_GRAVITY. This means:
- R is determined by the base Kuramoto architecture (K=3.0, dt=0.05, 50 steps) + initial phase distribution
- R=0.165 on new harness vs ~0.355 on old harness — the difference is structural (corpus aging, pruning dynamics)
- R is NOT the lever for improving xi or transfer

The xi improvement under DREAM_GRAVITY=0.0 came through a different mechanism (attractor diversity), not through higher magic content.

## Decision

DREAM_GRAVITY=0.0 gives fitness 0.186 — a 0.084 drop (31%) against the new-harness baseline of 0.270. This exceeds the 0.005 threshold by 17×. However, this is a single-trial result. The next fire must run 3 confirmation trials at DREAM_GRAVITY=0.0 before landing the code change.

**Next fire: 3 confirmation trials at DRIVE_A=0.15 DRIVE_SCOPE=all DREAM_GRAVITY=0.0 to verify 0.186 is stable. If confirmed, change l5_params.dream_gravity from 0.35 to 0.0.**

No code changes in this fire (single-trial, not confirmed).
