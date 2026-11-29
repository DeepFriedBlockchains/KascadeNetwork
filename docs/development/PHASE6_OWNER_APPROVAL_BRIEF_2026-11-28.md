# KASCADE Phase 6 owner approval brief

Two approvals govern deployment and fresh pruned-receiver issuance. The recommendations below authorize design work in an isolated environment. Deployment and consensus activation require separate approval after the corresponding evidence passes.

## A. Network identity and genesis

**Recommended direction** — Keep 200 ms native Simnet for engineering and stage a dedicated private KASCADE identity and independently reproducible genesis for operational qualification. Evaluate a new Testnet suffix as the implementation path. The current code supports only the inherited Testnet-10 profile, and JSON overrides preserve identity and genesis. P2P validates the wire network name, so a port, data-directory, or PoW override leaves existing wire identity intact.

| Option | Benefit | Cost and security boundary |
| --- | --- | --- |
| Continue isolated native Simnet | Existing fixtures and tooling. Recommended for ongoing engineering. | Operator isolation depends on explicit peers, separate data roots, and network containment. This profile keeps the inherited Simnet identity and genesis. |
| Add a dedicated private Testnet profile | Explicit KASCADE cohort, separate wire name and data directory, and a genesis pinned to the approved allocation. Recommended for private operational qualification. | Requires new supported parameters, genesis derivation, defaults, tooling and compatibility tests. A new suffix alone does not separate addresses if the existing Testnet prefix is reused. |

**Owner choices to record before implementation**

- Confirm a dedicated cohort and approve its exact wire network identifier and supported suffix, address-prefix policy, P2P and RPC bind/port policy, and private bootstrap endpoints. Reusing the inherited Testnet prefix reduces wallet and SDK changes and requires clear profile context in those tools. A distinct prefix requires coordinated codec, wallet and SDK changes.
- Approve the genesis allocation and recipients, canonical payload and transaction encoding, timestamp, PoW algorithm and target, and deterministic nonce derivation. Pin the exact resulting genesis hash, transaction Merkle root, UTXO commitment and configuration digest in the review record.
- Approve the policy for private bootstrap discovery, external exposure, and upgrades. Keep management RPC on loopback or the approved private interface. Explicit private seeds and disabled DNS seeding are the recommended first rehearsal. Record the initial and transition configurations separately.

**Acceptance evidence** — Reproduce the same genesis and configuration digest independently, then start three nodes with clean data roots and verify the expected genesis on each. Exercise allowed peer handshakes and bilateral rejection against the inherited Simnet and Testnet-10 wire names. Verify seed containment, address behavior in wallet and daemon, and subsequent mining, persistence and recovery against the approved profile. Existing-profile isolation in [#109](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/109) qualifies the current handshake behavior. A custom cohort requires its own evidence. See the [profile audit](PHASE6_TESTNET_PROFILE_AUDIT_2026-11-22.md).

## B. Independent issuance authentication for fresh pruned receivers

**Recommended direction** — Qualify the existing v1 selected-parent coinbase design with independent full-history replay as the reference. Keep fresh receiver activation closed while evaluating a replay-verified migration anchor. Full validators must derive and enforce the expected digest from authenticated accounting. Coinbase membership proves inclusion of the commitment bytes in the selected-child body. Independent historical issuance also requires evidence for the starting accounting state and the transitions that produced the committed result.

| Bootstrap approach | Trust and security | Cost and migration |
| --- | --- | --- |
| Validate and replay complete history from approved genesis | Independently checks settlement, reward-source uniqueness, developer liabilities and conservation from the agreed rules and genesis. Depends on historical data availability and normal consensus chain selection. | Highest bootstrap bandwidth and replay work. Use as the reference implementation and audit path. History can be pruned after the authenticated state has been built locally. |
| Use an explicitly approved, independently replay-verified migration anchor and validate subsequent transitions | Trusts the approved starting state and its binding to the selected history. Successor verification requires authenticated consumed-source and liability state, with rollback. Checkpoint digests or aggregate totals alone cannot supply that state. | Bounded historical replay for later receivers, with snapshot distribution, reproducible independent anchor validation and a documented upgrade and recovery process. Security depends on the approved anchor and verified post-anchor transitions. |
| Add an authenticated transition proof or accumulator | Can reduce replay or disclosure when validators enforce canonical updates and the receiver verifies the required history or state against an accepted root. Needs a consensus carrier and defined fork rollback. | Larger protocol and implementation effort. Specify proof size, verification cost, state retention and version migration before selecting it. Keep as a later option if the replay/anchor tradeoff is unacceptable. |

The versioned coinbase carrier avoids changing the header format but still affects coinbase validity, miner templates and payload parsing after activation. A header carrier can reduce receiver evidence size at the cost of a broader hash, serialization and miner upgrade. A PoW-selected chain and membership proof alone are insufficient to independently verify historical monetary transitions.

**Owner choices to record** — Approve the carrier and version for implementation, then decide whether fresh receivers must replay from genesis or may rely on an independently audited, explicitly approved migration anchor. Approve the later activation predicate, genesis and migration accounting, rules for forks crossing activation, and miner and peer compatibility requirements only after end-to-end validation. Monetary parameters remain separate. The established direction is 29 billion KCADE maximum, 21 billion for main emissions and 8 billion for the tail. Exact emissions and activation still require approval.

**Acceptance evidence** — Cross-check replay against independent vectors, then start a receiver with no prior accounting history. Require a valid nonzero commitment and assert rejection of missing evidence, wrong network or selected ancestry, inconsistent liability and equal-total wrong attribution. Verify authenticated issuance and readiness are published in one atomic update, survive interruption and reopen, and follow the winning selected-chain ancestry after a reorganization. See the [issuance design](PHASE6_FRESH_RECEIVER_ISSUANCE_DESIGN_2026-11-23.md) and [acceptance matrix](PHASE6_TESTNET_ACCEPTANCE_2026-11-22.md).
