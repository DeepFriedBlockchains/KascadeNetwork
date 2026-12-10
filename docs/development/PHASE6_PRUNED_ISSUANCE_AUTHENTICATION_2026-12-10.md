# Phase 6 pruning-point issuance authentication step (2026-12-10)

Isolated Simnet test evidence only. Nothing here activates a consensus rule,
public testnet behaviour, migration anchor or monetary change, and nothing in
this change was compiled or run locally. GitHub Actions is the first compiler.

## Question

Does a selected-parent issuance commitment in the coinbase of the pruning
point's selected child let a fresh pruned receiver authenticate cumulative
issuance at the pruning point without trusting the sender?

No. The chain `PoW headers -> selected child header -> hash_merkle_root ->
coinbase -> miner extra data -> IssuanceCommitmentField -> checkpoint digest`
authenticates only that a block with accumulated work published that digest.
No consensus rule checks the digest, so a consensus-valid block can carry a
forged value. The new test demonstrates exactly that. Without full replay, a
receiver can additionally only compare the export against the digest; the
digest's correctness still rests on the miner.

Authentication without a trusted sender needs at least one of:

1. A consensus rule, applied by every full node, rejecting a selected child
   whose field differs from its locally replayed checkpoint. A pruned receiver
   then relies on the same honest-majority PoW assumption as the existing
   header UTXO commitment. Not approved; it would be a consensus change.
2. Cross-checks against independently authenticated state: the pruning-point
   UTXO set (authenticated by the header UTXO commitment) bounds `paid`, and
   the subsidy schedule evaluated at the pruning point's DAA score bounds
   `minted`. Neither binds `deferred` or the claim root, so this narrows but
   does not close the gap.
3. Full replay from genesis (approved for the first qualification cohort),
   which is what the test uses for its honest receiver.

## Demonstrated by `fresh_receiver_authenticates_pruning_point_issuance_and_rejects_forged_exports`

`consensus/src/consensus/signed_fee_settlement_tests.rs`, Simnet with
`finality_depth = 3`, `pruning_depth = 12`, archival storage.

- The sender settles nonzero issuance through point `P`. The selected child
  carries the field, and 13 further blocks bury `P` past pruning depth.
- New test-only `VirtualStateProcessor::verify_preview_pruning_point_issuance`
  checks the buried carrier. It requires an authenticated header and body for
  a selected child of `P`, `is_valid_pruning_point(P, tip)`, and the child on
  the selected chain. The tip-only check no longer accepts the carrier.
- A receiver holding only the suffix from `P` cannot derive the value
  (`WrongContext`).
- Forged exports are rejected: balanced inflation (`minted` and `deferred`
  both raised), a relabelled pruning point, a substituted body, a header-only
  body and a deeper child without the field.
- A fresh receiver replays from genesis without the sender's checkpoint,
  derives identical claims and checkpoint at `P`, and accepts the carrier only
  against that replay.
- A forger mines a consensus-valid carrier committing the inflated value. It
  matches the forged export and is rejected only against independent replay.

CI: step "Verify pruning-point issuance carrier against fresh replay and
forged exports", for `feat/phase6-pruned-issuance-authentication-20261210`,
runs the new test and the #167 regression.

## Still unproven

- Data deletion and import: archival storage is used, and the receiver
  replays from genesis rather than importing a pruned export through IBD.
- `is_valid_pruning_point` checks depth and chain ancestry, not that `P` was
  the node's actual pruning point.
- P2P history authentication, reorganization across a pruning boundary,
  corrupted database rejection and exact UTXO-set conservation against `paid`.
- Any consensus enforcement of the field (owner decision required).
