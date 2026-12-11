# H-2 adversarial review, incremental state and fresh pruned receiver (2026-12-10)

Scope: the isolated Simnet issuance commitment rule in PR #178. The PR stays a
draft experiment. Nothing here activates consensus, adds a migration anchor or
changes the genesis-replay qualification cohort. Reviewer: the same agent that
wrote the code, so this is not the independent review H-2 requires; a second
reviewer is still needed.

All results below are from local runs in the cloud workspace
(`cargo test -p kaspa-consensus --lib`), not CI, unless stated.

## Findings

| # | Area | Finding | Status |
|---|------|---------|--------|
| F1 | DB corruption | An undecodable replay record at the selected parent hit `.unwrap()` and **crashed the virtual processor** (reproduced: `DeserializationError(UnexpectedEof)` panic). | Fixed: treated as no replay, fields fail closed. Test `corrupt_selected_parent_record_does_not_crash_validation` panics on the old code, passes now. |
| F2 | Pruning | The replay walk followed GHOSTDAG selected-parent links, which pruning may delete outside proof level 0. In the local run they survived, so this was latent, not observed. | Fixed: records store their own selected parent; the walk no longer reads GHOSTDAG. Test `real_pruning_keeps_verifying_from_self_contained_replay_records` (bodies verified pruned, pruning point at index > 20). |
| F3 | DB corruption | A corrupted parent link could form a cycle and loop forever. | Fixed: indices must step down by exactly one, so the walk always terminates. Covered in `corrupted_replay_records_fail_closed_and_tampering_is_a_local_trust_limit`. |
| F4 | Local trust | A tampered but decodable record (inflated `minted`) makes the node reject the honest field and **accept a forgery matching the tampered replay**. | Documented limit, pinned by test. Same trust as the node's own UTXO set. The incremental design below narrows it (a single chained state per block). |
| F5 | Enablement | Turning the rule on for a database that ran without it leaves no replay history; every field fails closed forever, fieldless blocks continue. Silent. | Pinned by `enabling_the_rule_on_an_existing_database_fails_closed`. Production would need a startup check or a rebuild path. |
| F6 | Missing commitments | The field is optional. Nothing guarantees a pruning point's selected child carries one, so a pruned receiver may have nothing to authenticate against. | Design gap. Mandatory carriage is required for the pruned-receiver design below; needs an owner decision. |
| F7 | Cost / DoS | O(selected-chain length) per field-carrying chain block. A miner can put a (wrong) field in every block, so total validation work grows quadratically. Records are never pruned. | Acceptable for Simnet only. Addressed by the incremental model. |
| F8 | Encoding | Only a complete v1 prefix at offset 0 is a field. Truncated, unknown-version and shifted encodings are silently unchecked; all-zero and all-ones v1 digests are ordinary wrong fields. | Correct for an optional field, pinned by `malformed_and_misplaced_encodings_are_unchecked_but_wrong_v1_is_rejected`. If carriage becomes mandatory, a malformed or missing field must become a rejection. |

Verified correct (tests pass, no change needed): balanced inflation, relabelled
point, stale field, cross-branch copy, reorganization onto a branch with its own
correct field, restart persistence (record and UTXO-valid status share one
batch), omission of a merged parallel block's claim
(`merged_parallel_blocks_are_replayed_and_claim_omission_is_rejected`, two
claims in one settlement), duplicate reward sources (`DuplicateRewardSource`),
and the Simnet-only gate.

Not tested: red merged blocks and non-DAA blocks (only blue merges), shielded
coinbase networks (attribution returns `None` there, so the rule would fail
closed on every field), dev-fee payouts in a live chain (covered only by unit
tests), P2P propagation of field-carrying blocks between rule and non-rule nodes.

## Incremental authenticated issuance state

Prototype: `consensus/src/processes/incremental_issuance_state.rs`, a pure model
not wired into consensus. Each chain block gets one fixed-size state computed
from its selected parent's state and its own locally attributed settlement:

    S(B) = apply(S(SP(B)), B, claims(B), release(B))
    history_root(B) = H(step-domain, history_root(SP(B)), B, index, claims..., release)
    commitment(B)   = H(state-domain, network, B, index, history_root, count, minted, paid, deferred)

- O(mergeset) per block, no walk. Reorg-safe for the same reason as the UTXO
  multiset: states are keyed by block and depend only on that block's chain.
- States below the pruning point can be deleted; a node keeps the pruning
  point's state and everything above it.
- Cross-block duplicates are impossible for locally attributed claims because
  mergesets along one selected chain are disjoint. The model must never be fed
  peer-supplied claims.
- Tests: totals equal the v1 whole-history derivation on 39 random 50-block
  chains; resuming from any intermediate state equals full replay; balanced
  inflation, omitted claim and branch substitution all change the commitment;
  per-block duplicate, unsorted, overpaid, above-cap, off-path and overdrawn
  release are rejected.
- It is a v2 commitment. Its digest differs from v1. Adopting it is a format
  decision for the owner.

## Fresh pruned receiver without a trusted checkpoint

A receiver that never replays from genesis cannot check pre-pruning issuance
itself. The goal is to rest it on the same assumption already used for the
pruning-point UTXO set (honest PoW majority enforcing a consensus rule), never
on the peer that served the data.

1. **Consensus enforcement (the qualification cohort).** Rule-enabled nodes that
   replay from genesis keep S(B) for every chain block and reject any selected
   child whose field differs from S(selected parent). This is the current
   genesis-replay cohort; it stays as is and is what makes the field meaningful.
2. **Mandatory carriage at pruning points.** Every selected child C of a block
   that is, or can become, a pruning point must carry the field (simplest:
   every chain block carries it). Missing or malformed then means rejection
   (closes F6 and F8).
3. **Receiver flow.** From the PoW-verified headers proof the receiver knows the
   pruning point P and its selected child C. A peer sends S(P) (fixed size) and
   C's body. The receiver checks C's coinbase against C's header merkle root,
   decodes the field and requires `commitment(S(P)) == field`. A peer cannot
   forge S(P) without also producing a heavier chain of blocks that rule
   nodes would have rejected.
4. **Independent cross-checks that need no trust.** `minted(P)` must not exceed
   the subsidy schedule summed to P's DAA score; `paid(P)` plus deferred must
   reconcile with the UTXO set already authenticated by P's header UTXO
   commitment (coinbase-derived value bounds); successive past pruning points
   must give monotone, schedule-bounded increments. These narrow forgery even
   under a hash-power attack but do not bind `history_root`.
5. **Continue locally.** From S(P) the receiver applies the incremental model to
   every later block itself; property-tested above that this equals full replay.
6. **Optional, trust-minimized upgrade (research).** A succinct proof that S(P)
   is the result of replaying the chain from genesis would remove the
   honest-majority assumption. The repository already carries RISC0 verifier
   code under `crypto/txscript/src/zk_precompiles`; cost and soundness are
   unexamined.

What this does not give: a receiver joining after a majority-hash-power attack
that rewrote issuance is not protected, exactly as for the UTXO commitment.
Genesis replay stays the only fully independent check, which is why the
qualification cohort must keep it.

## Next tasks

1. Independent review by a second reviewer (H-2 requirement), starting with F4,
   F6 and F7.
2. Owner decision: v2 incremental commitment format, and mandatory carriage.
3. If approved for Simnet: wire the incremental state behind the same Simnet gate,
   replacing the O(chain) walk, with a persisted per-block state store pruned
   with the pruning point.
4. Pruned import exercise: fresh pruned receiver imports S(P) via IBD and checks
   it against C's field; forged S(P) rejected; reorg across the pruning boundary.
5. Red/non-DAA merges and dev-fee payout blocks in a live Simnet chain.
