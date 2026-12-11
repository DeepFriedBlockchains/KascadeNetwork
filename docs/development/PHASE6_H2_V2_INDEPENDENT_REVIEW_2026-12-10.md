# H-2 V2 independent review of PR #178 (2026-12-10)

Reviewer: a Claude session that did not write PR #178 (owner H-2 requirement).
Reviewed head `3bccd04` (V2, CI run 48545837232 reported green). Earlier review
of `74f449b`: `PHASE6_H2_INDEPENDENT_REVIEW_2026-12-10.md`. Nothing here changes
the author's branch, merges, or activates consensus. V2 stays a Simnet experiment.

Evidence: local `cargo test -p kaspa-consensus --lib` (rustc 1.97, cloud
workspace), not CI. The review branch merges `3bccd04` and adds
`consensus/src/consensus/simnet_issuance_v2_independent_review_tests.rs`.
Reproduce: `cargo test -p kaspa-consensus --lib simnet_issuance -- --include-ignored`.

| Test | Result on 3bccd04 |
|---|---|
| Author V2 suite (7 tests) | pass |
| `v2r_pruned_node_restarts_and_keeps_validating` | pass |
| `v2r1_sink_record_bit_flip_is_not_promoted_over_the_authentic_state` | **fails**, `#[ignore]` |
| `v2r2_undecodable_sink_record_is_repaired_or_refused_by_the_audit` | **fails**, `#[ignore]` |
| `v2r3_startup_audit_stays_within_its_window_on_a_pruned_node` | **fails**, `#[ignore]` (checked 150 blocks from genesis for a 64-block window) |
| Earlier v1 tests `r1_…`, `r2_…`, `v2_missing_…` | still fail, on the v1 optional rule only; see below |

## Status of the earlier findings

| Earlier | V2 status |
|---|---|
| R-1 (corrupt parent record silently severs replay) | **Fixed in V2.** No silent gaps: a missing or unreadable parent state is a fail-stop, and the startup audit repairs or refuses. The v1 test still fails because the v1 path is unchanged; v1 is not consulted when V2 is on. |
| R-2 (local fault cached as invalidity) | **Fixed for state faults** by one-step authentication plus fail-stop (author test covers a tampered sink state). **Not fixed for sink record faults:** see V2R-1 and V2R-2. |
| R-3 (validity depends on local history) | Improved: missing local state now stops the node instead of judging the block. Still true for a fresh pruned node (V2R-4). |
| R-4 (quadratic walk) | **Fixed.** O(mergeset) plus a few point reads and one parent-body read per block. |
| R-5 (deferred == dev accrual) | **Adopted** as a consensus check. |
| R-6 (approved 90/10 then 90/8/2 split not in consensus) | Open, as the author's doc states. |
| R-7 (v1 prefix collision) | Moot under V2: any extra data that does not start with the field is rejected, and the template inserts it. |
| R-8 (records never pruned) | Open, and now load-bearing (V2R-3). |
| Mandatory carriage (V2 acceptance) | **Met.** Missing, short, v1-tagged and other-version fields are rejected (author `v2_rejects_every_bad_commitment…`). |

## New findings

**V2R-1 (high). The audit can replace an authentic sink state with a corrupted one.**
A decodable bit flip in the sink's settlement record (its state intact) is
correctly detected by validation as a local fault. On restart the audit has no
child field at the sink, so it cannot tell which is right. It prefers the state
recomputed from the record (`recomputed.or(stored)`), overwrites the good state,
and reports only `sink_unverified`. The honest child is then disqualified
permanently: the R-2 split again, reached through the repair path. Reproduced:
the repaired state had `minted + 7, deferred 7` against consensus dev accrual 0.
Fix: at the sink, use the R-5 invariant to break the tie
(`state.deferred == dev_accrued(sink)`), and re-attribute the sink's settlement
from its block data (body, GHOSTDAG, mergeset rewards are all present above the
pruning point) instead of trusting either copy. If still ambiguous, refuse to
start.

**V2R-2 (high). An undecodable sink record causes a fail-stop loop.** The audit
keeps the authentic state but never rewrites records, and reports nothing
actionable. The next validation reads the record, fails, and stops again. The
node can't recover without a full resync, although the record can be derived
from local block data. Fix: the audit should rebuild bad records above the
pruning point by re-attribution, or refuse to start.

**V2R-3 (high for any long run). The startup audit is unbounded on pruned nodes.**
The anchor search needs a child field, and bodies below the pruning point are
pruned. So it walks back to genesis and replays the whole chain on every start
(test: 150 blocks checked for a 64-block window). With real Simnet params,
`2 × finality` (864k blocks at 10 BPS) is larger than the pruning depth, so
every pruned node is affected. It only works because states and records are
never pruned. Once they are, the same walk ends in "no authenticated anchor" and
a pruned node refuses to start. Fix: anchor at the pruning point's stored state,
authenticated by the field in its selected child (that child is above the
pruning point and keeps its body), and clamp the window there.

**V2R-4 (blocker for "resynchronize a node"). Pruning-point IBD crash-loops.**
Code read, not executed. `import_pruning_point_utxo_set` marks the new pruning
point UTXO-valid with no V2 state (`processor.rs:2459`).
`import_simnet_issuance_v2_state` is compiled only for tests and preview builds
and is called from no IBD path. The first block above the imported pruning point
therefore hits "no local issuance state" and fail-stops, and the audit then
refuses to start. Any V2 node that has to sync from a pruning point (new node,
or one that fell behind by more than the pruning depth) cannot join. Until the
P2P state offer exists, V2 must not be enabled on the Christmas private-Simnet
profile, or nodes must sync from genesis while the chain is shorter than the
pruning depth.

**V2R-5 (low). The anchor exemption is broader than needed.** In
`simnet_issuance_v2_parent_state`, if the selected parent is the pruning point
and loading the grandparent state fails for any reason, including corruption on
a node with full history, the pruning-point state is accepted without
authentication. Limit the exemption to states installed by import, marked as
such.

**V2R-6 (low). Template fault is silent.** If the parent state faults while a
template is built, the template omits the field and the mined block is rejected.
That verdict is correct for every node, but the miner wastes work with no error.
Return an error from `build_block_template` instead.

**V2R-7 (doc).** The doc's statement that consistent state-and-record tampering
"requires forging PoW-bound data" is not true at the sink, which has no child
field yet. V2R-1 shows that even random corruption of the record can produce
that consistency once the audit "repairs" the state.

**Nit.** In `ConfigBuilder`, the doc comment for
`enable_simnet_issuance_commitment_rule` now sits on `enable_simnet_issuance_v2_rule`.

## Verified correct (code read and tests)

- Isolation: `rule_active` on both the `Consensus` wiring and inside the
  processor; `Config` default off; no kaspad flag; new prefix 99 is unique.
- One-step parent authentication: the grandparent state is bound by the field
  in the parent's coinbase, and the parent state must be reproducible from its
  record. Tampering the state alone, or the record alone, mid-chain, is detected.
- Conservation at every step, the 29B cap, per-block unique sorted sources,
  releases bounded by the deferred balance, deferred equal to consensus accrual.
- Reorg (states keyed by block), restart, red (k = 1) and non-DAA merges, live
  dev-fee payouts: author tests pass here and match my v1-era live-chain tests.
- Pruning-point import guard (test-only API): rejects forged, wrong-point,
  other-network, unbalanced and above-bound states, and wrong, swapped,
  header-only, unknown or side-branch children. The schedule bound uses
  `subsidy(0)` (the pre-deflationary base); it is a valid upper bound only while
  the deflationary curve and tail never exceed that base, which I did not prove.

## Not reviewed or not done (author's list, confirmed)

Real P2P fresh-pruned IBD with a forging peer; pruning of states and records;
side-branch state audit; long-chain storage and cost benchmarks (estimate: about
250 B per chain block, about 100 MB per day at 5 BPS, unpruned).

## Recommendation

V2's consensus logic is sound for an isolated experiment. Fix V2R-1, V2R-2 and
V2R-3 in the audit before stacking more integration work. Keep V2 off any
profile that relies on pruning-point sync until V2R-4 is closed by a real P2P
state offer. Genesis-replay qualification remains the independent reference.

## Re-review of the fixes at `7ff0671` (2026-12-10, ~19:40 UTC)

Checked on a detached checkout of `7ff0671` (author branch, which carries my
V2 tests as `7928294`). Local run:
`cargo test -p kaspa-consensus --lib simnet_issuance -- --include-ignored`,
23 passed, 1 failed (`v2r1_…`, still ignored on the author branch; see below).

| Finding | Status at 7ff0671 |
|---|---|
| V2R-1 | **Safe, not yet recoverable.** The audit no longer overwrites the authentic sink state. A sink disagreement is resolved only when the recomputed state alone matches consensus dev accrual; otherwise the node refuses to start. `v2r1_…` still fails because it asks for recovery without a resync, as intended. |
| V2R-2 | **Fixed (refuse).** An unusable sink record makes the audit refuse to start; `v2r2_…` passes. |
| V2R-3 | **Fixed.** The anchor search is clamped at the pruning point, and V2 states and records below it are pruned; `v2r3_…` passes. |
| V2R-5 | **Fixed.** The exemption applies only when the predecessor state is absent (`Ok(None)`), with a dedicated test. |
| V2R-6 | **Fixed.** The template is refused, with an error log, on a local fault. |
| V2R-4, V2R-7 | Open, as the author states. |

Residual notes:

1. **The tie-break rarely helps on stock Simnet.** Simnet ships with the dev fee
   off, so `deferred` and accrual are always 0 and the dev-accrual tie-break
   never separates the two candidates. Every sink disagreement becomes a
   refusal to start. That is safe, but recovery then means a resync.
2. **"Resync" depends on V2R-4.** On a network older than the pruning depth, a
   resync is a pruning-point IBD, which still crash-loops under V2. Until V2R-4
   is closed, a refused start has no working recovery path there. Re-deriving
   the sink record from local block data (V2R-1's remaining item) would avoid
   the resync entirely and is the cheaper fix.
3. **The pruning point's state is authenticated only at startup.** Once its
   predecessor is pruned, validation of a child of the pruning point uses the
   exemption, and the state is checked against its child's field only by the
   startup audit. That is acceptable, because children of the pruning point are
   validated almost only during import, but it belongs in the V2 doc's trust
   list.

No new defects found in the 7ff0671 changes (pruning hook, audit floor,
sink resolution, exemption, template refusal).

## Re-review of the P2P state import, `7ff0671..e07342c` (2026-12-11)

Reviewed `e07342c` (V2R-4 fix: P2P messages 90/91, IBD import before the UTXO
set is marked stable, `kaspad` experiment feature). Local evidence: the consensus
`simnet_issuance` suite on a detached checkout of `e07342c`, plus the new test
below. Daemon test: see the result line at the end of this section.

Verified correct:
- Every IBD path that imports a pruning point (`flow.rs` lines 284, 318, 329 and
  the staging path at 629) goes through `import_new_utxo_set`, which imports the
  V2 state before `async_set_pruning_utxoset_stable`. A refused state leaves the
  UTXO set unstable, so the next IBD redownloads both.
- Authentication: the child is the locally stored, PoW-checked header (hash
  recomputed from both copies), it must select the pruning point and lie on the
  headers-selected chain, and its body must match the merkle root. Decoding is
  strict (exact length, no trailing bytes). The state is a fixed-size struct, so
  bincode cannot be made to allocate. The schedule and conservation bounds are
  unchanged.
- The honest-majority assumption is unchanged and documented.
- `kaspad` gains no flag: the field is `serde(skip)` and exists only with the
  feature, and `FORGE_MODE` is compiled only with the flows feature (default off).

New finding:

**V2R-8 (high for the Christmas milestone). A restart during fresh-pruned IBD
refuses to start.** After a pruning-point import the selected chain is re-based
at the pruning point (`init_with_pruning_point`, index 0). Until the first block
above it is resolved, the sink is the pruning point, which has no child field.
The startup audit starts at `floor == tip_index`, finds no anchor, and panics
with "cannot be recovered … resync this node". Restarting a node that is still
syncing (or one that stopped after the UTXO import but before the state import)
therefore needs the database deleted. Reproduced with
`v2r8_restart_between_pruning_point_import_and_first_body_does_not_refuse_to_start`,
which re-bases the selected chain and pruning point store exactly as the import
does and fails on `e07342c` with that panic.
Fix: when no chain block lies above the pruning point, there is nothing to
authenticate yet. Accept a present pruning-point state, or, if it is absent,
clear the pruning-UTXO-set stable flag so the next IBD re-imports both, instead
of refusing to start.

Lower:

- **Isolation (policy).** `RequestPruningPointIssuanceStateFlow` is registered
  for every peer on every network and build. It answers with empty bytes when
  the rule is off, but it puts new P2P message ids 90/91 into mainnet and
  testnet binaries. Register the flow only when `simnet_issuance_v2_active()`
  (or behind the experiment feature), so non-Simnet protocol behaviour is
  byte-for-byte unchanged.
- **Mixed-version peers.** A V2 receiver syncing from a peer built before
  `e07342c` sends message 90 to a node that does not know it. IBD with that peer
  fails and falls back to others. That is acceptable for a private single-build
  Simnet, but it belongs in the operator notes.

Daemon test, run independently here (not CI): `cargo test -p kaspa-testing-integration --features h2-simnet-issuance-v2-experiment daemon_h2_v2_fresh_pruned_receiver` **passed** (1 test, 31 s; covers a flipped history root, a withheld state and trailing bytes from a dishonest syncer). It does not restart the receiver mid-IBD, so it cannot see V2R-8.

## Re-review of `6f47599` (V2R-8 fix and Simnet-only P2P gating, 2026-12-11)

Local run on a detached checkout of `6f47599`:
`cargo test -p kaspa-consensus --lib simnet_issuance -- --include-ignored`,
28 passed, 4 failed. The 4 failures are expected: the three v1-rule tests
(`r1_…`, `r2_…`, `v2_missing_…`, on the v1 path, which V2 replaces) and
`v2r1_…` (recovery without a resync, deliberately open). Both V2R-8 tests pass:
`v2r8_restart_between_pruning_point_import_and_first_body_does_not_refuse_to_start`
and the author's `v2r8_restart_without_the_pruning_point_state_marks_the_import_incomplete`.

- **V2R-8: fixed.** When the sink is the imported pruning point, the audit
  accepts a present, well-formed state for that point. If the state is absent,
  it clears the pruning-UTXO-set stable flag so IBD redoes the import.
- **Gating: fixed.** Both the IBD reply route (message 91) and the server flow
  (message 90) are registered only when `simnet_issuance_v2_mandatory` is set
  and the network is Simnet. That is the same condition as consensus
  `rule_active`. Other networks and builds treat the messages as unknown.
- **Residual (low).** At that restart point the stored pruning-point state is
  accepted without being re-checked, because the child's field may not be
  available yet. Corruption at rest in exactly that window would later surface
  as a rejected honest child of the pruning point. When the child's body is
  present, the audit could compare the state against the child's field.

No new defects in 354b0d8..6f47599.
