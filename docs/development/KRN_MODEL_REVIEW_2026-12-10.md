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
| F7 | High (K-7) | Under M-7 a chain block pays every blue in its mergeset, so one chain block carries several reward units. Each unit needs its own lottery draw and the seed must bind the unit index; the miner of that block can see the seed before publishing (withholding). | Interfaces added. `krn_reward_state_for_settling_block` (preferred, pending owner approval): one draw per chain block at its highest settled unit. The reward-accounting branch found that per-unit winners would exceed the coinbase output bound `ghostdag_k + 2`. `krn_reward_states_for_units` (per-unit alternative) is kept for comparison. Seed derivation (E1), snapshot depth (S1) and withholding analysis remain **open**. |
| F8 | Info | Rejected events still advance the registry clock to the block score. Whether a block carrying an invalid KRN event is itself invalid is a wiring decision. | **Open.** |
| F9 | Medium | `advance` relies on invariants (`expect`) that untrusted persisted state could break and so crash a node. | **Fixed in model.** `check_invariants` plus a strict model-only `encode`/`decode`; every truncation and every single-byte corruption is rejected without panic. |
| F10 | Info | The id hash is still the FNV placeholder with no security claim. | Unchanged; needs `kaspa-hashes` and an approved domain tag. |

## Evidence (local, this session; container x86_64, rustc 1.97.0)

- `rustc --edition 2024 --test consensus/src/processes/krn.rs`: **50 passed, 0 failed**
  (24 original + 26 new), in both debug (overflow-checked) and `-O`.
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

## K-6: DAA-score drift under hashrate changes (simulation)

`tools/krn-model/daa_drift.py` simulates the sampled DAA of
`consensus/src/processes/difficulty.rs` (2,641 samples, one per 20 blocks at 5 BPS, average
target excluding the earliest sample, measured/expected timespan) on a linear chain with
exponential block intervals, then reports how many wall-clock hours each DAA-measured KRN window
lasts when it starts at a hashrate change. It also counts how many honest heartbeats sent every
30 minutes (and every 10 minutes) of wall-clock time land more than 18,000 DAA apart, which is
the K-4 lapse that restarts 72 h qualification.

Simplifications: linear chain (DAA score = block count), honest timestamps, floating-point
targets, no launch ceiling or genesis floor, 3 seeds. This is a model, not node evidence.

```
K-6 DAA drift simulation (linear chain, sampled DAA 2641x20 blocks, 5 BPS target)
seeds=3; wall-clock hours for each DAA-measured window starting at the hashrate change

scenario                 |               grace 1h |             verify 30m | abandon/activation 24h |      qualification 72h | lapses/72h @30m | @10m | @30m PMT grace | first-hour BPS
---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
steady 1x                |       0.997h (  -0.3%) |       0.497h (  -0.6%) |      24.002h (  +0.0%) |      72.006h (  +0.0%) |     0..0     |  0..0  |      0..0      |   5.02
step x2 at t=0           |       0.548h ( -45.2%) |       0.260h ( -48.0%) |      23.062h (  -3.9%) |      71.065h (  -1.3%) |     0..0     |  0..0  |      0..0      |   8.42
step x4 at t=0           |       0.291h ( -70.9%) |       0.133h ( -73.4%) |      22.254h (  -7.3%) |      70.257h (  -2.4%) |     1..1     |  0..0  |      0..0      |  12.26
step x10 at t=0          |       0.121h ( -87.9%) |       0.054h ( -89.2%) |      21.342h ( -11.1%) |      69.346h (  -3.7%) |     1..1     |  1..1  |      0..0      |  16.24
step x0.5 at t=0         |       1.729h ( +72.9%) |       0.921h ( +84.2%) |      25.108h (  +4.6%) |      73.112h (  +1.5%) |     0..0     |  0..0  |      0..0      |   2.74
step x0.25 at t=0        |       2.851h (+185.1%) |       1.636h (+227.3%) |      26.418h ( +10.1%) |      74.421h (  +3.4%) |     0..0     |  0..0  |      0..0      |   1.42
step x0.1 at t=0         |       5.122h (+412.2%) |       3.250h (+549.9%) |      28.546h ( +18.9%) |      76.549h (  +6.3%) |     0..0     |  0..0  |      0..0      |   0.57
6h on/off x3 rental      |       0.380h ( -62.0%) |       0.176h ( -64.8%) |      24.317h (  +1.3%) |      73.327h (  +1.8%) |     7..7     |  0..0  |      0..0      |  10.69
6h on/off x10 rental     |       0.121h ( -87.9%) |       0.054h ( -89.2%) |      24.930h (  +3.9%) |      78.055h (  +8.4%) |     7..7     |  7..7  |      0..0      |  16.24
```

Command: `python3 -I tools/krn-model/daa_drift.py 3` (about 15 s).

**Finding K6-1 (High if wired; owner decision C1).** Long windows drift moderately. 24 h and
72 h drift by at most about 19% and 6% even for a 10× hashrate drop. The **1 h grace does
not hold up**. The DAA window takes about 2.9 h of samples to retarget, so a sudden 4×
hashrate increase squeezes the first 18,000 DAA into about 17 minutes. Every honest KRN
heartbeating every 30 minutes then lapses once and restarts its 72 h qualification. In the
model, all eligible KRNs drop out together and the 8% goes to the community fallback for
about 72 h. A miner who rents ×3 hashrate for 6 h out of every 12 causes 7 lapses every 72 h, so
no 30-minute KRN can qualify while it continues. At ×10, even a 10-minute cadence lapses.
This needs no KRN keys, only hashrate. It is a griefing vector against K-1/K-4 as currently
modelled.

**Owner decision (2026-12-11):** measure **only the 1 h grace** in past median time (PMT). Activation, qualification, abandonment and unbonding stay in DAA score. This applies to the isolated model only and is not an activation decision.

**Implemented on #182.** `KrnParams::grace_pmt_ms = 3_600_000`. Each heartbeat records its block's PMT, and a lapse means `block_pmt > last_heartbeat_pmt + grace_pmt_ms`. The `*_at(Clock { daa, pmt_ms })` APIs carry the PMT. The legacy DAA-only API uses the nominal PMT (200 ms per DAA), so it reproduces the earlier behaviour exactly. A PMT that goes backwards is rejected with `PmtOutOfOrder`. Overflow never lapses. The registry encoding is now version 1, adding the PMT clock and the PMT of each record's last heartbeat. The `@30m PMT grace` column above re-runs the same scenarios with grace measured in PMT. In every scenario, including the ×10 rental, there are **0 lapses**. That PMT is modelled as the median of the last 27 timestamps sampled every 50 blocks, with honest timestamps.

Still open on PMT:
- Miner timestamp manipulation within `TIMESTAMP_DEVIATION_TOLERANCE` (132 s), and whether a hostile minority can stall PMT.
- Whether PMT is guaranteed non-decreasing along the selected chain. The model assumes it is and fails closed if it is not.
- Node-level confirmation with the #162 retarget harness.

Options that were offered (for the record):
- (a) Measure grace (only) in past median time, C1 option (b). Its manipulation bound has to
  be set for 5 BPS.
- (b) Make grace a larger DAA multiple than the cadence. The cost is slower detection of
  offline KRNs.
- (c) Treat a lapse as a pause rather than a restart when the gap is explained by block-rate
  excess.
- (d) Keep DAA timing and accept the griefing risk.

Gaps not measured: real DAG with parallel blues, timestamp manipulation, and difficulty-floor
interactions.

## Next executable work

1. K-6 follow-up: confirm PMT grace on a real Simnet node with a forced hashrate step
   (#162 retarget harness), and bound PMT manipulation at 5 BPS.
2. Owner rulings needed: intra-block event order (F2), unbond authorization via the bond
   format (F3), heartbeat rate policy (F4), per-unit seed derivation (F7), and the open
   #174 options (C1, V1, R1, S1, E1, M1) and the M-7 rule.
3. Replace the placeholder id hash once a domain tag is approved.
4. Only after approval: wire behind the disabled finite-emission gate, then node-level tests.
