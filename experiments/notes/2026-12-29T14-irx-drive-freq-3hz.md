# Drive frequency 2.5-8 Hz under interference_relax (question 6, continued)

Hypothesis: the 4 Hz gain seen yesterday continues at higher frequency; 8 Hz lowers fitness further.
Config: DREAM_MODE=interference_relax DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all, level 5, real sibling deps, no code changes. 1 trial each (runs are deterministic).

| DRIVE_FREQ_HZ | fitness | transfer | carrier_e | xi_v2 | magic_R | query_gravity |
|---|---|---|---|---|---|---|
| 2.0 (baseline) | 0.12723 | 0.9321 | 0.6223 | 0.4869 | 0.2481 | 0.5143 |
| 2.5 | 0.15939 | 0.8308 | 0.6557 | 0.3427 | 0.2473 | 0.5216 |
| 3.0 | 0.10091 | 0.8251 | 0.5757 | 0.7908 | 0.2486 | 0.5120 |
| 3.5 | 0.09591 | 0.8364 | 0.9851 | 0.5402 | 0.2486 | 0.5104 |
| 4.0 | 0.12342 | 0.9563 | 0.6111 | 0.4869 | 0.2488 | 0.5187 |
| 8.0 | 0.12344 | 0.9563 | 0.6111 | 0.4869 | 0.2488 | 0.5187 |

Result: the prediction fails. 8 Hz is identical to 4 Hz, which suggests aliasing against the dream-cycle sampling (frequencies at or above 4 Hz collapse to the same effective drive). Below that the landscape is non-monotonic and resonant:
- 3.0 Hz: xi_v2 jumps to 0.79 (baseline 0.49), fitness -0.026.
- 3.5 Hz: carrier_e jumps to 0.985, fitness -0.031, the best irx result in the log.
- 2.5 Hz: fitness +0.032 (worse), xi falls to 0.34.
R and query_gravity barely move (0.247-0.249, 0.510-0.522), so the effect is not working through the magic/gravity axes.

Caveat: runs are deterministic, so these are single points, not 3-trial averages. Narrow resonances like this can be seed or configuration artifacts rather than robust gains. The 2.5 to 3.5 swing of 0.06 fitness between neighbours says the metric is sensitive here.

Decision: no code change; the default frequency stays at 2.0. 3.5 Hz clears the 0.005 threshold, but it needs a robustness check before the default moves. Next: sweep 3.1-3.9 Hz in 0.1 steps, and test 3.5 Hz at different drive amplitudes and under DREAM_MODE unset.
