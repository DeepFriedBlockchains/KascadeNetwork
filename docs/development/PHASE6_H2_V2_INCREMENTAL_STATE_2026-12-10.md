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

**The sink is not PoW-bound yet (review V2R-7).** Until a child exists, nothing
on chain commits to the sink's state. The audit therefore accepts a sink state
only if it is reproducible from the sink's record; a disagreement is resolved
only if the recomputed state alone matches the consensus dev-accrual ledger, and
otherwise, or with a missing/undecodable record, the node refuses to start
(V2R-1/V2R-2). On stock Simnet the dev fee is off, so that tie-break never
discriminates and any sink disagreement is a refused start. Re-deriving the
sink record from local block data (so no resync is needed) is still open.

**Trust list for the pruning point (review note).** Once its predecessor is
pruned, the pruning point's state can no longer be re-derived. It is
authenticated by (a) the startup audit against its selected child's field, or
(b) for an imported state, the import checks below. In the window right after an
import, before any block above the pruning point resolves, a present state is
accepted as imported (V2R-8); comparing it against a child body that has already
arrived is a possible hardening (re-review 0a9eb0c, low).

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

## Tests (local at 6f47599, `cargo test -p kaspa-consensus --lib`: 248 passed, 0 failed, 7 ignored; CI run 48689637698 8/8 green)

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
  and side-branch child all refused; honest offer installed; strict wire
  decoding (trailing, truncated, empty, flipped history root);
- history pruning below the pruning point, a reorganization right above it, a
  later pruning-point move and a restart with exact conservation;
- review tests v2r2, v2r3, v2r8 (restart mid fresh-pruned IBD) un-ignored and
  passing; v2r1 ignored by design (refusal, not recovery);
- daemon test `daemon_h2_v2_fresh_pruned_receiver_imports_authenticated_issuance_state`
  (`testing/integration`, feature `h2-simnet-issuance-v2-experiment`; **not
  compiled by CI**): a genuinely fresh node refuses a flipped history root
  (CommitmentMismatch), a withheld state and trailing bytes from a dishonest
  syncer, then imports from the honest syncer and follows new V2 blocks. Passes
  locally (~30 s). With the IBD step disabled the receiver never syncs.

## Cost (release build, `v2_long_chain_cost_benchmark`, manual)

| Shape | Blocks | Rule off | V2 | Overhead | V2 records+states peak |
|---|---|---|---|---|---|
| width 2 (each chain block merges 1 sibling) | 10,000 | 6.70 ms/block | 7.28 ms/block | +8.7% | 130 entries / 22.5 KB (unpruned ~20,000) |
| width 8 | 4,800 | 3.49 | 3.58 | +2.6% | 54 / 17.1 KB |
| width 16 | 9,600 | 5.66 | 5.68 | +0.4% | 36 / 18.3 KB |

Per-block work is O(mergeset) and the stored history is bounded by the pruning
window, independent of chain length. Single-run wall-clock numbers on a 4-core
cloud container; not a qualification measurement.

## Not done

- Re-derive an unusable sink record from local block data (full V2R-1 recovery).
- Run the daemon test in CI (needs the feature enabled in a focused step).
- Side-branch state audit (only the selected chain is audited).
- Approved 90/10 then 90/8/2 reward split is not in live consensus (#173 gated off);
  V2 accounts whatever consensus pays.
- Shared-network or production activation: not approved.
