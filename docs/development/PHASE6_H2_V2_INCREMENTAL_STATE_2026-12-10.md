# H-2 V2: mandatory incremental issuance-state commitments (Simnet only, 2026-12-10)

Owner approval 2026-12-10 10:01 UTC: isolated Simnet implementation and testing
of the V2 incremental issuance state with mandatory commitments, inside the
experimental profile only. No migration anchor, no public activation, no
production consensus change. The genesis-replay qualification cohort is
unchanged. PR #178 stays a draft.

## Gate

`Config::simnet_issuance_v2_mandatory` (`ConfigBuilder::enable_simnet_issuance_v2_rule`)
AND `NetworkType::Simnet`, rechecked inside the virtual processor. kaspad exposes
no flag. With V2 on, the V1 optional rule is not consulted.

## Rule

Every chain block's coinbase miner extra data must start with the 34-byte V2
field (`u16 LE 2 || commitment`). The commitment must equal the commitment of the
selected parent's incremental issuance state. Missing, malformed, unsupported
(any other version, including V1), forged, stale and incorrect fields disqualify
the block.

The block's own state is `apply(S(selected parent), own settlement)`, where the
settlement is attributed from this node's validated mergeset
(`attribute_settlement_claims`). Exact conservation is checked at every step
(`paid + deferred == minted`, cap `MAX_SOMPI` = 29B KCADE, per-block sorted unique
sources, releases within the deferred balance), and the state's deferred
liability must equal consensus dev accrual (`dev_accrued`). State and settlement
record are written in the same batch as the block's UTXO-valid status. The
mining template inserts the field automatically.

Cost per block: O(mergeset) plus three point reads. No history walk.

## Local faults are not verdicts (independent review R-2)

Before using S(selected parent) the node re-derives it in one step from the
grandparent state and the parent's settlement record, and checks the
grandparent state against the field carried in the parent's own coinbase. If
the parent state is missing, unreadable, not reproducible or contradicted, that
is a local fault: the node fail-stops (panic) instead of disqualifying the block
being validated, so no wrong verdict is cached. On restart, the startup audit
over the last `max(2 × finality depth, 64)` chain blocks repairs states from
records authenticated by on-chain fields, or refuses to start
("cannot be recovered … resync"). Enabling V2 on a database that ran without it
therefore refuses to start rather than silently diverging.

Still trusted locally: a state AND its record tampered consistently with each
other and with the next block's field, which requires forging PoW-bound data.

## Fresh pruned receiver

`import_simnet_issuance_v2_state(state, child)` (test/preview builds only)
installs S(pruning point) from a peer offer only if: the child is this node's
PoW-authenticated selected child of the pruning point, on its headers-selected
chain, with a body matching the header merkle root; the state names this
network and pruning point; conservation holds; `minted ≤ (daa + 1) × subsidy(0)`
and `claim_count ≤ daa + 1` (loose schedule bound); and the child's V2 field
equals the state's commitment.

### Honest-majority assumption

The receiver trusts that the heaviest chain's miners enforced V2, exactly as it
trusts the header UTXO commitment. A heavier chain that commits an inflated state
within the schedule bound would be accepted by a fresh receiver. The schedule
bound only stops gross inflation. Only genesis replay (the qualification cohort)
is fully independent; that is why it stays.

## Tests (local, `cargo test -p kaspa-consensus --lib`: 238 passed, 0 failed, 2 ignored)

`consensus/src/consensus/simnet_issuance_v2_tests.rs`, with expected states
derived independently on a rule-off witness node:

- every bad field shape rejected, exact field accepted (also when built outside
  the template, with miner bytes after it); mutation check: disabling the
  comparison fails the test;
- reorganization onto a heavier branch, cross-branch copy rejected, restart;
- real non-archival pruning, with all states and records older than two blocks
  deleted: validation still works (no history walk);
- tampering: decodable and undecodable state corruption repaired from records;
  record corruption reported; sink fault detected before validation and repaired;
  state + record corruption refuses to start;
- real developer fee accrual and payouts (permille 50, interval 4);
- red (k = 1) and non-DAA (window 4) merges, one claim per eligible source;
- pruning-point import: inflated, wrong-point, other-network, unbalanced and
  above-bound states, wrong child, swapped body, header-only child, unknown child
  and side-branch child all refused; honest offer installed.

## Not done

- Real P2P fresh-pruned IBD: needs an IBD step and a P2P message carrying
  S(pruning point), plus a daemon test with a forging syncer. An attacker chain
  forked at the pruning point is refused by an already-synced node
  (`PruningViolation`), so the honest-majority case needs a genuinely fresh receiver.
- Pruning of states and records below the pruning point (only recent ones are needed).
- Side-branch state audit (only the selected chain is audited).
- Approved 90/10 then 90/8/2 reward split is not in live consensus (#173 gated off);
  V2 accounts whatever consensus pays.
- Independent review of V2 itself (the R-series covered 74f449b).
