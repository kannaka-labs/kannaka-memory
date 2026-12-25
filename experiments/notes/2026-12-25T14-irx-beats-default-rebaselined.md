# interference_relax vs default at re-baselined operating point

Hypothesis: after the 2026-12 dream changes, DREAM_MODE=interference_relax may now beat the default (question 1).
Config: DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all, level 5, real sibling deps, no code changes.

| mode | fitness | transfer | carrier_e | xi_v2 | magic_R | query_gravity |
|---|---|---|---|---|---|---|
| unset (x2) | 0.27566 / 0.27564 | 0.0941 | 0.5923 | 0.4355 | 0.1654 | 0.5213 |
| interference_relax (x2) | 0.12723 / 0.12722 | 0.9321 | 0.6223 | 0.4869 | 0.2481 | 0.5143 |

Runs are deterministic (repeat trials agree to ~1e-5), so they confirm the 2026-12-24 baseline of 0.2757 but add no variance information.
The gain is mostly transfer_score (0.094 -> 0.932). xi and carrier_e also rise slightly and R rises, while query_gravity is about unchanged.
The old 0.18 baseline is stale: the current default is 0.276.

Decision: no code changed, and interference_relax is not made the default here. It beats the default by about 0.148 fitness, far over the 0.005 threshold. Whether to flip the default is a maintainer call, since it changes dream behaviour. Next: K-sweep and relax_steps under interference_relax, and check whether the 0.018 floor in older notes was transfer-driven.
