# 05 — KRN (KASCADE Reward Node) experimental implementation, with M-7 slot ownership

Written 2026-12-10 ~11:35 UTC at closeout. Standalone: a new agent needs only this file and the repository.

## Assignment
Build and qualify the KRN mechanism (8% block-reward allocation to one lottery-selected eligible node after reward unit 1,500) as an **unwired, experimental reference model**, then, only after owner approval, wire it behind the disabled finite-emission gate. Includes M-7 (unique reward-slot ownership), which the KRN reward-state function depends on.

## Repository and visibility
`DeepFriedBlockchains/KascadeNetwork` (**public**, CI free). Nothing here is confidential.

## PRs (all draft, all based on #173 `feat/phase6-finite-emission-correction-20261210` @ `bbae567`)
| PR | Branch @ head | Content | Evidence |
|---|---|---|---|
| #173 | `feat/phase6-finite-emission-correction-20261210` @ `bbae567` | Gates finite 29B schedule + approved split (**disabled**) | see PR |
| **#174** | `docs/phase6-krn-selection-design-20261210` @ `d32fbd9` | `docs/development/KRN_SELECTION_DESIGN.md` (spec §9 prerequisite) + `KRN_DESIGN_REVIEW_2026-12-10.md`; decisions C1, L1–L6, V1, R1, I1/I2, S1, Q1, O1, E1, M1 | docs only, `[skip ci]` |
| **#176** | `feat/phase6-reward-slot-ownership-model-20261210` @ `0a71b3e` | M-7: `consensus/src/processes/reward_slot_ownership.rs` (std-only, **not** in `processes/mod.rs`), doc `PHASE6_REWARD_SLOT_OWNERSHIP_2026-12-10.md` | `rustc --edition 2024 --test`: 8 passed; CI run 48508121028 success (file not compiled by crate) |
| **#177** | `experimental/krn-reference-model-20261210` @ `6de0bb4` | `consensus/src/processes/krn.rs` (std-only, unwired), reconciled with K-1..K-7; replaces lost unpushed commit `e118661` | `rustc --edition 2024 --test` 24 passed (debug + `-O`); 11 selection vectors cross-checked with independent Python; CI run 48508259405 success (file not compiled by crate) |

No pending CI. No local-only work for this assignment.

## Owner decisions (see `docs/OWNER_DECISIONS.md` on `docs/owner-decision-register-20261210`)
- K-1: 30,000 KCADE collateral, ≤300 KRNs, 24 h activation, 7 d unbonding, 72 h qualification, ~30 min verification, 1 h grace, 24 h abandonment, **no slashing**, one winner per block takes the 8%.
- K-2: reward units 1–1,500 pay no KRN and never latch Standard Mode.
- K-3: 14-day minimum commitment **removed**.
- K-4: approved lifecycle/ordering/identity direction for isolated implementation (activation then qualification; grace from last heartbeat; abandoned KRNs requalify without second activation delay and lose queue priority; FIFO by longest continuous qualified service; one ticket each; dedicated bond outputs + registration payload; domain-separated collateral-outpoint ids; independent service key; shared reward scripts allowed; canonical byte ordering).
- K-5: signed heartbeats = key liveness only; never call it proof of peer service.
- K-6: DAA-score timing experimental; **measure drift under hashrate change** before final approval.
- K-7: historical-block lottery entropy experimental; slot ownership, snapshot depth, grinding/withholding and winner-mapping security must be validated before activation.
- M-7: prioritize unique rewarded-slot ownership; prove competing blocks, duplicate DAA scores, reorgs, pruning and replay cannot violate 29B. The 35-year curve remains pending separate approval.
- Reward split (master spec): 90/10 to reward unit 1,500, then 90/8 KRN/2.

## Unresolved owner decisions
- #174 options not superseded by K-rulings: C1 clock, V1 liveness proof form, R1 registration format, S1 snapshot depth, E1 seed, M1 winner mapping.
- M-7 slot rule (#176) itself: approval pending; whether the activation base owns slot 0; ordinal → timeline mapping at 5 BPS.
- Production id hash (`krn.rs` uses a **placeholder FNV** with no security claim; must become `kaspa-hashes` with an approved domain tag).

## Known gaps
Registration/bond payload format; heartbeat signature verification; per-block persistence of registry and Standard Mode flag; K-6 drift measurement (use #162 difficulty fixtures); K-7 grinding/withholding analysis; no node-level (real GHOSTDAG) tests; no independent review of the KRN state machine; forged `issued` counters for M-7 need H-2 authentication (package 04).

## Reproduce
```
git fetch origin experimental/krn-reference-model-20261210 && git checkout FETCH_HEAD
rustc --edition 2024 --test consensus/src/processes/krn.rs -o /tmp/krn && /tmp/krn          # expect 24 passed
rustc --edition 2024 --test -O consensus/src/processes/krn.rs -o /tmp/krnO && /tmp/krnO
git fetch origin feat/phase6-reward-slot-ownership-model-20261210 && git checkout FETCH_HEAD
rustc --edition 2024 --test consensus/src/processes/reward_slot_ownership.rs -o /tmp/m7 && /tmp/m7   # expect 8 passed
```

## Next tasks (priority order)
1. Independent (non-author) review of `krn.rs` and `reward_slot_ownership.rs` state machines against K-1..K-7 and M-7.
2. Get owner rulings on the open #174 options and the M-7 rule; update `KRN_SELECTION_DESIGN.md` to the rulings.
3. K-6 DAA-drift measurement under hashrate swings (pure model on #162 fixtures).
4. Replace placeholder id hash with `kaspa-hashes` + domain tag (needs approved tag).
5. Only after approval: register modules behind the **disabled** finite-emission gate, add `krn_`/`m7_` tests to the focused finite-emission CI step, then real-node tests (pruning, fresh pruned import, reorg across pruning boundary, restart).

## Dependencies
#173 (gate) → #176 (M-7) → #177 (KRN reward state takes `reward_unit` from M-7) ; issuance authentication of slot counters → package 04 (H-2). Do not wire KRN before M-7 is approved.

## Acceptance criteria
Model tests + independent cross-implementation vectors pass; owner rulings recorded; drift measured; independent review closed; after wiring, full kaspa-consensus suite and CI green with the gate disabled by default; 29B cap provably preserved.

## Prohibited
Merging #173/#174/#176/#177; enabling finite emission or KRN in any network; changing the 29B cap, 21B/8B split, 90/10 or 90/8/2 split or genesis; adding slashing; describing heartbeats as proof of service; force-push.

## Continuation prompt (copy-ready)
> You are continuing the KASCADE KRN assignment in `DeepFriedBlockchains/KascadeNetwork`. Read `handoffs/2026-12-10/05_KRN_IMPLEMENTATION.md` on branch `docs/owner-decision-register-20261210` and `docs/OWNER_DECISIONS.md` (K-1..K-7, M-7). The work is three draft PRs on top of #173: design #174, M-7 slot-ownership model #176 (`0a71b3e`) and KRN reference model #177 (`6de0bb4`); all are unwired and must stay so. Reproduce the model tests with the rustc commands in the package, then work the "Next tasks" list in order: independent review, owner rulings on open #174/M-7 options (ask, do not assume), K-6 drift measurement, then replacing the placeholder id hash. Do not wire anything into consensus or enable any gate without explicit owner approval; never merge, never change monetary parameters, never force-push. Report exact commits and test counts, and distinguish model evidence from node or CI evidence.
