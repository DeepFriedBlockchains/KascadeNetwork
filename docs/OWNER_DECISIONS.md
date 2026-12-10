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

## Network

| ID | Decision | Status |
| --- | --- | --- |
| N-1 | Target 5 BPS (200 ms target interval in the native qualification profile). The inherited 100 ms / 10 BPS Simnet profile is not the KASCADE target. | Approved |
| N-2 | Privacy stays optional; the network is not shielded by default. | Approved |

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
