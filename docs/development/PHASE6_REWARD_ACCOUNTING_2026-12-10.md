# Phase 6 reward accounting under the finite-emission gate (M-7), 2026-12-10

Status: **isolated, not activated.** Owner update 2026-12-11: the three candidate rules (reds
mint nothing, one KRN lottery winner per reward block, unique blue-score slot mapping) are
approved for **isolated experimental implementation and qualification only**, not production
monetary-policy activation.

Original status line: **isolated, not activated.** Every network keeps `finite_emission = DISABLED`
(`activation_daa_score = None`). The slot rule, red-block rule, KRN-per-block rule and base-unit
rule below are **PENDING OWNER APPROVAL**. The 35-year curve (M-5) is not chosen or changed here;
the schedule is `emission_candidate::subsidy_kazmi` exactly as in #173.

Stacked on draft #176 (M-7 model) → #173 (gated finite emission and 90/10, 90/8/2 split).

## What this adds

1. `RewardSlotRule` in `FiniteEmissionParams`:
   - `DaaScore` — the original #173 mapping (`slot = daa_score - activation`). Kept as the
     default so existing configurations mean exactly what they meant before.
   - `MergesetBlueOrdinal { base_blue_score }` — the M-7 proposal from #176, now wired into the
     gated coinbase builder, settlement attribution and payload validation.
2. `consensus/src/processes/reward_accounting.rs`: ordinal → unit → slot → subsidy, and the
   effective reward map that settlement reconciliation uses.
3. `CoinbaseManager::expected_ordinal_coinbase` and `calc_payload_subsidy`.
4. Fix for a block-validity defect in the gated path (see Findings).

## Rule as implemented

- GHOSTDAG: `blue_score(C) = blue_score(SP) + |mergeset_blues(C)|`, selected parent first. The
  `i`-th mergeset blue of chain block `C` has ordinal `blue_score(C) - |mergeset_blues(C)| + i`.
  Along any selected chain these ordinals are exactly `0..blue_score(tip)`, each owned once.
- Reward unit = `ordinal - base_blue_score`. Units `<= 0` (the base/genesis block and anything
  before it) are unpaid. Schedule slot = `unit - 1`, so the whole 29B schedule is reachable.
- Each DAA blue is paid `subsidy_kazmi(slot)`; its miner share plus its own fees go to its own
  script (legacy layout). Payload subsidies of merged blocks are **ignored**.
- Units `1..=1500` are always Bootstrap (90% miner / 10% developer) per blue.
- After unit 1500 the mode comes from **one** `KrnRewardState` per settling chain block,
  evaluated at the highest unit that block settles: `NoneRegistered` → 90/10,
  `AllOffline` → 90/8 KCF/2, `Eligible(script)` → 90/8 KRN/2. Live state source is still
  `krn_reward_state_stub` (always `NoneRegistered`).
- Rounding (KASCADE-SPEC §5): `developer = floor(s*p/100)`, `krn_or_kcf = floor(s*8/100)`, miner
  gets the remainder. u128 intermediate, checked u64 accumulation, exact conservation.
- Red blocks own no slot and mint nothing. All red fees (DAA and non-DAA) go to the merging
  block's miner as one red-reward output, as before. Non-DAA blues consume their ordinal but are
  not paid (legacy skips them; can only under-issue).
- Output order: one output per DAA blue, red reward, developer, then KRN **or** KCF.
- A block's own payload subsidy = subsidy of ordinal `blue_score(block)` (what it gets if it is
  the next chain block's selected parent). Body validation checks this via
  `calc_payload_subsidy(daa_score, blue_score)`; with the gate disabled it is
  `calc_block_subsidy(daa_score)`, unchanged on every network (tested).
- Settlement attribution (`attribute_settlement_claims`) reconciles against the ordinal amounts;
  red claims record `minted = 0`.

Consequence: issuance in the virtual UTXO set equals `cumulative_kazmi(blue_score(sink) - base - 1)`
exactly (when no non-DAA blues), and can never exceed 29,000,000,000 KCADE.

## Findings

1. **Gated coinbases could be invalid blocks (fixed under the gate).**
   `tx_validation_in_isolation` caps coinbase outputs at `ghostdag_k + 2` (k+1 blues + red
   reward). The #173 path appends developer and KRN/KCF outputs, so a full mergeset with a paid
   red produced `CoinbaseTooManyOutputs(6, 5)` on a real k=3 DAG
   (`reward_accounting_daa_score_rule_double_pays_on_the_same_dag` failed before the fix).
   Fix: `TransactionValidator::with_finite_emission_coinbase_outputs` raises the in-isolation
   bound to `k + 4` only when `finite_emission.activation_daa_score` is set. The exact output list
   is still enforced by coinbase equality in UTXO validation.
2. **Per-unit KRN winners are incompatible with that bound.** Paying a different KRN for each
   blue would need up to k+1 KRN outputs per coinbase. Hence one KRN state per settling block
   (matches K-1 "one eligible KRN selected per block"). Communicated to the KRN thread (#182).
3. **Possible latent legacy issue (UNVERIFIED, live code not changed).** The legacy builder can
   emit k+1 blue outputs + red reward + one dev-fee output = k+3 when the dev fee is minted in
   that block. Not reproduced here; needs a focused test on a dev-fee network before any change.
4. **DAA-score rule double-pays on a real DAG.** Eight siblings share one DAA score and all
   eight claim the same slot; consensus pays every claim
   (`reward_accounting_daa_score_rule_double_pays_on_the_same_dag`).

## Evidence (local, this container: 4 cores, `cargo test -p kaspa-consensus --lib`)

- Full `kaspa-consensus` lib suite: **229 passed, 0 failed, 3 ignored** (21.6 s test time).
- `cargo clippy -p kaspa-consensus -p kaspa-consensus-core --tests`: no warnings in changed files.
- Real GHOSTDAG / full validation pipeline (`consensus/src/consensus/reward_accounting_dag_tests.rs`,
  test-only Simnet copy with the gate active, k = 3):
  - `..._ordinal_rule_unique_slots_with_duplicate_daa_scores_and_reds`: 8-wide sibling layer with
    one shared DAA score, reds present; ordinals along the chain are exactly
    `0..blue_score(sink)`, no block paid twice, issuance == `cumulative_kazmi(bs-1)`, developer
    total == Σ floor(s/10), KCF 0, red miners receive nothing.
  - `..._daa_score_rule_double_pays_on_the_same_dag`: same DAG under `DaaScore`; one slot claimed
    8 times and paid 8 times.
  - `..._ordinal_rule_survives_reorg_merge_and_restart`: branch A then heavier branch B (reorg;
    A's coinbases leave the UTXO set), merge of both, RocksDB close/reopen, extension after
    restart; invariants and issuance identical before and after restart.
- Coinbase unit tests (`processes/coinbase.rs`): per-blue split across the unit 1500/1501
  boundary, KRN path, KCF path, developer path, bogus payload subsidies ignored, red mints
  nothing, exact conservation, settlement attribution, tampered template rejected, fail-closed
  on missing reward data / ordinal underflow / carried legacy accrual, base and final-slot
  boundaries (unit 0 unpaid, last slot paid, zero after the schedule), disabled gate = legacy
  payload subsidy on every network.
- CI: the focused step "Run finite-emission correction and 35-year schedule regressions" now also
  selects `test(reward_accounting_)`.

## Numbering: block count vs DAA score vs blue score vs reward unit (2026-12-11)

Measured on a real k=3 DAG (`reward_accounting_block_daa_blue_and_unit_numbering`, three
6-wide waves): 25 blocks in past(sink) incl. genesis, 10 chain blocks, blue score 19, 6 reds,
DAA score 24, 18 paid reward units. Exact relations asserted by the test:

- blocks in past(sink) = blue_score + reds;
- paid units = blue_score - 1 (base/genesis unpaid);
- DAA score - paid units = reds (all blocks inside the DAA window here).

So "blocks 1 to 1,500" (R-1) must be read as **reward units 1..=1500**, not DAA scores, block
heights or chain-block counts. Consequence for M-5 timing: the schedule advances one slot per
**blue** block, so with red fraction r the 35-year schedule stretches by 1/(1-r) in wall time.
This matches the spec's "nominal 5 rewarded slots per second" wording; it does not change
amounts or the cap. The exact curve timing remains a separate M-5 decision.

## Canonical policy check (2026-12-11)

- 29B cap / 21B primary / 8B tail: unchanged `emission_candidate`; issuance equals
  `cumulative_kazmi(paid units)`, which is bounded by `cumulative_kazmi(TOTAL_SLOTS)` = 29B.
- Splits and rounding: exactly KASCADE-SPEC §5 (`finite_emission::split_subsidy`, unchanged).
- Kazmi: all amounts integer Kazmi, u128 intermediates, checked accumulation.
- Conservation: Σ outputs = Σ ordinal subsidies + Σ fees on every coinbase (unit + DAG tests).
- Consensus enforcement: a coinbase that over-pays a blue by 1 Kazmi, or pays a red block a
  subsidy, is not UTXO-valid and never becomes the sink
  (`reward_accounting_consensus_rejects_overpaying_coinbases`).

## Not done / open

1. Still open for owner: base unit unpaid (unit 1 = slot 0); KRN state evaluated at the highest
   unit the settling block pays; raised coinbase output bound under the gate; production
   activation of any of this.
2. Sticky Standard Mode latch ("never revert") is not enforced; it belongs to the KRN state
   machine (#177/#182), which must keep `AllOffline` once Standard Mode is entered.
3. Pruning: `(counter, issued)` is derivable from headers (`counter` = blue score), but a forged
   `issued` at a pruning point needs H-2 (#178) authentication. No pruned-import test here.
4. Callers not updated for the gated layout: mining red-reward rewrite (`block_template/builder.rs`,
   F-31 ambiguity if a miner script equals a fund destination), RPC block-reward lookup,
   `zkas-api` supply estimates (`calc_block_subsidy` under the ordinal rule is only a
   DAA-keyed estimate).
5. Treasury/KCF destinations remain unset (fail closed); shielded-coinbase networks are
   incompatible with transparent fund outputs (unchanged from #173).
