# Phase 6 — Reward-slot ownership model (M-7), 2026-12-10

Status: **pure unwired reference model. The slot rule is PENDING OWNER APPROVAL.** Nothing is
registered in `consensus/src/processes/mod.rs` or consulted by coinbase. The emission curve (M-5)
is untouched: the schedule is an injected `subsidy(slot)` function.

Code: `consensus/src/processes/reward_slot_ownership.rs` (std-only).

## Problem

`finite_emission::reward_slot` (#173) uses `daa_score - activation_daa_score`. Parallel blocks share
DAA scores and merges skip scores, so two blocks can both claim one slot and issuance is not bounded
by the schedule total. `m7_daa_score_mapping_double_pays_counterexample` shows the case.

## Proposed rule: mergeset-blue ordinal

A selected-chain block `C` with selected parent `P` pays the blues of its mergeset in canonical order
(selected parent first). The `i`-th paid blue owns slot `counter(P) + i`;
`counter(C) = counter(P) + |mergeset_blues(C)|`. Red blocks own no slot.

`counter` equals blue score measured from the activation base, which every header already commits
and GHOSTDAG already validates. Because mergesets partition each selected chain's past, on any chain:
every slot has one owner, owned slots are the contiguous prefix `0..counter(tip)`, and issuance is
`sum(subsidy(s), s < counter(tip))` ≤ schedule total for any schedule and any reorg.

## Alternatives

| Rule | Unique | Trade-off |
| --- | --- | --- |
| Mergeset-blue ordinal (proposed) | yes | Reuses committed blue score; emission tracks blue-block rate. |
| One slot per chain block | yes | Emission tracks chain-block rate: silently slows the schedule at 5 BPS. |
| DAA score + first-claimant registry | yes | Extra consensus state, order-dependent ties, harder reorg proof. |
| DAA score, reds excluded | **no** | Parallel blues still double-pay. |

## Local evidence (`rustc --edition 2024 --test`, 8/8 pass)

`m7_real_cap_fits_u64`, `m7_daa_score_mapping_double_pays_counterexample`,
`m7_random_dags_every_tip_unique_slots_and_bounded` (120 random DAGs × every tip),
`m7_reorg_between_competing_tips_never_exceeds_schedule`,
`m7_pruning_resume_and_restart_equal_full_replay`, `m7_forged_pruning_state_is_rejected_by_commitment`,
`m7_ledger_replay_is_idempotent_and_order_independent`, `m7_saturation_exact_at_final_slot`.
The model uses a simplified k-cluster coloring; the invariants depend only on the mergeset partition.
This is model evidence, not node evidence.

## Open items / remaining integration

1. Owner approval of the rule; whether the activation base owns slot 0; ordinal-to-timeline mapping at 5 BPS (interacts with M-5).
2. Consensus wiring behind the disabled `finite_emission` gate: coinbase must pay exactly the per-blue subsidies of `counter(P)..counter(C)`.
3. Storage of `(counter, issued)` with the pruning-point issuance carrier (#175). The blue-score commitment catches a forged `counter`, but **not** a forged `issued`; that needs H-2 authentication.
4. Real-node tests: pruning, fresh pruned import, reorg across the pruning boundary, restart, using actual GHOSTDAG.
