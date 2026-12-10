# KRN design review and decision brief (2026-12-10)

Status: review of `KRN_SELECTION_DESIGN.md` for owner decision. Nothing here is implemented in
consensus or active on any network. The unwired reference model (local commit `e118661`) stays
unpushed until the design is approved.

## 0. Owner rulings recorded so far

| Item | Ruling | Date |
| --- | --- | --- |
| Approved KRN requirements | 30,000 KCADE collateral; max 300; 24 h activation; 7-day unbonding; 72 h uptime qualification; ~30 min verification; 1 h grace; 24 h abandonment; no slashing; one eligible KRN per applicable block receives the 8% share; miner, developer and community-wallet distributions preserved | 2026-12-10 (restated) |
| No KRN reward or Standard Mode latch during reward units 1–1,500 (`krn_reward_state` takes `reward_unit`) | **Approved** | 2026-12-10 |
| 14-day minimum commitment | **Not approved.** See section 1. | |

## 1. Source of the 14-day minimum commitment

- Text: `KASCADE-SPEC.md` section 8, "Minimum commitment: 14 days - Nominal 5-BPS equivalent:
  6,048,000 units".
- History: present in the first public snapshot of the spec (`6224816`, 2026-11-04, "KASCADE
  public source snapshot", publication bot) and unchanged by the 2026-11-23 supply alignment
  (`f34a2f0`). Earlier private history is not visible from this repository.
- Approval: it does not appear in the owner's approved KRN requirement list, in
  `docs/OWNER_DECISIONS.md`, or in any recovered owner instruction. **Treat it as a draft-spec
  requirement awaiting explicit approval.** The reference model implements it only so it can be
  tested; removing it changes one constant and the unbond-eligibility check.
- Decision needed (K-C): (a) approve 14 days; (b) drop it, so unbonding can start any time
  after registration (7-day unbond still applies); (c) another value.
- Implication: without a minimum commitment, an operator can register, collect for a short
  period and leave; the 72 h qualification plus 7-day unbond already makes each ticket cost at
  least ~10 days of locked collateral, so (b) is defensible. (a) adds churn resistance.

## 2. Activation vs the spec's "no extra delay" clause (L1)

The owner list requires 24 h activation. The spec forbids "extra 24-hour activation delay after
the 72-hour qualification unless separately approved". The two are compatible only if activation
precedes qualification.

| Option | Security | Decentralization | Performance | Implementation |
| --- | --- | --- | --- | --- |
| **(a) Activation before qualification (recommended)** | 24 h maturity lets the registration settle well past merge depth before service counts | neutral | none | simplest; matches both texts |
| (b) After qualification | same maturity, but later | delays new entrants by 24 h more | none | contradicts spec unless separately approved |
| (c) Both | strongest maturity | slowest entry (~4 days) | none | contradicts spec |

## 3. All unresolved decisions

Recommendation in bold. "Impl." = implementation complexity.

| ID | Decision | Options | Recommendation and implications |
| --- | --- | --- | --- |
| C1 | Consensus clock | (a) DAA score; (b) past median time; (c) reward ordinal | **(a)**. Deterministic and monotonic on the selected chain; tracks time within the difficulty-adjustment lag (section 7). (b) is miner-adjustable within timestamp tolerance. (c) inherits the unresolved slot-ownership problem. |
| L1 | Activation placement | see section 2 | **(a)** |
| L2 | "Continuous" service | (a) gap > 1 h grace restarts the 72 h streak; (b) any missed 30-min check restarts | **(a)**. (b) lets brief censorship or congestion (section 5) reset qualification; (a) tolerates one missed heartbeat. |
| L3 | Grace start | (a) 1 h after last proof; (b) 1 h after first missed interval (1.5 h) | **(a)**. Matches "1-hour grace before reward suspension" literally; simpler. |
| L4 | Requalification | (a) new 72 h streak only; (b) also repeat 24 h activation | **(a)**. Spec: "restore and requalify for 72 hours". |
| L5 | Commitment start | (a) registration; (b) activation; (c) first eligibility | **(a)** if K-C is approved. Least ambiguous and reorg-stable. |
| L6 | Unbond before eligibility | allowed after commitment from Pending/Qualifying | **Allow**. Otherwise a never-qualifying operator's collateral is stuck. |
| V1 | Liveness proof | (a) signed heartbeat; (b) challenge-response; (c) peer attestations; (d) oracle (rejected) | **(a) now, with (b) as a later upgrade**. See section 5. |
| R1 | Registration format | (a) bond output + payload; (b) locked existing UTXO; (c) covenant/timelock | **(a)**. See section 6. |
| I1 | KRN identity | (a) hash of collateral outpoint; (b) raw outpoint; (c) hash of service key | **(a)**. Uniqueness of collateral becomes structural; domain-separated. |
| I2 | Reuse across positions | reject reused service key; reject reused reward script | **Reject reused service key; allow shared reward script** (spec does not forbid one payout address for several funded positions). |
| S1 | Eligible-set snapshot | (a) selected-chain ancestor at depth D; (b) selected parent; (c) epoch freeze every E DAA | **(a) with D ≥ merge depth**. (b) lets the settling miner influence the set through which registry transactions it merges. (c) adds churn lag. D awaits the 5 BPS merge-depth audit. |
| Q1 | 300-cap ordering | five options, section 4 | **(a)** |
| O1 | Lottery order within the capped set | KrnId ascending; or Q1 cap order | **KrnId ascending**. Order-independent of cap history; with a uniform mapping, ordering does not change odds. |
| E1 | Seed | five options, section 5 | **(a), conditional on unique reward-slot ownership** |
| M1 | Winner mapping | (a) Lemire per 64-bit word + 256-bit fallback; (b) exact rejection with rehashing; (c) single 256-bit multiply | **(a)**. Deviation < 2^-223 for n ≤ 300, bounded work, no new hasher. (c) is equivalent in practice and simpler; acceptable alternative. |

## 4. Q1: the five 300-cap ordering options

Applies only when more than 300 positions are Eligible or in Grace at the snapshot.

| Option | Rule | Security | Decentralization | Performance / impl. |
| --- | --- | --- | --- | --- |
| **(a) FIFO by `eligible_since`, ties by KrnId (recommended)** | Longest continuously eligible first; a suspended KRN keeps its date, an abandoned one requalifies with a new date | Not grindable: the date comes from service history | Favors incumbents; newcomers wait for exits | O(n log n) per snapshot over ≤ registry size; date already tracked |
| (b) Lowest KrnId | Sort by id, take 300 | **Grindable**: ids derive from outpoints, which operators can regenerate cheaply to obtain low ids | Rewards grinding, not service | Simplest |
| (c) Earliest registration | Sort by registration DAA | Not grindable | Entrenches early registrants even if they were offline for long periods | Simple |
| (d) Seeded random subset per reward event | Draw 300 from all eligible with the event seed | As strong as the seed | Fairest rotation across all eligible operators | Extra hashing per event; eligibility becomes probabilistic, harder for operators to reason about |
| (e) Refuse registrations beyond 300 positions | Registry hard-capped | Not grindable | Strongest incumbency; churned-out slots must be reclaimed by abandonment rules | Does not bound eligibility if positions churn between states; complicates registry accounting |

## 5. Lottery seed (E1) evaluation

Recommended seed: `H(domain || hash of selected-chain block at depth ≥ D below the settling block || reward_unit)`.

| Threat | Assessment |
| --- | --- |
| Settling-miner manipulation | Neither input is under the settling miner's control **if `reward_unit` is unique and not miner-selectable**. With the current DAA-score slot mapping (#173 open decision 1), a miner's parent selection can shift the unit among a few values and therefore choose among a few winners. A miner who also runs a KRN raises its win probability from about 1/n to about k/n for k reachable units. **E1(a) must not be activated before unique slot ownership is decided.** |
| Old-block grinding / withholding | The miner of the depth-D block can discard valid blocks whose hash disfavors its KRN, at the cost of that block's reward. If each old block seeds m reward units, the maximum gain per reroll is about 0.08·m of a block reward. Withholding is irrational while m < ~12.5 and the snapshot set is not yet known when the old block is mined. Requirement: bind the seed so that each old block seeds a bounded number of units (≈1 with per-unit chain ancestry), and never use one beacon for a long epoch (this weakens option (b)). |
| Reorganizations | With D ≥ merge depth, the seed block and snapshot cannot change without a reorg deeper than the merge window. Shallower reorgs recompute the same winner. Deep reorgs recompute deterministically from the new chain; Standard Mode is stored per block, not as a process latch. |
| Predictable winners | Winners are known about D blocks in advance. Because payment is determined by the snapshot, attacking a predicted winner's node does not redirect its reward. Predictability does let a miner time withholding or parent selection; this is covered by the two rows above. |
| Selection bias | Hash output assumed uniform; M1(a) mapping deviation < 2^-223. No "closest without going over" bias. |
| Alternatives | (b) epoch beacon: larger grinding payoff per beacon. (c) commit-reveal/VRF: removes miner influence but adds withholding games among operators and new messages. (d) VDF: removes grinding, needs new primitives and costly verification at 5 BPS. (e) current block hash: rejected, directly grindable. |

## 6. Signed heartbeat (V1a) evaluation

Heartbeat = transaction signed by the KRN's registered service key over
`(domain, network id, KrnId, referenced selected-chain block hash)`, with the reference no older
than a fixed depth window.

| Concern | Assessment and required rule |
| --- | --- |
| Replay | Cross-network replay blocked by network id and domain. Cross-KRN replay blocked by KrnId and per-KRN key. Old heartbeats expire with the reference window. Within a window, consensus counts at most one proof per KRN per verification interval, so duplicates add nothing. |
| Proof time | The proof time is the referenced block's DAA score, not inclusion DAA. A proof cannot be forward-dated (the block must exist) and back-dating only hurts the operator. Delayed inclusion within the window still counts. |
| Fees | 300 KRNs × 48 per day = 14,400 heartbeats/day. Each must pay a normal fee to prevent spam; operator cost is 48 small fees per day per KRN. Owner decision: ordinary fee, or a fixed small minimum. |
| Network overhead | About 0.17 tx/s against a measured inclusion of ~489 TPS and an estimated ceiling near 1,500 TPS for simple spends: well under 0.1% of capacity. With ML-DSA-65 signatures (3,309 B) still small, but mass must be budgeted. |
| Spam / DoS | Mempool must check that the KrnId is registered before verifying the signature, and rate-limit to one pending heartbeat per KRN per interval. |
| Missed heartbeats | One missed 30-min heartbeat is absorbed by the 1 h grace under L2(a)/L3(a). Sustained congestion is mitigated by fee priority. |
| Eligibility manipulation (censorship) | A miner-operator could censor competitors' heartbeats to suspend them. Suspension requires no included proof for 1 h, i.e. censoring essentially all blocks for an hour; partial censorship only delays inclusion, and the reference-window rule preserves the original proof time. Residual risk scales with censoring hashrate share. |
| What it does not prove | A heartbeat proves an online key that has seen the chain. It does not prove that the operator runs a serving node; a signer could follow the chain through a third party. Option (b) challenge-response can close this gap later. Document this limitation publicly before launch. |
| Key separation | The service key must be distinct from the collateral key, so a compromised service host cannot move collateral. |

## 7. Bond outputs (R1a): collateral and unbonding without slashing

No bond, registry or unbond transaction exists in code yet. These are the properties consensus
must enforce. The reference model satisfies the state-level ones (it has no path that reduces
collateral), but script-level enforcement is unimplemented and therefore **not confirmed**.

1. Registration creates a bond output of exactly 30,000 KCADE from mature, spendable,
   transparent funds; any other amount is invalid.
2. The bond script class has exactly one spend path: unbond release, valid only when an unbond
   request by the operator key is in the selected past, the minimum commitment (if approved) has
   elapsed at request time, and release DAA ≥ request DAA + 3,024,000.
3. Release pays to an operator-signed output; no other key (developer, community, KRN, miner)
   can satisfy the script. There is no path that pays any part of the bond elsewhere: **no
   slashing**. Whether the release fee is deducted from the bond or paid by another input is an
   owner choice; a fee is not slashing but should be explicit.
4. Bond outputs remain in the UTXO set and in supply accounting; they are never burned.
5. Registry state (registration, proofs, unbond requests) must be committed and recoverable at
   the pruning point so a fresh pruned receiver can recompute eligibility without trusting the
   sender. This links to the #167 pruning-authentication work and must be designed before
   activation.
6. Lost operator keys lock the bond permanently, as with any UTXO. Document this.

## 8. DAA-based timing

| Condition | Effect | Bound / mitigation |
| --- | --- | --- |
| Variable block production at constant hashrate | DAA score increments per DAA-counted merged block; random arrival averages out | Negligible over 30 min and longer |
| Hashrate drop or spike | Blocks arrive slower or faster until the difficulty window catches up; DAA time drifts from wall time only during the adjustment lag | Drift per event is about the length of the difficulty window. Must be measured on the 5 BPS profile with the signed difficulty-transition fixtures (#162) before approval. |
| Timestamp manipulation | Affects difficulty and therefore DAA rate, within median-time and deviation rules | Bounded by the timestamp tolerance still to be chosen for 5 BPS (spec section 12) |
| Non-DAA (anticone-too-large) blocks | Do not advance DAA score | Durations count DAA, so they are unaffected |
| Reorganizations | A block's DAA score is fixed by its past; reorgs change which events are on the selected chain | State is recomputed per chain. A heartbeat dropped by a reorg can be re-included and still count via its reference time. |
| Monotonicity | DAA score increases along the selected chain | Events at a lower DAA are rejected by the model |

Recommendation: approve C1(a), and add a measurement step that runs the KRN timing constants
against hashrate-swing fixtures and reports the worst wall-clock drift for 1 h, 24 h, 72 h and
7 days.

## 9. Prerequisites before any activation

1. Unique reward-slot ownership (finite-emission open decision 1).
2. Merge-depth and timestamp-tolerance audit at 5 BPS (sets D and the reference window).
3. Registry commitment for pruned receivers (section 7, item 5).
4. Independent security review of the state machine, seed and bond script (spec section 27).
