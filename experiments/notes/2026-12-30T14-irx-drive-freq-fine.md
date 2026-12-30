# Fine drive-frequency sweep around the 3-3.7 Hz resonance (follow-up to 3.5 Hz result)

Hypothesis: the 3.0-3.5 Hz gains under interference_relax are a smooth basin, so 3.3 and 3.7 Hz also land below the 2.0 Hz baseline (0.127).
Config: DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all, level 5, real sibling deps, no code changes. Runs are near-deterministic (3.3 Hz repeated: 0.076158 vs 0.076177).

| mode | DRIVE_FREQ_HZ | fitness | transfer | carrier_e | xi_v2 | magic_R | query_gravity |
|---|---|---|---|---|---|---|---|
| irx | 2.0 (baseline) | 0.1272 | 0.932 | 0.622 | 0.487 | 0.248 | 0.514 |
| irx | 3.0 | 0.1009 | 0.825 | 0.576 | 0.791 | 0.249 | 0.512 |
| irx | 3.3 | 0.0762 | 0.825 | 0.982 | 0.686 | 0.249 | 0.510 |
| irx | 3.5 | 0.0959 | 0.836 | 0.985 | 0.540 | 0.249 | 0.510 |
| irx | 3.7 | 0.0944 | 0.938 | 0.929 | 0.487 | 0.249 | 0.513 |
| unset | 3.3 | 0.2642 | 0.001 | 0.850 | 0.433 | 0.165 | 0.523 |

Result:
- Prediction holds for irx: 3.3 Hz is the best point in the log so far (fitness 0.076, -0.051 vs the 2.0 Hz irx baseline). 3.0-3.7 Hz all beat 2.0 Hz, so it looks like a band (not a single spike), with the minimum near 3.3 Hz. carrier_e is high (0.93-0.98) across 3.3-3.7; xi peaks at 3.0-3.3.
- Under DREAM_MODE unset, 3.3 Hz is far worse (0.264; transfer collapses to 0.001). The gain is specific to interference_relax and the default-mode optimum is not helped.
- R and query_gravity are flat again; the gain does not run through magic/gravity.

Caveats: single deterministic runs per point, so no seed variance is measured; the 2.5 Hz regression (0.159) next to 3.0 Hz shows the landscape is rough. Aliasing with dream-cycle sampling is the likely mechanism (8 Hz == 4 Hz earlier).

Decision: no code change. The default frequency stays at 2.0 pending a seed/corpus-variation check. Next: 3.2/3.4 refinement, A in {0.05, 0.15} at 3.3 Hz under irx, and check whether the band shifts with a different dream-cycle count.
