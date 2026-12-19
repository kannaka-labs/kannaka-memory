# 2026-12-19T14 — Baseline shifted after harness-ages change; no new hypothesis

Sibling-dep layout OK (real deps, no stubs). Two trials run, no code changes.

| config | fitness | transfer | carrier_e | xi_v2 | magic_R | query_gravity |
|---|---|---|---|---|---|---|
| DRIVE_A=0.1 TOP_FRAC=1.0 SCOPE=all, DREAM_MODE unset | 0.276 | 0.091 | 0.592 | 0.436 | 0.165 | 0.521 |
| compiled-in defaults (no env) | 0.270 | 0.104 | 0.632 | 0.436 | 0.165 | 0.518 |

Observations:
- The last recorded floor (~0.018, xi 0.968) is not reproduced at HEAD. Likely cause: ea2c094 (harness ages: 30-day-old base corpus, one day per dream cycle) and dream-stage changes (#1208, #1209) altered the L5 dynamics. Old TSV rows and the old 0.18 baseline are not comparable to HEAD.
- The old env-var optimum is no worse than defaults within noise, so it is not the cause of the gap.
- magic_R fell to 0.165 (was ~0.355) and xi to 0.436; query_gravity is slightly above 0.5.

Decision: no code change. Next fire should re-establish a 3-run baseline at HEAD (and check whether the 0.018 rows came from a different harness revision) before testing any K-sweep or relax_steps hypothesis.
