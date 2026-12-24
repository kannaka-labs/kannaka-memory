# 2026-12-24T14 — Re-baseline (1 trial)

Sibling-dep layout OK (real deps, no stubs). The 2026-12-22 note suggested re-baselining first, so this fire ran one trial and nothing else.

Config: DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all, DREAM_MODE unset, level 5, current master (0478928).

| metric | value |
|---|---|
| fitness | 0.2757 |
| transfer_score | 0.0941 |
| carrier_emergence | 0.5923 |
| carrier_bimodal | 0.5610 |
| xi_robustness_v2 | 0.4355 |
| magic_proxy_phase_R | 0.1654 |
| query_gravity | 0.5213 |

Comparison: the 0.18 baseline quoted in the fire prompt is ~0.10 lower. The 0.018 floor in the 2026-09-07 note is far lower again. R fell from ~0.355 to 0.165, and query_gravity rose from ~0.46 to 0.52. The recent dream commits (stage clock, one dampening step per memory, destructive_penalty 0.40, harness ages, similarity caching) probably moved the operating point. Other env settings used for the earlier TSV rows were not reconstructed, so the two may not be comparable. This is a single trial, so noise is not characterised.

Decision: no code changes, no hypothesis tested. Suggested next fire: run 2 more baseline trials to confirm 0.276 and see whether the 0.18 baseline needs resetting, then a K-sweep.
