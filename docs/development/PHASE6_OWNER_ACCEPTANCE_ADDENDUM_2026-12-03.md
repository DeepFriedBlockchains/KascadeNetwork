# Phase 6 owner acceptance addendum

For owner review, December 3, 2026. This addendum updates the evidence and records the decisions needed for the [owner approval brief](PHASE6_OWNER_APPROVAL_BRIEF_2026-11-28.md). Implementation and qualification use isolated environments. Network rollout and issuance activation remain separate decisions.

## Decisions and recommendations

| Decision | Recommendation | Required approval record |
| --- | --- | --- |
| Network identity | Continue using native 200 ms Simnet for engineering. Develop a dedicated private cohort with an explicit wire network identifier and supported profile. Decide whether to reuse the inherited address prefix with enforced profile context or assign a distinct prefix with coordinated wallet and SDK changes. | Exact network identifier, suffix and address-prefix policy. Include the supported client versions and isolate data directories by network. |
| Genesis | Reproduce the genesis from a reviewed, deterministic input manifest before evaluating the cohort. Compute the genesis issuance from the approved allocation and settled rules, including any zero amount dictated by those rules. | Exact allocation and recipients, timestamp, canonical transaction encoding, PoW algorithm and target, and deterministic nonce derivation. Pin the resulting block hash, transaction Merkle root, UTXO commitment and profile digest. |
| Bootstrap | Begin private qualification with explicit approved seeds, DNS seeding and automatic public peer discovery disabled, and management RPC bound to loopback or the approved private interface. Test persisted private discovery, sole-seed outage and operation after restart. | Seed ownership and endpoints, permitted interfaces and ports, permitted peer scope, and an auditable rotation and outage procedure. Keep operational endpoint details in the approved operator record. |
| Historical issuance | Use independent validated replay from the approved genesis as the reference for full validators and qualification. Evaluate a replay-verified migration anchor as a separate, explicitly approved bootstrap policy. Select the v1 selected-parent coinbase commitment for design review. | Approve the exact carrier/version and activation rule, revised coinbase handling, legacy compatibility, historical data source requirements and cross-activation reorganization behavior. For the anchor policy, also approve the historical trust assumption, acceptance criteria and replacement or revocation rules. |

Reusing a testnet address prefix requires the wallet, SDK and daemon to surface and enforce profile context. Ports, data paths and mining parameter overrides preserve the underlying wire identity. Full-history data sources may supply replay bytes. Settlement is derived by validation against the approved chain, independently of the supplying peer's accounting.

## Fresh receiver policy boundary

**Reference replay.** Start from a clean data root at approved genesis. Validate historical blocks and their selected chain, derive canonical claims and developer releases, and compare the resulting checkpoint and retained state against a second fresh replay and independently derived accounting vectors. Verify the activation boundary and the selected parent's consensus-checked commitment. Prune only after authentication and preserve the state needed to enforce later source uniqueness and recover after a reorganization. A receiver without sufficient verified history stays unready.

**Optional migration anchor.** An approval would pin the network and genesis, carrier/version, selected anchor block and position, selected-history binding, state digest, and accounting and snapshot format. Reviewers should independently replay the same prefix from approved genesis and compare the checkpoint plus the canonical ordered accounting state, including consumed reward sources and deferred liabilities. The fresh receiver must authenticate the snapshot to that approved reference and verify every required later transition and selected-parent commitment. If the approved anchor leaves the selected history, keep issuance readiness closed until an approved alternate anchor or full replay validates the replacement history. This saves each receiver's historical replay work and adds reliance on the selected starting state and its approval process.

A coinbase Merkle proof binds the committed field to the child body. Full-validator settlement enforcement and validated replay or an approved anchor establish the accounting evidence. Imported state stays untrusted until those checks succeed. Readiness and authenticated accounting become available together through the guarded atomic write. The [fresh receiver design](PHASE6_FRESH_RECEIVER_ISSUANCE_DESIGN_2026-11-23.md) defines the candidate commitment boundaries.

## Qualification matrix

| Gate | Required run and pass condition |
| --- | --- |
| Reproducible genesis | Two clean builds from reviewed source and independently derived inputs produce identical profile bytes, genesis, transaction Merkle root and UTXO commitment. A mismatched manifest fails preflight. |
| Profile and transport | Three clean nodes show the approved inspectable network and genesis. Approved peers converge, inherited Simnet and Testnet-10 reject bilateral handshakes, and the selected address-prefix policy passes wallet, SDK and daemon tests. Management RPC and bootstrap discovery observe the approved scope. |
| Bootstrap outage | After the sole bootstrap goes offline and a follower restarts, authenticate its persisted peer, compare exact ordered missing block hashes and tip, and verify relay of a new block. Rehearse approved seed rotation and isolated startup with no reachable seed. Qualify separately on approved physical hosts. |
| Full replay and fresh import | Derive the same nonzero canonical issuance and retained state from two clean replays. Require independent accounting vectors and the selected-child commitment. Then pass a real fresh import without pre-seeded local accounting using the explicitly selected trust policy. |
| Accounting rejection | Reject missing, stale, wrong-network or off-selected ancestry evidence, equal-total wrong attribution, duplicate reward sources, inconsistent liabilities and invalid activated commitments. Check the exact state and readiness after each rejection. |
| Atomic durability | Compare authenticated accounting and readiness before interruption and after reopening RocksDB. Exercise both sides of the atomic commit, a reorganization above the anchor and the documented policy when activation or anchor ancestry changes. |
| Operational cost | For reference replay and any approved anchor path, publish the pinned source, profile and input hashes, elapsed time, historical and snapshot bytes transferred, peak RSS, disk delta, focused test output and exact commitment checks. Evaluate cross-client and upgrade compatibility before rollout review. |

## Evidence at this review

The [#128 exact run](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47053733667) passed 8/8. The inherited Simnet and Testnet-10 performed bilateral handshake rejection with distinct genesis tips. A persisted private peer recovered six exact blocks in 315 ms while the sole bootstrap was offline. Twelve native blocks converged across three isolated Linux network namespaces. These runs establish the tested inherited configurations on one host. The dedicated genesis, final private bootstrap policy and physical-host qualification remain open.

The [#122 exact run](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47013136085) passed 8/8 and exercised locally attributed replay and interrupted pruning recovery on the unified candidate. The local opt-in guarded readiness path provides the reference for atomic storage and fail-closed behavior. The fresh trust policy, active consensus issuance carrier and end-to-end fresh import proof remain open.

Keep the 29 billion KCADE cap, 21 billion main emissions target, 8 billion tail budget, 5 BPS target and existing KRN and optional privacy requirements. The exact emissions, issuance activation and public rollout remain separate owner-controlled decisions.
