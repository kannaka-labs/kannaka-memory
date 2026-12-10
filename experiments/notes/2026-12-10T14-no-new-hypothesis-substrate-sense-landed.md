# 2026-12-10T14 — No new hypothesis: substrate-sense landed, L5 space unchanged

No trials run; no TSV rows appended.

## Orientation

Current compiled-in floor: fitness ~0.018 (xi=0.9678).

## Commits since last fire (2026-09-07)

Nineteen commits merged since last fire. Research-relevant review:

- **research/substrate-sense** (1318a5a, a0e9629): adds `ActivityModulation` to the
  flat medium's `apply_dynamics` with knobs `coupling_gain`, `damping_gain`,
  `phase_perturbation`. Not reachable from L5: the benchmark uses `TestMedium` (an
  in-memory HashMap backend), which does not call `apply_dynamics`. No new L5 lever.
- **dream callosal / said-memories** (73bfdef, 919be70): skip post-particle callosal
  coupling under belief phase; wave/merge stages skip said-memories. Both gated on
  `KANNAKA_BELIEF_PHASE=1` or `is_said()` — L5 corpus sets neither. No effect on L5
  dynamics.
- **Retraction, restore-rows, auth fixes, releases**: no consolidation.rs changes.

None of the post-9/7 commits touch the L5 code paths in `src/bin/research.rs` or
`src/consolidation.rs`.

## Research question status (all closed as of 2026-08-28)

| question | status |
|---|---|
| 1. 3-run interference_relax characterization | Closed Aug 1: xi collapses to 0.220 |
| 2. K-sweep under fixed plumbing | Closed Aug 1: K=2.0 optimal |
| 3. interference_relax + xi recovery (relax_steps) | Closed Jun 5: relax_steps=16 kills carrier_e |
| 4. R-xi correlation at stage_sync | Closed Aug 1: no R variation |
| 5. Φ ↔ R relationship | Closed Aug 1: magic_R=0.608 constant |
| 6. Drive frequency variants | Closed Jun 6: 2 Hz optimal |

Additional closed levers: phi_target decoupling (regression), xi_eval depth=4 at K=3.0,
CARRIER_KURAMOTO_COUPLING=1.0 (carrier_e cliff), stage_sync dt=0.03 (destructive).

## Decision

Space unchanged. Floor at ~0.018. No trials. No code changes.
