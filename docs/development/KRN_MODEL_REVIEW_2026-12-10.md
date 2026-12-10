# KRN reference model: review findings and continuation evidence (2026-12-10)

**Status: EXPERIMENTAL, UNWIRED.** `consensus/src/processes/krn.rs` is not in
`processes/mod.rs`, is not compiled into any crate and changes no consensus, coinbase,
monetary or network behaviour. Nothing here is an owner decision. Items marked
*model proposal* need an owner ruling before any consensus use.

Scope: review of the #177 reference model (`6de0bb4`) against K-1..K-7 and the M-7 proposal
(#176), plus the fixes and tests added on top of it. The reviewer is a different session from
the author of `6de0bb4`, but this is **not** an independent human security review.

## Findings

| # | Severity | Finding | Disposition |
|---|---|---|---|
| F1 | High (if wired) | Deadlines (`score + duration`) used unchecked `u64` addition: debug builds panic and release builds wrap, so two builds could disagree on state. | **Fixed.** Checked deadlines; overflowing registration/unbond returns `ScoreOverflow`, unreachable deadlines never fire. Test `krn_overflowing_scores_fail_closed_without_panicking`. |
| F2 | High (if wired) | Outcomes depended on the order a caller applied same-score events: two registrations of one outpoint, and the new queue position of abandoned KRNs re-heartbeating in one block. A miner could choose. | **Fixed in model** with `apply_block`: canonical order (registrations, heartbeats, unbonds; then id byte-wise; then fields). *Model proposal*: consensus could instead use merged transaction order; owner ruling needed. Tests `krn_apply_block_is_independent_of_event_order`, `krn_conflicting_registrations_in_one_block_resolve_canonically`, `krn_abandoned_requalification_queue_order_is_canonical_within_a_block`. |
| F3 | High (design) | `request_unbond(id)` carries no authorization. In consensus, unbonding must be a spend of the collateral outpoint authorised by its owner, otherwise anyone can unbond anyone. | **Open**, depends on the R1 registration/bond format (#174). |
| F4 | Medium | Heartbeat spacing is not enforced; only the 1 h grace is. A 60-min cadence qualifies exactly like 30-min; a cadence of grace+1 never qualifies. Heartbeat spam gives no selection advantage but costs block space. | **Open.** Tests pin the behaviour (`krn_uptime_*`, `krn_heartbeat_spam_gives_no_advantage`). Needs a fee/rate-limit policy and the V1 liveness-proof ruling. |
| F5 | Medium | Released records are kept forever to make ids permanent. In consensus the collateral outpoint is spent at release, so UTXO uniqueness already prevents reuse; registry storage needs a pruning rule. | **Open** (storage design). |
| F6 | Info (owner-visible) | Priority is `(since, queue_seq, id)`. Because `since` dominates, "loses queue priority" (K-4) only changes ties; incumbents with the longest service keep eligibility indefinitely and newcomers wait until someone lapses or unbonds. `queue_seq` is unique, so the id tie-break is never reached. | Behaviour follows K-4 as written. Test `krn_priority_keys_are_unique_so_id_never_decides_priority`. Flag for owner awareness. |
| F7 | High (K-7) | Under M-7 a chain block pays every blue in its mergeset, so one chain block carries several reward units. Each unit needs its own lottery draw and the seed must bind the unit index; the miner of that block can see the seed before publishing (withholding). | Interface added: `krn_reward_states_for_units` takes a per-unit seed function and threads the Standard Mode flag unit by unit. Seed derivation (E1), snapshot depth (S1) and withholding analysis remain **open**. |
| F8 | Info | Rejected events still advance the registry clock to the block score. Whether a block carrying an invalid KRN event is itself invalid is a wiring decision. | **Open.** |
| F9 | Medium | `advance` relies on invariants (`expect`) that untrusted persisted state could break and so crash a node. | **Fixed in model.** `check_invariants` plus a strict model-only `encode`/`decode`; every truncation and every single-byte corruption is rejected without panic. |
| F10 | Info | The id hash is still the FNV placeholder with no security claim. | Unchanged; needs `kaspa-hashes` and an approved domain tag. |

## Evidence (local, this session; container x86_64, rustc 1.97.0)

- `rustc --edition 2024 --test consensus/src/processes/krn.rs`: **45 passed, 0 failed**
  (24 original + 21 new), in both debug (overflow-checked) and `-O`.
- `rustfmt --edition 2024 --check` with the repo `.rustfmt.toml`: clean.
- Differential test, `tools/krn-model/`: an independent Python implementation of the K-1..K-4
  lifecycle (written from the decision text, with its own transition scheduler) against the
  Rust model through `driver.rs`. `python3 -I tools/krn-model/krn_diff.py /tmp/krn-driver 300 600`:
  **303 schedules, 181,503 blocks, identical per-block state, results, eligible set and
  waiting queue.** States covered: activating, qualifying (with and without streak), qualified,
  abandoned, unbonding, released, rejections and a non-empty waiting queue (330 KRNs vs the 300 cap).
- Not run: cargo/workspace build of this file (it is not in any crate), node-level tests, CI.
  CI on this branch cannot exercise the file.

## New tests (21)

Overflow fail-closed; order independence (40 random schedules × 3 permutations); canonical
conflict resolution; canonical requalification order; reorg to a competing branch equals a
fresh replay and reorg back reproduces the old tip (20 schedules, fork state restored from bytes);
restart (encode/decode) at every one of 400 blocks equals an uninterrupted run; registry
invariants, cap and eligible/waiting partition over 30 random schedules; strict decode
(truncation, trailing bytes, version, corruption, reduced collateral, inconsistent state,
duplicate live service key, unapplied timeout, unordered ids); uptime at 30-min cadence over
30 days, exact-grace and grace+1 cadences, jittered cadence; heartbeat spam; exactly-300 cap
and promotion on unbond; unique priority keys; waiting queue promotes longest service first;
chi-square lottery uniformity for n ∈ {2,3,5,64,255,299,300}; shared reward script wins in
proportion to its ticket count (70% ± 1%); per-unit attribution equals unit-by-unit
application across the 1,500 boundary; fallback mapping mirrors `finite_emission::reward_mode`
(#173); outpoint and service-key reuse rules across unbonding and release; per-state
heartbeat/unbond transition table.

## Next executable work

1. K-6: measure DAA-score drift of the 24 h / 72 h / 1 h windows under hashrate steps
   using the #162 difficulty fixtures (pure model).
2. Owner rulings needed: intra-block event order (F2), unbond authorization via the bond
   format (F3), heartbeat rate policy (F4), per-unit seed derivation (F7), and the open
   #174 options (C1, V1, R1, S1, E1, M1) and the M-7 rule.
3. Replace the placeholder id hash once a domain tag is approved.
4. Only after approval: wire behind the disabled finite-emission gate, then node-level tests.
