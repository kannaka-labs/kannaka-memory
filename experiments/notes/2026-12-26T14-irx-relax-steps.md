# interference_relax: relax_steps sweep (question 3)

Hypothesis: more relax steps (24, 32) raise xi while carrier_e and R stay high.
Config: DRIVE_A=0.1 DRIVE_TOP_FRAC=1.0 DRIVE_SCOPE=all DREAM_MODE=interference_relax, level 5, real sibling deps.
Method: a temporary `IRX_RELAX_STEPS` env override in stage_interference_relax (reverted, not committed). The default is 16.
The 16-step row is the 2026-12-25 result. Runs are deterministic, so I ran 1 trial per setting.

| relax_steps | fitness | transfer | carrier_e | xi_v2 | magic_R | query_gravity |
|---|---|---|---|---|---|---|
| 8 | 0.12620 | 0.9244 | 0.6369 | 0.4922 | 0.2435 | 0.5145 |
| 16 (default) | 0.12723 | 0.9321 | 0.6223 | 0.4869 | 0.2481 | 0.5143 |
| 24 | 0.13783 | 0.9445 | 0.5691 | 0.4394 | 0.2533 | 0.5143 |
| 32 | 0.13751 | 0.9431 | 0.5788 | 0.4378 | 0.2607 | 0.5154 |

Result: the prediction fails. More steps lower xi (0.487 -> 0.44) and carrier_e (0.622 -> 0.57) and worsen fitness by about 0.010. R rises slightly (0.248 -> 0.261), so there is a weak R up, xi down trend. Fewer steps (8) are marginally better, by 0.001 fitness, which is under the 0.005 threshold and unconfirmed.
Transfer rises with steps but not enough to offset the xi and carrier_e loss.

Decision: no code change kept. Relax_steps stays at 16. The optimum is flat between 8 and 16. Next: K-sweep for default mode, and alpha_base under interference_relax.
