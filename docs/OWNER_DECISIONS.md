# KASCADE owner decision register

This file is the canonical list of owner-approved requirements and superseded
proposals. Agents and contributors must check it before relying on older
handoffs, prompts, specification drafts or design notes. When a document
elsewhere conflicts with an **Approved** entry here, the entry here wins and
the other document should be corrected or labelled as historical.

An approved requirement is not the same as an implemented or activated one.
The "Implementation status" column records what the code does today.
Activation of any consensus or monetary rule needs separate owner approval.

## Status keys

- **Approved**: owner decision in force.
- **Superseded**: historical proposal. Do not implement or cite as current.
- **Open**: needs an owner decision. Do not resolve silently.

## Monetary policy

| ID | Decision | Status | Approved | Implementation status |
| --- | --- | --- | --- | --- |
| M-1 | Absolute maximum lifetime supply is 29,000,000,000 KCADE. | Approved | 2026-11-23 | Not enforced. `MAX_SOMPI` (29B x 1e8) bounds single transactions and the coin-supply RPC report only. The live inherited subsidy in `consensus/src/processes/coinbase.rs` pays a perpetual tail, so cumulative issuance is unbounded. |
| M-2 | Main emission allocation is 21,000,000,000 KCADE over 10 years. | Approved | 2026-11-23 | Candidate only (`emission_candidate.rs`, test and staging-preview builds). |
| M-3 | Finite tail emission allocation is 8,000,000,000 KCADE over 25 years, included inside the 29B cap. No unlimited inflation. Emission is intended to last decades. | Approved | 2026-11-23 | Candidate only. The live code still has a perpetual tail. |
| M-4 | 23,000,000,000 KCADE maximum supply (21B main + 2B tail), and the 50-to-1 KCADE step cascade. | **Superseded** by M-1 to M-3 and M-5 on 2026-11-23 | n/a | Must not be reintroduced. |
| M-5 | Emission direction: 21B primary over 10 years, then 8B finite tail over 25 years (~35 years total); smooth, nonincreasing block-by-block reductions; zero subsidy after the final emission. Advance the existing 35-year smooth candidate (`emission_candidate.rs`, `docs/development/PHASE6_35_YEAR_EMISSION_CANDIDATE.md`). The step cascade in older `KASCADE-SPEC.md` revisions is superseded. | Approved direction (2026-11-23). Exact curve, integer rounding, start point, slot rule at 5 BPS, genesis accounting and activation still need validation and final approval. | Candidate only; not wired into coinbase. |
| M-6 | The smallest unit is the **Kazmi**. 1 KCADE = 100,000,000 Kazmi. "KASMI" in `KASCADE-SPEC.md` is a superseded spelling. | Approved | Core constants still use the inherited `SOMPI_PER_KASPA` name; the emission candidate uses `KAZMI`. Rename is cosmetic and must not change values. |

## Block reward distribution

| ID | Decision | Status | Implementation status |
| --- | --- | --- | --- |
| R-1 | Blocks 1 to 1,500: 90% miners, 10% developer allocation. | Approved | Not implemented. Live code applies `ZKAS_DEV_FEE_PERMILLE = 50` (5%). |
| R-2 | From block 1,501 with eligible KRN participation: 90% miners, 8% KRN reward, 2% developer allocation. | Approved | Not implemented. |
| R-3 | No KRN registered: 90% miners, 10% developer allocation. | Approved | Not implemented. |
| R-4 | KRNs registered but all offline: the 8% KRN allocation goes to the community wallet. | Approved | Not implemented. |
| R-5 | Eligibility, rounding, red-block accounting and conservation details. | Recover from `KASCADE-SPEC.md` section 5 and invariants; do not invent. | |

## KRN

| ID | Decision | Status |
| --- | --- | --- |
| K-1 | Collateral 30,000 KCADE; at most 300 KRNs; 24-hour activation; 7-day unbonding; 72-hour uptime qualification; ~30-minute verification interval; 1-hour grace; 24-hour abandonment threshold; no slashing; one eligible KRN selected per block by lottery for the 8% allocation. | Approved. Not implemented. |
| K-2 | No KRN reward and no Standard Mode latch during reward units 1–1,500; the KRN reward-state function takes the reward unit as an input. | Approved 2026-12-10. Reference model only, unwired. |
| K-3 | 14-day minimum commitment (`KASCADE-SPEC.md` section 8). | **Removed** by owner 2026-12-10. Unbonding (7 days) may start without a minimum commitment. |
| K-4 | Approved design direction for isolated implementation and testing (2026-12-10): 24 h registration activation **followed by** 72 h continuous qualification; ~30 min verification; 1 h grace measured from the last successful verification; qualification restarts when grace is exceeded; abandonment after 24 continuous hours offline; abandoned KRNs requalify for 72 h with **no** extra activation delay and **lose** previous queue priority; no slashing; FIFO eligibility by longest continuously qualified service with deterministic waiting-queue order; one equal ticket per eligible KRN; one winner takes the whole applicable 8%; dedicated bond outputs plus registration payloads; domain-separated collateral-outpoint KRN ids; independent service key per KRN; shared reward destinations allowed; canonical byte-wise KRN id ordering. | Approved for isolated implementation and testing. Not active in consensus. |
| K-5 | Liveness: signed heartbeats as the initial verification mechanism; research decentralized proof of actual network service continues. Key liveness must not be described as proof of peer service. | Approved for evaluation. |
| K-6 | DAA-score timing. | Approved for experimental testing; measure drift under hashrate changes before final consensus approval. |
| K-7 | Historical-block lottery entropy. | Approved for experimental testing only. Unique reward-slot ownership, snapshot depth, grinding and withholding resistance and winner-mapping security must be validated before activation. |

## Historical issuance authentication (2026-12-10)

| ID | Decision | Status |
| --- | --- | --- |
| H-2 | Isolated Simnet implementation and testing of a consensus rule that rejects incorrect historical issuance commitments. Requirements: decentralized independent verification, no trusted developer/checkpoint/authority, exact conservation, forged commitment and pruning-export rejection, real pruning and fresh-receiver import tests, P2P authentication, reorgs across pruning boundaries, restart safety, independent adversarial review. A commitment alone is insufficient. | Approved for isolated Simnet only. No production activation, no migration anchor. |

## Monetary implementation priority (2026-12-10)

| ID | Decision | Status |
| --- | --- | --- |
| M-7 | Prioritize unique rewarded-slot ownership across the BlockDAG. Prove that competing blocks, duplicate DAA scores, reorgs, pruning and replay cannot violate the 29B cap. The 35-year curve remains pending separate approval. | Approved priority |

## Network

| ID | Decision | Status |
| --- | --- | --- |
| N-1 | Target 5 BPS (200 ms target interval in the native qualification profile). The inherited 100 ms / 10 BPS Simnet profile is not the KASCADE target. | Approved |
| N-2 | Privacy stays optional; the network is not shielded by default. | Approved |
| N-3 | Experimental transaction-relay interval overrides are restricted to Simnet; the inherited 500 ms default is preserved on every network. Benchmark 500/250/100/50 ms at 1,000 and 1,500 offered TPS; no consensus mass-limit increases for benchmarks. | Approved 2026-12-10 |
| N-4 | KASCADE-native address prefixes: mainnet `kcade:`, testnet `kcadetest:`, simnet `kcadesim:`, devnet `kcadedev:`. They supersede the inherited ZKAS prefixes (`zkas:`, `zkastest:`, `zkassim:`, `zkasdev:`) as the intended KASCADE address identity. Inherited ZKAS addresses must not be silently accepted as interchangeable with KASCADE addresses; an explicit compatibility and migration plan is required. The upstream `kaspa:` prefix stays where it is needed for real Kaspa merge-mining payouts. Existing Simnet test data is preserved until the new identity is qualified, and any migration stays isolated and reproducible. | Approved 2026-12-10 for isolated implementation and testing only. Activation on production or shared networks needs compatibility testing and a separate final network-identity approval. Implementation status (2026-12-10 ~11:15 UTC): implemented behind the non-default Cargo feature `kaspa-addresses/kascade-address-identity` in draft PR #181 (`462ffd8`). Default builds still encode `zkas*`. Live isolated Simnet check passed 11/11. Compatibility and migration plan: `docs/development/ADDRESS_IDENTITY_KCADE_PLAN_2026-12-10.md`. Not active on any network. |

Wallet decisions made on 2026-12-10 are recorded in the private wallet repository.

## Historical issuance authentication

| ID | Decision | Status |
| --- | --- | --- |
| H-1 | Full replay from genesis for the first qualification cohort, and selected-parent coinbase commitment implementation and testing in isolated Simnet. No centralized authority. | Approved for isolated testing only. Production activation, public testnet activation, migration anchors and permanent adoption of the commitment design are **not** approved. |

## Activation gates

Each of these needs its own explicit owner approval: production consensus
activation, private testnet activation, public network activation, migration
anchors, any monetary policy change, and changes to consensus mass limits.

## Documents known to contain superseded figures

These records are kept for history. Do not treat their monetary figures as current.

- `KASCADE-SPEC.md` on `main`, invariant 4 ("Exact scheduled maximum 23B KCADE"). Corrected on the Phase 6 lineage.
- Private wallet repository handoffs and `docs/SPEC_DEPENDENCIES.md` that list 23B vs 29B as unresolved.
