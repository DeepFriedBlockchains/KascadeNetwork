# KRN lifecycle and selection design (draft, 2026-12-10)

Status: DRAFT FOR OWNER REVIEW. Nothing here is active on any network.

`KASCADE-SPEC.md` section 9 says "Before coding, create `KRN_SELECTION_DESIGN.md`" and "Do not
implement selection until this design is reviewed". This document comes first. The code
written with it, `consensus/src/processes/krn.rs`, is a pure, unwired reference model.
No consensus path calls it. `krn_reward_state_stub` still returns `NoneRegistered`, and
`FiniteEmissionParams` is still `DISABLED` on every network. Each item marked
**PENDING OWNER APPROVAL** lists its options. The model implements the option labelled
"model", only so tests can pin it down. Choosing that option for the model is not approval.

## 1. Approved requirements

These come from `KASCADE-SPEC.md` sections 5, 8, 9 and 25, and from the owner's instruction
of 2026-12-10.

| Requirement | Value | Source |
| --- | --- | --- |
| Collateral per KRN | exactly 30,000 KCADE (`30_000 * SOMPI_PER_KASPA` Kazmi) | spec 8, invariant 9 |
| Simultaneously eligible KRNs | at most 300 | spec 8, invariant 10 |
| Selection weight | one ticket per eligible KRN; extra collateral gives no weight | spec 8, 9 |
| Activation | 24 h | owner (the spec allows it only "if separately approved") |
| Qualification | 72 continuous hours of verified service | spec 8 |
| Minimum commitment | 14 days | spec 8 |
| Voluntary exit | 7-day unbond after the minimum commitment | spec 8, owner |
| Verification interval | about 30 minutes | spec 8, owner |
| Grace before reward suspension | 1 h | spec 8, owner |
| Abandonment | 24 continuous hours offline means removal from eligibility | spec 8, owner |
| Slashing | none; downtime never confiscates collateral | spec 8, invariant 11, owner |
| Winner per applicable reward event | one eligible KRN takes the whole 8% share | spec 9, owner |
| Standard Reward Mode | entered permanently at the first eligible-KRN reward event; never reverts | spec 5, invariant 12 |
| Zero eligible after Standard Mode | 8% goes to the KASCADE Community Fund; returns to selection when KRNs return | spec 5, 7, invariant 13 |

## 2. Consensus clock: DAA score at 5 BPS

Consensus logic never reads wall-clock time or node-local data. Every duration is a count of
DAA score at the 5 BPS target, so 1 second = 5 DAA.

| Duration | Seconds | DAA at 5 BPS | Check |
| --- | --- | --- | --- |
| Verification interval, 30 min | 1,800 | 9,000 | 1,800 × 5 |
| Grace, 1 h | 3,600 | 18,000 | 3,600 × 5 |
| Activation, 24 h | 86,400 | 432,000 | 86,400 × 5 |
| Abandonment, 24 h | 86,400 | 432,000 | 86,400 × 5 |
| Qualification, 72 h | 259,200 | 1,296,000 | 3 × 432,000 |
| Unbonding, 7 days | 604,800 | 3,024,000 | 7 × 432,000 |
| Minimum commitment, 14 days | 1,209,600 | 6,048,000 | 14 × 432,000 |

These match the spec's nominal figures (9,000; 18,000; 1,296,000; 3,024,000; 6,048,000). The
unit tests check the arithmetic.

**PENDING OWNER APPROVAL (C1): clock source.**

- (a) DAA score (model). It is deterministic, increases monotonically along the selected
  chain, and is already used for activation. It counts blocks, not seconds. If hashrate drops
  sharply, real time runs ahead of it until the DAA window readjusts difficulty. The spec's
  "audit correct consensus clock" note also applies to it.
- (b) Past median time. It is consensus-validated and tracks seconds. However, miners can
  shift it within the timestamp-deviation tolerance, and that tolerance is not chosen for 5 BPS
  yet (spec section 12).
- (c) A reward-unit or claim ordinal, as in the finite-emission slot mapping. It has the same
  DAG gaps as (a) and is not unique until slot ownership is decided.

## 3. Lifecycle state machine

Each KRN position is a record keyed by `KrnId`. Its state changes only through:

- explicit events at a DAA score: `register`, `observe_service`, `request_unbond`;
- `advance(daa)`, which applies every timeout that is due.

Events must arrive in non-decreasing DAA order. An event at a lower DAA is rejected, which
makes the machine order-sensitive and therefore deterministic. Before each event, the machine
advances to that event's DAA. It applies each timeout at its exact deadline, one at a time.
So the final state does not depend on how often `advance` is called.

```
register(30K exact) -> Pending --(activation 24h)--> Qualifying{streak: None}
Qualifying{None} --service proof t--> Qualifying{Some(t)}
Qualifying{Some(s)} --(gap > grace)--> Qualifying{None}       (streak broken, restart)
Qualifying{Some(s)} --(s + 72h, still live)--> Eligible
Eligible  --(last proof older than interval)--> Grace          (still eligible)
Grace     --(last proof older than grace)--> Suspended         (no tickets)
Suspended --(last proof at least 24h old)--> Abandoned         (removed; collateral untouched)
Grace/Suspended --service proof--> Eligible
Abandoned --service proof t--> Qualifying{Some(t)}             (requalify 72h)
any bonded state --request_unbond (after 14d commitment)--> Unbonding{release}
Unbonding --(7d)--> Released                                   (full collateral returned)
```

Boundary conventions (model):

- Let `gap = now - last_proof`.
- Grace starts when `gap > interval`.
- Suspension starts when `gap > grace`.
- Abandonment happens when `gap >= abandonment`.
- Qualification completes at `streak_start + 1,296,000`, provided `gap <= grace` at that DAA.
  If a lapse and qualification fall on the same DAA, the lapse wins.

No state or event reduces the collateral. There is no slashing variant.

**PENDING OWNER APPROVAL:**

- **L1: where the 24 h activation sits.** The spec says "no extra 24-hour activation delay
  after the 72-hour qualification unless separately approved".
  - (a) Before qualification, as a registration-maturity window during which reorg risk on
    the registration settles (model).
  - (b) After qualification, as an extra wait between qualifying and receiving tickets.
  - (c) Both.
- **L2: what "continuous" means.**
  - (a) Any gap longer than the 1 h grace restarts the 72 h streak (model).
  - (b) Any missed 30-minute verification restarts it.
- **L3: when the grace period starts.**
  - (a) It is measured from the last successful proof, so suspension comes 1 h after it
    (model).
  - (b) It starts after the first missed interval, so suspension comes 1.5 h after the last
    proof.
- **L4: what requalification needs.**
  - (a) An abandoned KRN requalifies with a new 72 h streak and no second activation delay
    (model; the spec says "restore and requalify for 72 hours").
  - (b) It repeats the 24 h activation as well.
- **L5: what the minimum commitment counts from.**
  - (a) Registration DAA (model).
  - (b) Activation.
  - (c) First eligibility.
- **L6: unbonding from Pending or Qualifying.** The model allows it once the commitment has
  elapsed. An earlier withdrawal before activation is not allowed.

## 4. Proving liveness on-chain

The spec asks for "peer/connectivity/service checks". Consensus can verify only data that is
in the DAG. Peer-to-peer reachability is subjective and cannot be a consensus input.

**PENDING OWNER APPROVAL (V1):**

- (a) **Heartbeat transaction.** About every 30 minutes, the operator's service key signs a
  recent selected-chain block hash, which must be no older than a set depth. This proves key
  liveness and DAG synchronisation. It does not prove that the node serves peers.
  - Load at 300 KRNs: about 14,400 transactions per day.
  - Recommended as the simplest option a full node can verify.
- (b) **Challenge-response.** The challenge comes from an old block hash, and the KRN must
  answer within a window with data only a synced, serving node holds. It is stronger, but it
  needs a new proof format and benchmarking at 5 BPS.
- (c) **Peer attestations from other KRNs, with a threshold.** It measures connectivity, but it
  invites collusion and Sybil attestation. It also needs committee rules.
- (d) **An off-chain oracle or developer-run checker.** It is not acceptable. It conflicts with
  "no consensus developer emergency key" and with fair, independent operation.

The model takes observations as abstract `observe_service(id, daa)` events. It is agnostic to
which option is chosen.

## 5. Registration transaction format

**PENDING OWNER APPROVAL (R1):**

- (a) **A new KRN subnetwork or payload transaction.** It moves exactly 30,000 KCADE into a
  bond output with a new script class that only the unbond-release path can spend. It also
  carries the operator key, service key and reward script.
- (b) **A registration that references an existing mature UTXO without moving it.** A
  consensus store marks the UTXO as locked, and spending it deregisters the KRN.
- (c) **A covenant or timelock script with no new consensus store.** Current script opcodes
  cannot express "spendable 7 days after an unbond request", so this would need opcode
  changes.

Under all options:

- the collateral must be mature, spendable, transparent funds (spec section 13);
- the amount must be exactly 30,000 KCADE, which the model enforces;
- the operator retains ownership.

## 6. Identity, duplicates and Sybil handling

- `KrnId` is 32 bytes. **PENDING (I1):**
  - (a) a domain-separated hash of the collateral outpoint (transaction id and index), which
    makes "unique collateral" structural (model assumes a caller-supplied 32-byte id);
  - (b) the raw outpoint bytes;
  - (c) a hash of the service key.
- The eligible-set function rejects a duplicate `KrnId`. Under (a), one collateral cannot back
  two positions.
- Multiple KRNs per operator are allowed only with separate collateral and an independent
  service identity (spec section 8). **PENDING (I2):** whether consensus also rejects a reused
  service key or reward script across positions. Rejecting a reused service key is cheap.
  Rejecting a reused reward script would stop an operator from paying several KRNs to one
  address, which the spec does not forbid.
- Sybil cost is linear: each ticket needs 30,000 KCADE bonded for at least 14 days, plus a
  live service key. Extra collateral buys no weight. No hardware is locked in (spec section 8).

## 7. Eligible-set snapshot, the 300 cap and canonical ordering

- **Snapshot (S1, PENDING).**
  - (a) Model. The eligible set for a reward event is the KRN registry state at the DAA score
    of the snapshot block, which is the selected-chain ancestor at depth `D` below the
    settling block. Only registry events accepted at or before that block count.
  - (b) The selected parent's state.
  - (c) An epoch snapshot frozen every `E` DAA.

  Depth `D` is not chosen. It should be at least the merge depth, so the snapshot cannot be
  reorganised by a block that is still allowed to merge. That depth awaits the 5 BPS audit
  (spec section 12).
- **The 300 cap (Q1, PENDING).** When more than 300 KRNs are Eligible or Grace:
  - (a) FIFO by `eligible_since`, then by `KrnId` ascending (model). A suspended KRN keeps its
    `eligible_since`, so on return it can displace a newer KRN.
  - (b) Lowest `KrnId` first. This is simple, but ids can be ground.
  - (c) Earliest registration.
  - (d) A seeded random subset per event. This is fair, but it churns.
  - (e) Refuse new registrations once 300 positions exist. This does not bound eligibility
    when positions churn.
- **Canonical order (O1, PENDING).** The capped set is sorted by `KrnId` ascending, byte-wise
  lexicographic (model). An alternative is to keep the cap order from Q1. Ids are unique, so
  ties cannot occur.

## 8. Entropy and miner-grinding resistance

`select` takes a 32-byte seed from the caller. **PENDING (E1): seed source.**

- (a) `H(domain || hash of the selected-chain block at depth >= D || reward_unit)` (recommended).
  The settling miner controls neither input, so it cannot grind the seed by changing the
  coinbase or the nonce. The miner of the old block could grind that block's hash, but only
  by knowing a future eligible set and giving up block rewards. That bias is bounded by the
  share of blocks it controls.
- (b) The same as (a), but with an epoch beacon: one old block hash per epoch, mixed with the
  unit.
- (c) A commit-reveal scheme or VRF from KRN operators. It is stronger, but it needs new
  on-chain messages and rules for withholding.
- (d) A VDF over an old block hash. It removes the remaining grinding, but it is costly and
  needs new primitives.
- (e) The current block or the selected parent hash. It is **rejected**: the miner could
  grind it directly.

Within the seed, `reward_unit` should be the unique slot ordinal once slot ownership is
decided. Until then, a miner's parent choice could shift the DAA score slightly, which
`PHASE6_FINITE_EMISSION_CORRECTION_2026-12-10.md` notes.

## 9. Unbiased winner mapping

The spec forbids "closest without going over" if it is biased. `select(n, seed)`:

1. Read the seed as four big-endian 64-bit words `w0..w3`.
2. For each word in turn, use Lemire's method:
   - compute `m = w * n` as a 128-bit product;
   - accept `m >> 64` when `low64(m) >= (2^64 mod n)`.

   Accepted results are exactly uniform over `0..n`.
3. If all four words are rejected, use the full seed `x` as a 256-bit integer and return
   `floor(x * n / 2^256)`. All four are rejected with probability below `(n / 2^64)^4`, which
   is under `2^-223` for `n <= 300`. The fallback's own bias is below `n / 2^256`.

So the total deviation from uniform is below `2^-223`, with no unbounded loop and no extra
hashing. **PENDING (M1):**

- (a) This mapping (model).
- (b) Exact rejection sampling with more words from a domain-separated hash of
  `seed || counter`. It needs a new hasher in `kaspa-hashes`.
- (c) A single 256-bit wide multiply. Its bias is below `n / 2^256`.

## 10. BlockDAG and reorg behaviour

- Selection is a pure function of (registry state at the snapshot block, seed, reward unit).
  Each node computes the same winner for the same settling block.
- On a reorg, the registry, the `standard_mode_entered` flag and the winner are recomputed
  from the new selected chain. Nothing about them is node-local.
  - The flag must be stored per block, for example with the issuance checkpoint, and derived
    from the selected parent. It must never be a process-global latch.
  - So a reorged-away first KRN event does not leave Standard Mode entered on the new chain.
- Mode source: in the finite-emission correction the mode is taken from the settling block
  (open decision 2 there). KRN selection follows the same block.
- **Permanence.** `krn_reward_state` sets the flag only on a real KRN reward event: a unit
  above 1,500 with a non-empty eligible set. Once the flag is set, the function never returns
  `NoneRegistered` for units above 1,500. So Bootstrap Mode cannot return on that chain.

## 11. Mapping to `KrnRewardState`

`krn_reward_state(reward_unit, standard_mode_entered, eligible_sorted, seed)` returns:

| unit | entered | eligible | state | next entered |
| --- | --- | --- | --- | --- |
| <= 1,500 | any | any | `NoneRegistered` (Bootstrap is forced; no KRN event) | unchanged |
| > 1,500 | false | empty | `NoneRegistered` (90/10) | false |
| > 1,500 | any | non-empty | `Eligible(winner reward script)` (90/8/2) | true |
| > 1,500 | true | empty | `AllOffline` (90/8 KCF/2) | true |

The function takes `reward_unit` in addition to the inputs in the brief. Without it, a KRN
that is eligible during units 1–1,500 would set the flag even though no KRN reward is paid.

## 12. Deterministic test vectors

The tests in `krn.rs` pin these vectors, and an independent Python model agrees with them.
"zeros" means 32 zero bytes.

| seed (hex) | n | index | path |
| --- | --- | --- | --- |
| zeros | 3 | 0 | all words rejected; fallback |
| zeros | 300 | 0 | fallback |
| zeros | 256 | 0 | `w0` accepted (power of two) |
| `ff` × 32 | 300 | 299 | `w0` |
| `ff` × 32 | 1 | 0 | `w0` |
| `ab` × 32 | 300 | 201 | `w0` |
| `ab` × 32 | 7 | 4 | `w0` |
| `80` then 31 zero bytes | 300 | 150 | `w0` |
| `80` then 31 zero bytes | 2 | 1 | `w0` |
| 8 zero bytes, 8 `ff` bytes, 16 zero bytes | 300 | 299 | `w0` rejected, `w1` accepted |
| `2fc962fc962fc963` × 4 | 300 | 56 | all words rejected; fallback |

For the splitmix64-derived seeds 0–4 (see the test helper), the indices at `n = 300` are
264, 169, 177, 34 and 129. Over 300,000 such seeds, every bucket of 300 falls within ±200 of
1,000. Over 70,000 seeds, every bucket of 7 falls within ±500 of 10,000.

## 13. Not done

- The model is not wired into any consensus path. Nothing is stored or persisted, and no
  registration, heartbeat or unbond transaction exists.
- The seed derivation, snapshot depth and every PENDING item above still need approval.
- An independent review of the state machine and selection is required (spec section 27).
