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

**Records are re-derivable from block data (V2R-1, 2026-12-11).** A chain
block's settlement record can be rebuilt from its own validated data: its
coinbase body (bound to the header merkle root), GHOSTDAG data and non-DAA
mergeset, the subsidy in each merged block's coinbase payload (the source
validation itself uses), its DAA score, and the consensus developer accrual
before and after it. Mergeset fees are not needed: validation already checked
`paid_subsidy + deferred_after == new_subsidy + deferred_before` against the real
fees, so `paid_subsidy` follows from the accrual delta, and the result is refused
if it would need negative recycled fees. The coinbase must carry the commitment
of the authenticated parent state used. Tests check that re-derivation
reproduces every record exactly, including dev accrual and payouts, red/non-DAA
merges, a block recycling a signed spend's fee, and 241-block mergesets.

**The sink is not PoW-bound yet (review V2R-7).** Until a child exists, nothing
on chain commits to the sink's state. The audit re-derives the sink record and
state from block data. It accepts the re-derived state if it agrees with every
other usable source (stored state, stored record), rewrites a missing,
undecodable or wrong record from it, and refuses to start when the stored state
and record agree with each other but not with the block data. Mid-chain, a
re-derived state authenticated by the next block's field repairs a block whose
state and record are both corrupt (previously a refused start). Only when
re-derivation is impossible does the older rule apply (record-reproducible
state, dev-accrual tie-break, else refuse).

**Trust list for the pruning point (review note).** Once its predecessor is
pruned, the pruning point's state can no longer be re-derived. It is
authenticated by (a) the startup audit against its selected child's field, or
(b) for an imported state, the import checks below. In the window right after an
import, before any block above the pruning point resolves, a present state is
accepted as imported (V2R-8) only if every stored child body that selects the
pruning point carries its commitment; otherwise the import is marked incomplete
and the next IBD fetches and authenticates it again (re-review 0a9eb0c residual,
fixed 2026-12-11). A stored body with a wrong field can force at most a
re-import (liveness, needs PoW for a child header), never acceptance.

## History pruning

V2 validation needs only the selected parent's and grandparent's states and the
parent's record. The pruning processor deletes V2 states and records of every
block it prunes (V1 keeps its records: it replays from genesis). The pruning
point keeps its state as the anchor, and the startup audit never searches below
the pruning point (V2R-3).

## Fresh pruned receiver (P2P)

A node that imports a pruning point (IBD with headers proof, or pruning catch-up)
requests `RequestPruningPointIssuanceState` (proto field 90) and receives
`PruningPointIssuanceState` (91, `bincode(IncrementalIssuanceState)`, empty =
not held). The step runs after the pruning-point UTXO set is downloaded and
**before** it is marked stable, so a refusal leaves the import incomplete and the
next IBD attempt (with any peer) redoes both. Both messages are routed only when
V2 is active on Simnet; other builds and networks treat them as unknown.

`import_simnet_issuance_v2_state` installs S(pruning point) only if: the encoding
is strict (exact length); the child is this node's PoW-authenticated selected
child of the pruning point, on its headers-selected chain, with a body matching
the header merkle root; the state names this network and pruning point;
conservation holds; `minted ≤ (daa + 1) × subsidy(0)` and `claim_count ≤ daa + 1`
(loose schedule bound); and the child's V2 field equals the state's commitment.

Operator note: a syncer built before `e07342c` does not know message 90, so a V2
receiver's IBD with it fails and it tries another peer. Run one build across a
private Simnet.

### Honest-majority assumption

The receiver trusts that the heaviest chain's miners enforced V2, exactly as it
trusts the header UTXO commitment. A heavier chain that commits an inflated state
within the schedule bound would be accepted by a fresh receiver. The schedule
bound only stops gross inflation. Only genesis replay (the qualification cohort)
is fully independent; that is why it stays.

## Tests (local at 2c110ce, `cargo test -p kaspa-consensus --lib`: see the integration candidate doc for the exact count and CI run)

`consensus/src/consensus/simnet_issuance_v2_tests.rs`, with expected states
derived independently on a rule-off witness node:

- every bad field shape rejected, exact field accepted (also when built outside
  the template, with miner bytes after it); mutation check: disabling the
  comparison fails the test;
- reorganization onto a heavier branch, cross-branch copy rejected, restart;
- real non-archival pruning, with all states and records older than two blocks
  deleted: validation still works (no history walk);
- tampering: decodable and undecodable state corruption repaired from records;
  record corruption (mid-chain and sink: decodable, undecodable, missing) repaired
  by re-derivation from block data; mid-chain state + record corruption repaired;
  sink state + record tampered consistently refuses to start;
- real developer fee accrual and payouts (permille 50, interval 4);
- red (k = 1) and non-DAA (window 4) merges, one claim per eligible source;
- pruning-point import: inflated, wrong-point, other-network, unbalanced and
  above-bound states, wrong child, swapped body, header-only child, unknown child
  and side-branch child all refused; honest offer installed; strict wire
  decoding (trailing, truncated, empty, flipped history root);
- history pruning below the pruning point, a reorganization right above it, a
  later pruning-point move and a restart with exact conservation;
- review tests v2r1, v2r2, v2r3, v2r8 (restart mid fresh-pruned IBD) un-ignored
  and passing; restart at an imported pruning point with a forged stored state
  re-imports (mutation check: disabling the child-body check fails the test);
- daemon test `daemon_h2_v2_fresh_pruned_receiver_imports_authenticated_issuance_state`
  (`testing/integration`, feature `h2-simnet-issuance-v2-experiment`; run by a
  focused CI step on the #178 branch since 3ccde4c): a genuinely fresh node refuses a flipped history root
  (CommitmentMismatch), a withheld state and trailing bytes from a dishonest
  syncer, then imports from the honest syncer and follows new V2 blocks. Passes
  locally (~30 s). With the IBD step disabled the receiver never syncs.

## Cost (release build, `v2_long_chain_cost_benchmark`, manual)

| Shape | Blocks | Rule off | V2 | Overhead | V2 records+states peak |
|---|---|---|---|---|---|
| width 2 (each chain block merges 1 sibling) | 10,000 | 6.70 ms/block | 7.28 ms/block | +8.7% | 130 entries / 22.5 KB (unpruned ~20,000) |
| width 8 | 4,800 | 3.49 | 3.58 | +2.6% | 54 / 17.1 KB |
| width 16 | 9,600 | 5.66 | 5.68 | +0.4% | 36 / 18.3 KB |

Worst-case mergeset (`v2_max_mergeset_cost_benchmark`, release, 40 rounds of 16
strands x 16 deep merged by one block; mergeset 241 of the Simnet limit 248, up to
125 reds): merger validation 20.19 ms rule off vs 21.03 ms V2 (+4.2%); all 10,280
blocks 9.09 vs 9.33 ms/block. Output in project files
`h2-v2/bench/release-max-mergeset-20261211.txt`.

Per-block work is O(mergeset) and the stored history is bounded by the pruning
window, independent of chain length. Single-run wall-clock numbers on a 4-core
cloud container; not a qualification measurement.

## Not done

- Side-branch state audit (only the selected chain is audited).
- Approved 90/10 then 90/8/2 reward split is not in live consensus (#173 gated off);
  V2 accounts whatever consensus pays.
- Shared-network or production activation: not approved.
