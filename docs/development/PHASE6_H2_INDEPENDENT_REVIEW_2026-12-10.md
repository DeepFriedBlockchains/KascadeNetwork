# H-2 independent review of PR #178 (2026-12-10)

Reviewer: a separate Claude session that did not author PR #178 (the owner's
H-2 approval of 10:01 UTC Dec 10 requires a non-author reviewer). Reviewed head
`74f449b` on `claude/project-thread-33p76s`. This review does not change the
author's branch, does not merge anything and does not activate consensus.

Scope: `issuance_commitment_rule.rs`, `simnet_issuance_replay.rs`,
`verify_simnet_issuance_commitment` / `replay_simnet_selected_chain`
(`utxo_validation.rs`), `incremental_issuance_state.rs`, the rule tests and
`PHASE6_H2_ADVERSARIAL_REVIEW_2026-12-10.md`, checked against the owner's H-2
requirements.

Evidence: local `cargo test -p kaspa-consensus --lib` on rustc 1.97 in the cloud
workspace (not CI). New tests are in
`consensus/src/consensus/simnet_issuance_independent_review_tests.rs`.

| Test | Result on 74f449b |
|------|-------------------|
| `red_and_non_daa_merges_settle_and_verify_on_a_live_chain` | pass |
| `live_dev_fee_accrual_and_payouts_verify_and_match_consensus_accrual` | pass |
| `r1_restored_parent_record_restores_verification_of_later_commitments` | **fails** (defect R-1), `#[ignore]` |
| `r2_local_replay_fault_does_not_permanently_disqualify_an_honest_block` | **fails** (defect R-2), `#[ignore]` |
| `v2_missing_truncated_or_unsupported_commitments_are_rejected` | **fails** (V2 not built yet), `#[ignore]` |
| Existing `simnet_issuance` suite with the new module | 12 pass, 3 ignored |

Reproduce: `cargo test -p kaspa-consensus --lib independent_review -- --include-ignored`.

## Verdict

The v1 rule is correctly isolated and its accounting is right on every chain
shape I could build, including the two the author had not tested. It is not
ready to carry V2 mandatory commitments: local storage faults turn into
permanent, silent consensus verdicts (R-1, R-2), local state decides block
validity (R-3), and per-block cost grows with chain length (R-4). These need
fixing in V2's design, not patching onto v1.

## Requirement check

| Owner requirement | Status | Evidence |
|---|---|---|
| Exact 29B conservation, approved reward accounting | Conservation: **met** for subsidy, red merges and dev-fee accrual/payout. Approved split: **not testable** (see R-6). | Both new live tests; `paid + deferred == minted` at every block; replayed `deferred` equals consensus dev-fee accrual at every block across 3 payouts. |
| Reject missing / malformed / unsupported | **Not met** (field optional in v1; V2 work). | `v2_…` test fails on case 1 (fieldless block accepted). |
| Reject forged / stale / incorrect | **Met** for v1. | Author tests plus over-claimed non-DAA subsidy, dropped red claim, omitted release, dev cut relabelled as miner pay: all disqualified. |
| State only from locally validated data | **Met.** Attribution runs after the coinbase is proven equal to the expected one; records are written in the same batch as `StatusUTXOValid`. | Code read. |
| Correct across pruning / reorg / restart / DB recovery | Pruning, reorg, restart: **met** (author tests). DB recovery: **not met**. | R-1, R-2. |
| Tampered-but-decodable records: detection and recovery | **Not met.** No detection; no recovery procedure. | Author F4; R-1; R-5 below proposes a cheap partial detector. |
| Bounded replay cost / DoS | **Not met** for v1 (author F7). | R-4. |
| Red / non-DAA merges | **Met.** | `red_and_non_daa_…` (k = 0, DAA window 4): red DAA sibling's subsidy claimed by the merger, red non-DAA block's subsidy never claimed. |
| Actual developer reward settlements | **Met on a live chain with dev fee enabled in the test.** Simnet params ship with the dev fee off, so the PR's own tests never produced a release. | `live_dev_fee_…`: 3 payouts at interval 3, 10% cut. |
| Fresh pruned import with forged states and adversarial peers | **Not started** (design only). | Author doc, "Fresh pruned receiver". |
| Honest-majority assumptions documented | **Partly.** The author's design states them for pruned receivers; R-3 adds the one the current code silently relies on. | |
| Simnet isolation | **Met.** `rule_active` gates both the `Consensus` wiring and the processor; `Config` default is off; no `kaspad` flag (grep); prefix 98 is unique. | Author `rule_setting_is_ignored_off_simnet`; code read. |

## Findings

**R-1 (high for V2). One unreadable record permanently severs replay, silently.**
In `verify_simnet_issuance_commitment`, a store error at the selected parent is
swallowed by `.ok().flatten()`. The child then gets no record, so neither does
any descendant. Repairing the damaged record later does not help: every honest
commitment on that chain is rejected for good, with no log, metric or rebuild
path. The author's corruption test damages a mid-chain record (whose descendants
already have records), so it does not see this.
Fix direction: treat a store error as fail-stop (or a "replay unavailable"
node state) rather than "no record"; log it; add a rebuild-from-pruning-point
procedure and a startup check that the sink has a record when the rule is on.

**R-2 (high for V2). Local faults become permanent invalidity.** When the replay
cannot be read, `MissingReplay` is returned as a `RuleError`, so an honest block
is cached as `StatusDisqualifiedFromChain`. It stays disqualified after the fault
is repaired, while healthy nodes accept it: a permanent split from a local I/O
or decode error. The author's F1 fix (no panic) traded a crash for this.
Fix direction: a missing or unreadable local state must never produce a block
verdict. Either halt processing (as Kaspa does for other store errors) or leave
the block unresolved and retry.

**R-3 (design). Validity depends on local history, not only on the DAG.** Two
nodes with the same DAG disagree on the same block whenever one lacks records
(pruned import, rule enabled late, R-1). With an optional field this only
affects carriers; with mandatory carriage (V2) it would affect every block.
V2 must make "I hold S(selected parent)" a precondition for processing at all,
obtained by replay or by the authenticated pruned-import flow, never a
per-block validity input.

**R-4 (high for any real run). Quadratic cost.** Each carrier walks every record
back to genesis with uncached RocksDB reads and materialises all claims.
Estimate, not measured: at 5 BPS (~432k chain blocks per day) a single check
exceeds the 200 ms block interval somewhere between ~20k and ~100k blocks, i.e.
within hours; memory per check grows by ~90 bytes per claim. With mandatory
carriage every block pays it. The incremental model (O(mergeset) per block) is
the right replacement; v1's walk should not be extended.

**R-5 (cheap detector, confirmed invariant).** On a live chain with the dev fee
on, the replayed `deferred` equals the consensus dev-fee accrual store
(`dev_accrued_at`) at every chain block, including across payouts. V2 can check
`S(B).deferred == dev_accrued(B)` at commit for free. It catches tampering of
`minted`, `paid` or a release in isolation (not a balanced edit of both), and it
ties the issuance state to data the coinbase rule already enforces. Also
cross-check the stored selected parent against GHOSTDAG while it exists.

**R-6 (scope). "Approved reward accounting" is not representable yet.** The
coinbase has a single dev-fee permille and recipient. The owner's split (90/10
to block 1500, then 90 miner / 8 KRN / 2 dev) is not in consensus, and Simnet
params set the dev fee to 0 with no recipient. The rule commits to whatever the
coinbase pays, which is correct, but conformance to the approved split must be
tested once that split exists. Before accrual activates, `paid` lumps miner and
dev payouts together, so the checkpoint cannot distinguish them.

**R-7 (low). Field detection by prefix.** Any miner extra data that starts with
`01 00` and is at least 34 bytes is treated as a field. Harmless under mandatory
carriage, but in v1 a miner's ordinary extra data could collide and invalidate
its own blocks on a rule node.

**R-8 (low). Records are never pruned** (prefix 98 is not in the pruning
processor). Author F7 notes it; it also matters for R-1's rebuild path.

### Incremental model (`incremental_issuance_state.rs`)

Read in full; no defect found. Notes for V2 wiring: `apply` trusts its caller
that `block`'s selected parent is `self.tip`, so the wiring must assert it;
overflow paths return misleading error variants (`OffSelectedPath`,
`UnbalancedSettlement`) that should be distinct for diagnostics; `release_hash`
does not bind the block, but the step hash does, which is sufficient. Add the
R-5 invariant check.

## Recommended order before V2 integration

1. Fix R-2 and R-1 semantics in the design (local state errors never become
   verdicts; detection and rebuild procedure).
2. Wire the incremental state (R-4) with the R-5 cross-check, then make the
   field mandatory and un-ignore `v2_…`, `r1_…`, `r2_…`.
3. Pruned-import exercise with forged S(P) from an adversarial peer.

This review does not authorise merge or activation; PR #178 stays a draft.
