# H-2: isolated Simnet issuance commitment rule (2026-12-10)

Owner decision H-2 (docs/OWNER_DECISIONS.md on the #171 branch) approves an
isolated Simnet implementation and testing of a consensus rule that rejects
incorrect historical issuance commitments. This change implements that rule
for Simnet only. No production, testnet or devnet behaviour changes, no
migration anchor, no monetary change.

## Rule

A chain block may carry an `IssuanceCommitmentField` (34 bytes, v1) as the first
bytes of its coinbase miner extra data. With the rule enabled on Simnet, a block
carrying the field is qualified for the selected chain only if the field equals
the `IssuanceCheckpoint` the node derives itself, by replaying the settlement
claims of every block on that block's selected chain from genesis through its
selected parent. A mismatch is `RuleError::BadSimnetIssuanceCommitment` and the
block is `StatusDisqualifiedFromChain`, like any other chain-qualification
failure (bad UTXO commitment, bad coinbase).

- No trusted developer, checkpoint, sender or authority: each node replays from
  blocks it validated itself.
- Exact conservation is inherited from `IssuanceCheckpoint`: `paid + deferred ==
  minted`, cap `MAX_SOMPI` (29B KCADE), no duplicate reward source.
- Optional field. A block without it is not checked. Mandatory carriage (for
  example on every pruning point's selected child) needs a separate decision.

## Implementation

- `consensus/src/processes/issuance_commitment_rule.rs`: the gate
  (`rule_active`: enabled AND Simnet), field extraction, verification.
- `consensus/src/model/stores/simnet_issuance_replay.rs`: per-chain-block record
  of the claims and developer release the block's own coinbase settled. New
  prefix `KascadeSimnetIssuanceReplay = 98`. Written only when the rule is active.
- `utxo_validation.rs::verify_simnet_issuance_commitment`: after the coinbase is
  verified to be exactly the expected coinbase, attribute it with
  `CoinbaseManager::attribute_settlement_claims` (deferred-before taken from the
  selected parent's dev accrual), and check any carried field against the replay.
  The record is committed in the same batch as the block's UTXO-valid status.
- `Config::simnet_issuance_commitment_rule` / `ConfigBuilder::enable_simnet_issuance_commitment_rule`.
  The processor re-checks the Simnet gate (defense in depth, as N-3 did for
  relay intervals). **kaspad does not expose it**: there is no CLI flag, so no
  running node can enable it. Only tests can.

## Tests (run locally 2026-12-10, `cargo test -p kaspa-consensus --lib`)

- `simnet_rule_accepts_replayed_commitment_and_disqualifies_forgeries_across_restart`:
  balanced-inflation forgery is consensus-valid on a rule-off control node and
  disqualified on the rule node; relabelled point rejected; honest carrier
  (with miner bytes after the field) becomes the sink; stale field for an earlier
  parent rejected; after a database reopen the persisted replay still rejects a
  forgery and accepts the honest commitment.
- `simnet_rule_rejects_commitment_copied_from_a_sibling_branch`: an honest field
  for branch A is rejected on branch B; B's own field qualifies its child and the
  receiver reorganizes onto B.
- `rule_setting_is_ignored_off_simnet`: devnet with the setting on, and Simnet
  with it off, both leave the rule inactive.
- Unit tests for the gate, field extraction, every alteration (inflation, omitted
  claim, omitted release, wrong parent, stale prefix, other genesis, above cap)
  and the replay record store.
- Mutation check: disabling the field comparison makes both integration tests fail.

## Not proven / open

- Pruning: the replay walks the selected chain to genesis. A node that cannot
  (pruned history, pruned import) rejects every field-carrying block it cannot
  verify. That fails closed but can diverge from archival nodes. Pruned
  receivers still need an authenticated retained checkpoint; the rule gives them
  the honest-majority PoW assumption only for blocks they can replay.
- Cost is O(selected-chain length) per field-carrying block. Acceptable for
  Simnet exercises, not for production.
- P2P history authentication, real pruning and fresh pruned import, reorgs
  across a pruning boundary, corrupted-DB rejection and independent adversarial
  review remain open H-2 requirements.
- Miner extra data that happens to start with `01 00` and is at least 34 bytes
  long is read as a field. Ordinary user-agent text does not.

## Adversarial review

See `PHASE6_H2_ADVERSARIAL_REVIEW_2026-12-10.md`: three fixes (corrupt-record
crash, pruning-dependent walk, cycle guard), pinned limits, the incremental
issuance-state model and the fresh pruned receiver design.
