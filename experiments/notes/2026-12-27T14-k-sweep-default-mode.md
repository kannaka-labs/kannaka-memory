# K-sweep under default dream mode (question 2/4)

Hypothesis: now that kuramoto_coupling reaches stage_sync, xi peaks at some K and R correlates with xi.
Config: KURAMOTO_COUPLING=K DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all DREAM_MODE unset, level 5, real sibling deps, no code changes. 1 trial each (runs are deterministic).

| K | fitness | transfer | carrier_e | xi_v2 | magic_R | query_gravity |
|---|---|---|---|---|---|---|
| 1.0 | 0.27667 | 0.0863 | 0.5923 | 0.4363 | 0.1686 | 0.5212 |
| 3.0 (default, 2026-12-25) | 0.27566 | 0.0941 | 0.5923 | 0.4355 | 0.1654 | 0.5213 |
| 5.0 | 0.26624 | 0.1955 | 0.5923 | 0.4363 | 0.1700 | 0.5212 |
| 7.0 | 0.27022 | 0.1660 | 0.5923 | 0.4355 | 0.1656 | 0.5214 |

Result: K moves only transfer_score (peak near K=5, fitness -0.0094 vs default). xi, carrier_e, R and query_gravity are flat (xi within 0.001, R within 0.004), so there is no R-xi correlation under stage_sync. K=5 passes the 0.005 threshold but the gain is far smaller than interference_relax (0.127), and the runs are deterministic so it isn't a 3-trial confirmation.

Decision: no code change. Default K left at 3.0. Next: K-sweep under interference_relax, and alpha_base there.
