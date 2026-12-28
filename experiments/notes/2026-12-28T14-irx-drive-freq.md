# Drive frequency variants under interference_relax (question 6)

Hypothesis: drive frequency matters under interference_relax; 0.5 Hz or 4 Hz moves fitness vs the 2 Hz baseline (0.12723).
Config: DREAM_MODE=interference_relax DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all, level 5, real sibling deps, no code changes. 1 trial each (runs are deterministic).

| DRIVE_FREQ_HZ | fitness | transfer | carrier_e | xi_v2 | magic_R | query_gravity |
|---|---|---|---|---|---|---|
| 0.5 | 0.12725 | 0.9321 | 0.6223 | 0.4869 | 0.2481 | 0.5143 |
| 2.0 (baseline) | 0.12723 | 0.9321 | 0.6223 | 0.4869 | 0.2481 | 0.5143 |
| 4.0 | 0.12342 | 0.9563 | 0.6111 | 0.4869 | 0.2488 | 0.5187 |

Result: 0.5 Hz is indistinguishable from 2 Hz. 4 Hz lifts transfer (0.932 -> 0.956) and costs a little carrier_e, for a net fitness change of -0.0038. That is below the 0.005 threshold. xi, R and query_gravity are unchanged.

Decision: no code change. Next: 8 Hz, then K-sweep and alpha_base under interference_relax.
