# H-2 V2 integration candidate: decision record (2026-12-11)

Status: **isolated Simnet experiment, draft PR #178, not merged, not activated.**
This document is for the owner to decide what, if anything, happens next. It
changes nothing by itself.

Candidate: branch `claude/project-thread-33p76s` (PR #178) at the commit named
in the handoff (`handoffs/2026-12-10/04_H2_ISSUANCE_AUTHENTICATION.md`). Design
and full test list: `PHASE6_H2_V2_INCREMENTAL_STATE_2026-12-10.md`. Independent
reviews: `PHASE6_H2_V2_INDEPENDENT_REVIEW_2026-12-10.md` (reviewer branch
`claude/project-thread-yj96zi`).

## What V2 is

Every Simnet chain block's coinbase must carry `commitment(S(selected parent))`,
where `S` is an incremental issuance state (minted, paid, deferred, claim count,
history root) derived only from locally validated blocks. Per-block cost is
O(mergeset); no history walk. Active only when the config flag is set AND the
network is Simnet; no kaspad CLI flag (test/feature builds only).

## Proven (with evidence)

| Requirement (owner, Dec 10 10:01) | Evidence | Where it runs |
|---|---|---|
| Exact conservation, approved accounting | `paid + deferred == minted` asserted on every state; deferred == consensus dev accrual on every block | consensus lib, CI |
| Reject missing/malformed/unsupported/forged/stale/incorrect commitments | `v2_rejects_every_bad_commitment_and_accepts_the_exact_one` (+ mutation check), sibling-copy rejection | CI |
| State only from locally validated data | parent state re-derived one step and checked against the field in the parent's own coinbase; local faults fail-stop instead of disqualifying | CI |
| Pruning, reorg, restart, DB recovery | real pruning with record deletion; reorg right above the pruning point; restarts; startup audit repairs or refuses | CI |
| Tampered but decodable records, detection and recovery | records and states re-derived from block data (V2R-1, 2026-12-11); consistent double tampering of the sink refuses to start | CI |
| Bounded replay cost / DoS | release benchmarks: +0.4% to +8.7% per block (widths 2-16); worst-case mergeset 241/248 with 125 reds: +4.2% per merger; stored history bounded by the pruning window (18-23 KB) | manual, numbers in design doc |
| Red/non-DAA merges, real dev reward settlements | k = 1 reds, window-4 non-DAA, dev fee accrual + payouts; re-derivation reproduces those records exactly | CI |
| Fresh pruned import, forged states, adversarial peers | consensus-level import refusals (10+ forgery shapes); daemon test: a genuinely fresh node refuses a flipped history root, a withheld state and trailing bytes from a dishonest syncer, then syncs from an honest one | consensus: CI; daemon: focused CI step on #178 since 3ccde4c |
| Honest-majority assumption documented | design doc, "Honest-majority assumption" | doc |
| Independent non-author review | four review rounds (cbd302c, 8106cf8, a861784, 0a9eb0c); all findings fixed or pinned; the last residual (imported state vs stored child body) fixed 2026-12-11 | reviewer branch |
| Genesis-replay cohort preserved | V1 replay rule unchanged; its tests still pass. The shared attribution function was split (2026-12-11) so re-derivation can reuse it, with identical behaviour | CI |

## Not proven / limits

1. **Honest majority for fresh pruned nodes.** An imported pruning-point state is
   authenticated through its PoW-bound child. A heavier chain whose miners commit
   a wrong state within the subsidy-schedule bound would be accepted by a fresh
   pruned receiver. Only genesis replay is independent; keep the cohort.
2. **Integrity of local block data.** Recovery re-derives from stored block
   bodies, GHOSTDAG data and the dev-accrual store. If those are corrupted too,
   the audit can still refuse, but it cannot know the truth; resync is the answer.
3. **Side branches** are not audited at startup; only the selected chain.
4. **No multi-host or long soak run.** All evidence is single-host (consensus
   tests, one two-daemon test). Timings are single runs on a 4-core container.
5. **Reward split.** V2 accounts whatever consensus pays. The approved 90/10 then
   90/8/2 split is not in live consensus (#173 gated off; #183 open).
6. **Wire protocol.** P2P messages 90/91 are new and only routed when V2 is
   active on Simnet. Numbers are not coordinated with any other branch.

## Owner decisions needed

1. **Use V2 on the private Simnet MVP (#184)?** It would need an explicit config
   switch for kaspad (today feature-only) and a new Simnet profile; every node of
   that network must run it from genesis (enabling V2 on an existing database
   refuses to start, by design). Recommendation: not before the MVP's basic
   acceptance is green; then on a fresh, separately named MVP-V2 network.
2. **Integration path.** Options: (a) keep #178 as a reference only; (b) rebase
   it onto the MVP integration branch as a gated experiment; (c) none until the
   reward split (#183) is decided, since V2 must account the final split.
   Recommendation: (c) then (b).
3. **P2P message numbers 90/91**: approve or reassign before any integration.
4. Shared-network or production activation remains unapproved; nothing here asks
   for it.
