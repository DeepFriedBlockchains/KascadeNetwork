# KASCADE testnet profile audit

## December 5 exact qualification

| Gate | Verified evidence |
| --- | --- |
| Sustained 250 offered TPS | [#160](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/160) at `a97a0b7b2dd2c42896661393198d35b8fa8da9ca` passed 8/8. All 5,000 spends settled, zero rejected. 251.762339 submitted, 251.746189 accepted, 247.493870 included and 245.318123 settled TPS. Settlement p50/p95/p99 601.951/838.939/904.882 ms. Four measured stable windows and all three mempools drained. [Evidence](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47464217625/artifacts/15910387338) |
| Opt-in native profile | [#161](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/161) passed 8/8 plus binary smoke. The [200 ms archive](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47464239809/artifacts/15909575452) independently passed checksum and executable validation, native acceptance and same-directory reopen. Physical testing remains open. |
| Unified hard-exit | [#163](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/163) passed 8/8 with exact ordered recovery of 40 native blocks. [Evidence](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47464461295/artifacts/15909679189) |
| Combined successor | [#165](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/165) at `364d70829f53a9a05da226c76009afb2623bae19` combines #161 and #163. Exact qualification pending. |
| Historical issuance | [#164](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/164) focused test passed. `14c27f3` corrects rustfmt only and [replacement CI](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47502595600) is pending. Restart, prune advancement and branch replacement are separate tests. |

The physical cohort requires independent replay from genesis and three approved physical hosts. Production issuance, public activation and any migration anchor remain gated.

## December 4 continued qualification

| Gate | Exact result |
| --- | --- |
| Combined operational candidate | [#155](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/155) at `b79f5dd25b09e694919f4418a7043a8dfa8a097f` passed [8/8](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47406265986). The [package](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47406265858/artifacts/15881730680) passed actual native mining and same-directory reopen. It reports inherited Simnet at a 100 ms target. |
| Hard-exit relay | [#144](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/144) at `e7a42dc2d7b2e5a9ebe3599079a66de5a445cf94` passed [8/8](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47406219501), including the SIGKILL and exact recovery gate. Port only the focused fixture onto the unified candidate. |
| 10,000 signed spends | [#156](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/156) passed [8/8](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47406316400). 100.045726 RPC-accepted, 99.561234 included and 99.381317 settled TPS, 841.879 ms p95 settlement, zero rejected. |
| 250 offered TPS | [#153](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/153) passed [8/8](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47406152646). Short five-wave workload: 279.551551 accepted, 222.475169 included and 206.060628 settled TPS, 855.694 ms p95, zero rejected. [#160](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/160) measures sustained per-node backlog and drain. |
| 5 BPS controlled pacing | [#158](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/158) passed [8/8](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47406418312), settling 160 signed spends over 400 blocks per sample. Guarded mining-start cadence 4.999999499 BPS and observed minimum start gap 200 ms. [#161](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/161) checks the separately generated 200 ms operator profile. [#162](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/162) adds controlled difficulty-transition testing. |

Sustained throughput and physical qualification remain workload and topology dependent. Public network activation and production issuance remain disabled.

November 22, 2026. Reviewed validated Phase 6 implementation `c9f378177c0ddd25f3152b55c8d34b593c3cfcc4` and documentation checkpoint `049ffaf17d3fdc74c93a36b399edb0b4b66cb0b3`. This is a source inventory. The public testnet profile requires a separate design decision and an isolated acceptance run.

| Area | Existing source | Required KASCADE candidate evidence |
| --- | --- | --- |
| Network identity and genesis | The inherited testnet is `testnet-10` using `TESTNET_GENESIS`. Testnet DNS seeders are empty. The chain has separate constants for main, test, and simulated networks. | Record the candidate ID, magic/domain, full genesis and genesis derivation, and explicit bootstrap peers. Check that peers on the inherited and candidate profiles reject cross-network connections in both directions. |
| Addresses and ports | The codec uses `zkastest:` for testnet and `zkassim:` for Simnet. Inherited testnet suffix 10 uses assumed P2P port 16821 and default gRPC port 16820. | Reserve the candidate receive prefixes and P2P/RPC ports, check wallet and daemon agree, and verify CLI/API rejection for other network address types. |
| Rate and proof of work | The inherited testnet uses 1 BPS, enforces PoW, and enables inherited merged mining from genesis. Default Simnet targets 10 BPS and simulates PoW. | Rehearse native PoW and AuxPoW on a separate isolated profile. For the 5-BPS target use a 200 ms target plus measured difficulty, finality, pruning, propagation, and verification limits. |
| Shielded configuration | The inherited testnet sets `shielded_coinbase: true`. Default Simnet sets it false. Phase 6 integration fixtures use explicit Simnet overrides. | Keep KASCADE shielded activation disabled. Record each allowed test override and its exact configuration hash. |
| Issuance and rewards | `CoinbaseManager::calc_block_subsidy` currently retains the inherited positive perpetual tail. The current KASCADE policy specifies a 29B KCADE cap, with 21B for the main phase and 8B for a finite tail. The inherited subsidy does not enforce that schedule. | Supply independent integer boundary vectors and cumulative issuance proof for the approved KASCADE schedule before public-profile acceptance. Verify reward splits, KRN and KCF transitions separately. |

Sources: [network identifiers and port defaults](../../consensus/core/src/network.rs), [genesis constants](../../consensus/core/src/config/genesis.rs), [network parameters](../../consensus/core/src/config/params.rs), [address codec](../../crypto/addresses/src/lib.rs), [subsidy](../../consensus/src/processes/coinbase.rs), and the [protocol draft](../../KASCADE-SPEC.md).

## Isolated profile acceptance

Use separate app directories and explicit loopback peer and RPC bindings for Actions. Keep each node's configuration digest with the run. For the three-node partition exercise, record the exact branch tips and common ancestor, both active peer sets at each partition stage, and the selected tip, pruning point, and state commitments after rejoin and restart. Treat any lingering inherited prefix, net ID, genesis, or reward policy as an open acceptance item. Execute the profile and negative checks only in isolated GitHub Actions until a public profile has owner approval. See the [acceptance matrix](PHASE6_TESTNET_ACCEPTANCE_2026-11-22.md).

## Documentation validation

Exact documentation source `50b0d19290c54ffef5df3e0919d99645bb528e19` passed all eight jobs in [run 45078524217, attempt 3](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45078524217/attempts/3). The single WASM retry succeeded. This confirms the documentation checkpoint's CI result. The production profile and quantitative testnet gates remain open.

## December 3 isolated profile evidence

The namespace test in [#131](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/131) passed delay, jitter and packet-loss qualification with inherited Simnet identifiers. [#137](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/137) passed routed P2P listener readiness in [47193674222](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47193674222). [#143](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/143) combines those gates and records its own Actions result. [#141](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/141) verified that the packaged profile can mine a native block and preserve the same state across restart. [#148](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/148) rebuilds that package from the combined source. The [acceptance matrix](PHASE6_TESTNET_ACCEPTANCE_2026-11-22.md) tracks scope and open gates.

## December 4 isolated profile qualification

[#143](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/143) passed the combined baseline and impaired-link matrix. [#151](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/151) added 64 kbit/s shaped P2P egress recovery against the same inherited Simnet identity. [#148](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/148) built and smoke-tested the native operator archive. [#155](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/155) rebuilds it with the signed-workload, constrained recovery, and issuance-replay lineages together. The actual candidate profile and physical rehearsal remain approval and qualification gates.
