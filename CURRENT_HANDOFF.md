# KASCADE public development handoff

Updated December 10, 2026. Owner decisions and superseded proposals: [`docs/OWNER_DECISIONS.md`](docs/OWNER_DECISIONS.md).

## December 10 checkpoint (Claude Code) — session stop point

Stopped 2026-12-10 ~08:35 UTC for usage limits. Owner decisions: [`docs/OWNER_DECISIONS.md`](docs/OWNER_DECISIONS.md) (K-2..K-7, H-2, M-7, N-3 added today). Private wallet and Phase 7 state is recorded in the private repository, not here.

### Open draft PRs from this session (all stacked; none merged; nothing activated)

| PR | Branch @ head | Base | Purpose | CI at stop |
| --- | --- | --- | --- | --- |
| #170 | `fix/phase6-coherent-dag-info-snapshot-20261210` @ `cf104fb` | #165 | Fix #165 failure: `getBlockDagInfo` returns sink and DAA score from one virtual-state snapshot | Run 48500494282: 7/8 passed (incl. Lints after clippy fix); **Test Suite running** |
| #171 | `docs/owner-decision-register-20261210` | #165 | Decision register + this handoff (`[skip ci]`) | docs only |
| #172 | `feat/phase6-configurable-tx-relay-interval-20261210` @ `1a59291` | #165 | `--tx-relay-interval-ms` (10..=5000, default 500 ms unchanged) | Run 48497979153: 7/8 passed; **Test Suite running** |
| #173 | `feat/phase6-finite-emission-correction-20261210` @ `bbae567` | #165 | Finite 29B emission + 90/10, 90/8/2, KCF split, gated by `FiniteEmissionParams::DISABLED` on all networks | Run 48499243206: 7/8 passed (compiles, clippy clean); **Test Suite running** |
| #174 | `docs/phase6-krn-selection-design-20261210` @ `d32fbd9` | #173 | `KRN_SELECTION_DESIGN.md` + `KRN_DESIGN_REVIEW_2026-12-10.md` (`[skip ci]`) | docs only |
| #175 | `feat/phase6-pruned-issuance-authentication-20261210` @ `d01008c` | #167 | Test: pruning-point issuance carrier vs fresh replay; forged exports rejected | Run 48502891851: 6/8 passed; **Test Suite + Build Linux Release running** |

Pushed without PR: `validation/phase6-tps-1000-1500-profiles-20261210` @ `47bc8a6` (workloads `48c2e50`, stacked on #172; `[skip ci]` head).

**Not on GitHub:** KRN reference model `e118661` (pure, unwired `consensus/src/processes/krn.rs`) exists only in the authoring workspace and was deliberately not pushed (owner: keep unpushed until reconciled with K-3/K-4). A successor agent must re-implement it from `KRN_SELECTION_DESIGN.md` + the K-rulings.

### Verified results today
- #165 root cause: torn RPC read (`get_stats()` and `get_sink()` as separate `lkg_virtual_state` loads); downstream "no files" upload errors were consequences of skipped steps.
- #169 (run 47590738748, job log): 5,000 spends; offered 506.2, admission 506.0, inclusion 489.3, fee-settlement 483.8 TPS; inclusion p50/p95/p99 493/756/851 ms; settlement 621/885/963 ms; mempool peak 449, final 0. Controlled Simnet.
- #169 packing: ~51 blocks in the 10 s load window, 25 carried txs; empty blocks had no txs yet at the miner because tx relay batches every 500 ms. Full block = 307 spends (compute mass 499,182 / 500,000), estimated ~1,520 TPS ceiling for this tx shape (estimate, not measured).
- Monetary audit: live `coinbase.rs` pays a perpetual tail and 5% dev fee; no KRN logic; 29B not enforced. #173 gates the correction (disabled).
- Pruned issuance: a selected-parent commitment alone does not authenticate issuance for a fresh pruned receiver (no consensus rule checks it; #175 mines a consensus-valid forged carrier rejected only by independent replay).

### Next tasks, in order
1. **Read CI** for #170, #172, #173, #175 (runs above). Fix any failing job at root cause; never weaken assertions. #170 is validated only when all 8 jobs pass.
2. **#172**: restrict `--tx-relay-interval-ms` to Simnet (reject on other networks; owner N-3), then push (one CI run). When green, open the draft PR for `validation/phase6-tps-1000-1500-profiles-20261210` against #172 and benchmark 500/250/100/50 ms at 1,000 and 1,500 offered TPS (accepted, included, settled TPS; latency; CPU; memory; bandwidth; backlog; block utilization).
3. **#173 / M-7**: design and test unique rewarded-slot ownership across the DAG; prove competing blocks, duplicate DAA scores, reorgs, pruning and replay cannot exceed 29B. Open decisions in `docs/development/PHASE6_FINITE_EMISSION_CORRECTION_2026-12-10.md` (slot mapping, mode source, fresh genesis, shielded-coinbase Treasury/KCF outputs).
4. **KRN (K-3..K-7)**: update `KRN_SELECTION_DESIGN.md` to the rulings (no 14-day commitment; abandoned KRNs lose queue priority; activation before qualification), then implement the pure, unwired reference model with `krn_`-prefixed tests on a branch off #173 and add them to the focused finite-emission CI step. Add a DAA-drift measurement on the #162 difficulty fixtures.
5. **H-2**: done as an isolated Simnet experiment in draft **#178** (see the H-2 section below). Keep it draft; do not merge or activate. Next H-2 work is listed there.
6. Integrate validated #170/#168 into the unified 5-BPS candidate; physical three-host preparation (#159 operator package) — no physical-host evidence exists yet.

### H-2 isolated Simnet issuance rule — draft #178 (updated 2026-12-10 ~09:57 UTC)

Owner ruling 09:43 UTC: #178 is preserved as an isolated Simnet experiment. Keep it draft; do not merge or activate. No migration anchor, no production consensus change; the genesis-replay qualification cohort is unchanged.

- Branch `claude/project-thread-33p76s`, stacked on #175 (`d01008c`). Heads: `52a6c4d` rule, `5d1cccb` clippy, `74f449b` adversarial hardening + incremental model.
- Rule: with `Config::simnet_issuance_commitment_rule` AND Simnet (rechecked in the processor), a chain block whose coinbase extra data starts with a v1 `IssuanceCommitmentField` qualifies only if it equals the checkpoint derived from the node's own replay from genesis. kaspad exposes no flag.
- Local verification (this workspace compiles the workspace; not CI): `cargo test -p kaspa-consensus --lib` 230 passed, 0 failed, 2 ignored at `74f449b`; clippy clean for kaspa-consensus. CI on `5d1cccb`: Check, Check no_std, Lints, WASM32 jobs passed; Test Suite and Build Linux Release were still running when `74f449b` was pushed (one run on the final head replaces it).
- Adversarial review: `docs/development/PHASE6_H2_ADVERSARIAL_REVIEW_2026-12-10.md` on #178. Fixed: corrupt replay record crashed the virtual processor (reproduced, now fails closed); replay depended on GHOSTDAG links pruning can delete (records now carry their parent; verified under real non-archival pruning); cycle guard. Pinned limits: tampered-but-decodable records are trusted locally; enabling the rule on an existing DB fails closed forever; optional field leaves pruning points unauthenticated; O(chain) per field-carrying block.
- Incremental state: unwired research model `consensus/src/processes/incremental_issuance_state.rs` (v2 commitment, O(mergeset) per block, resumable from any state, property-tested against v1 totals).
- Fresh pruned receiver design: mandatory field at pruning-point selected children, receiver checks peer-supplied S(P) against the PoW-authenticated field, schedule/UTXO cross-checks, then continues incrementally. Rests on honest-majority PoW like the UTXO commitment; genesis replay remains the only fully independent check.
- Shortcomings still open: independent second-party review (H-2 requirement), fresh pruned IBD import, P2P authentication, reorg across the pruning boundary, red/non-DAA merges and dev-fee payouts in a live chain, shielded-coinbase networks (attribution fails closed).
- Next H-2 tasks: (1) independent review of F4/F6/F7; (2) owner decisions on the v2 incremental format and mandatory carriage; (3) if approved, wire the incremental state behind the Simnet gate in place of the O(chain) walk; (4) fresh pruned import exercise with forged S(P) and cross-boundary reorg.
- **10:01 UTC owner approval:** isolated Simnet V2 incremental issuance state with MANDATORY commitments (experimental profile only). Requirements recorded in the thread; independent non-author reviewer required.
- **Independent review (non-author thread) of 74f449b:** branch `claude/project-thread-yj96zi` @ `b65c9eb`, doc `docs/development/PHASE6_H2_INDEPENDENT_REVIEW_2026-12-10.md`. R-1 (V1: one unreadable parent record severs replay for all descendants) and R-2 (V1: local replay fault becomes a permanent disqualification) are real V1 defects; V2 is designed to avoid both.
- **V2 status (~10:40 UTC): implemented and tested LOCALLY, not pushed** (owner: finish #178's current CI first). Local commits on `claude/project-thread-33p76s`: `f0fb307`, `48dc0b0`, plus a docs commit; backup patches in the project file store under `h2-v2/`. `cargo test -p kaspa-consensus --lib`: 238 passed, 0 failed, 2 ignored; clippy clean. Design and results: `docs/development/PHASE6_H2_V2_INCREMENTAL_STATE_2026-12-10.md` (in those commits).
- **#178 CI on 74f449b:** Check, Check no_std, Lints, WASM32 (3), Build Linux Release passed; **Test Suite failed** (run 48519885473, job 149059680078) in `real_pruning_keeps_verifying_from_self_contained_replay_records` (`pp_index > 20`). Root cause: the pruning processor runs asynchronously on coalesced sink messages and the test asserted before it caught up. Reproduced locally by injecting a 700 ms delay into `advance_pruning_point_if_possible` (old test fails at the same line, fixed test passes). Fix `b8f4235` (pushed, #178 head): `TestConsensus::wait_for_pruning_to_settle` computes the pruning point the sink implies and waits for pruning point, UTXO-set position and retention checkpoint to reach it; assertions unchanged. Local: 230 passed, 0 failed, 2 ignored. CI on `b8f4235` pending.
- **V2 local head `3bccd04`** (rebased onto `b8f4235`, not pushed; same wait applied to the two V2 pruning tests): 238 passed, 0 failed, 2 ignored. Patches: `/mnt/project-files/h2-v2/rebased-on-b8f4235/`.
- **Immediate next actions:** when the b8f4235 Test Suite is green, push the V2 commits to `claude/project-thread-33p76s` (one CI run) and keep #178 draft. Then: real P2P fresh-pruned IBD (P2P message + IBD step + daemon test with a forging syncer); prune states/records below the pruning point; independent review of V2.

### Address identity `kcade*` (owner N-4), draft #181, updated 2026-12-10 ~11:15 UTC

- Branch `claude/address-identity-kcade-20261210` @ `462ffd8`, stacked on #165 (`428286c`). Draft. Not active on any network.
- Non-default feature `kaspa-addresses/kascade-address-identity`:
  - `kcade`/`kcadetest`/`kcadesim`/`kcadedev` are canonical
  - `zkas*`/`firecash*` are refused (`LegacyPrefix`), never aliased
  - `convert_inherited_address()` is the only explicit conversion
  - `kaspa:` is kept for merge-mining
  - borsh discriminants are unchanged
- Default build is unchanged (5/5 tests). Feature build 8/8, with independent vectors.
- Live run, 11/11: release kaspad built with the feature mines to `kcadesim:` and refuses `zkassim:` payout and balance queries, and the desktop wallet (with its matching feature) reads balances equal to the observer. Control: the default kaspad refuses `kcadesim:`.
- Audit and migration plan: `docs/development/ADDRESS_IDENTITY_KCADE_PLAN_2026-12-10.md` on #181.
- **Must not change** with this work: the genesis payload ASCII (`zkas-simnet`, …) and the shielded BLAKE2 personalizations.
- Network-id string `zkas-<net>` (P2P handshake, datadir) is open question Q1. It needs the final network-identity approval.
- Next:
  - F-3: feature-mode vectors for wallet core, keys, sdk and shielded.
  - F-4: open a copy of an existing Simnet datadir with the feature build.
  - Multi-node mixed-identity peering test.

Updated December 3, 2026.

### Three-node convergence #170 and integration candidate (updated 2026-12-10 ~11:55 UTC)

**Integrated (owner-approved 2026-12-10 19:14 UTC, isolated #165 branch only):** #170 was merged into `validation/phase6-unified-five-bps-hard-exit-20261205` as `10acd5a` (no-ff; tree identical to `b8d8fc8`). #170 shows as merged. Nothing was merged to main and nothing was activated.
- Tests run [48626024239](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/48626024239) on `10acd5a` passed **8/8**:
  - The routed convergence step passed 12/12 sequences.
  - The regression `daemon_block_dag_info_pairs_sink_with_daa_score` passed.
  - Workspace nextest: 1630 passed, 36 skipped. Phase 6 authority integration: 47 passed. no-asm: 32 passed.
- Native Simnet lab package run [48626024209](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/48626024209): package-and-smoke passed.
- Candidate run 48530409665 (`90d7c47`, #165 + #170 + rpc-stress) finished 8/8.
- Base for downstream work (Simnet MVP): #165 @ `10acd5a`. PRs stacked on the old #165 head (#171–#173) now sit on a base that includes #170.

Packages: [`handoffs/2026-12-10/01_CORE_CONVERGENCE.md`](handoffs/2026-12-10/01_CORE_CONVERGENCE.md), [`02_UNIFIED_PHASE6_INTEGRATION.md`](handoffs/2026-12-10/02_UNIFIED_PHASE6_INTEGRATION.md).

- **#170 @ `b8d8fc8` qualified:** run [48519119880](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/48519119880) passed 8/8.
  - The routed three-namespace convergence step ran (branch added to its gate) and passed 12/12 sequences in 110–113 ms.
  - New regression `daemon_block_dag_info_pairs_sink_with_daa_score` passed. Locally it fails 3/3 against the pre-fix handler.
  - Nextest: 1630 passed.
  - Local routed A/B: `428286c` failed 5/25, the fix passed 28/28.
  - **Not merged; merging into #165 needs owner approval.**
- **Candidate `claude/project-thread-vq1tfr` @ `90d7c47`** (#165 + #170, on all 29 #165 gates, plus an rpc-stress step):
  - Run [48530409665](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/48530409665): 7/8 jobs passed. Test Suite was still in nextest at 11:55 UTC; read the final result.
  - RPC stress under netem (delay 35±10 ms, 1% loss, 5 packets dropped on the impaired link): 300 native blocks at **5.015329 submitted BPS**; **232,843 `getBlockDagInfo` readings across three nodes, 0 torn**; converged at 59.921 s.
  - Also passed: three-namespace convergence, impaired-link and constrained-egress recovery, bootstrap-offline catch-up, and restart and staging cleanup recovery steps.
- An UNVERIFIED TPS-load coherence observer patch (for #179 + #170) is in `handoffs/2026-12-10/patches/`.

## December 3 combined Simnet qualification

This branch combines the previously staged operational and impaired-link test tree with the routed listener fix from [#137](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/137). The unrelated older handoff history follows. The [profile-audit handoff](https://github.com/DeepFriedBlockchains/KascadeNetwork/blob/503f14d6246e8d693055126dcef75ba2d31323ba/CURRENT_HANDOFF.md) records the wider checkpoint.

| Draft | Exact head | Actions evidence |
| --- | --- | --- |
| #131 | `c70c6e720ce5637ee685496b677221f4196bdbb4` | [47113725826](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47113725826) 8/8 impaired-link |
| #132 | `7f5e011d4c42e5ff9ceb2175053a1eba795c09f9` | [47113730441](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47113730441) Failed, superseded by #137 for routed readiness |
| #133 | `735807ffb055eef4729657a2403cef04dbaffe66` | [47114448481](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47114448481) 8/8, 192 spends settled at 39.692353 TPS |
| #135 | `4c466d7df7f0d7478d073ba973ae0e285ca8f08c` | [47114354491](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47114354491) Passed dual-follower recovery |
| #136 | `f66b545c53dd994fd151546d9424a71202be2bd5` | [47193667942](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47193667942) 8/8, guarded pacing comparison |
| #137 | `2f6d8ab697e7b12606386c3ee102559b21d76046` | [47193674222](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47193674222) 8/8, routed listener readiness |
| #138 | `7cecaeb8603bb70c3a9048467ce452ef64c30359` | [47193739336](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47193739336) 8/8, 500 spends settled at 95.255045 TPS |
| #139 | `ab7dbcc122055595add56e038ea7e52f205fdd13` | [47193770858](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47193770858) Failed during initial peer convergence |
| #140 | `7b3573797b301615b062ed6d9f7d5f9bcefe0ce2` | [47193771005](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47193771005) Passed owner-gate documentation CI |
| #141 | `b3859c4e70cccba8bf96e1d4d92e1c9da8e95de5` | [47193858915](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47193858915) 8/8, packaged mining and same-state reopen |

The combined tree requires its own focused operational and impaired-link steps and full matrix. Physical multi-host qualification, fresh-pruned historical issuance authentication and owner approval of network identity, genesis and bootstrap remain open.

## Validation stack

PR [#1](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/1) →
[#2](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/2) →
[#3](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/3) remains open.
The combined tip `f64839c` passed [all eight jobs](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42348096245)
with 1,518 native tests and 25 skipped. Goref regeneration is complete.

## Phase 6 continuation

- The [authenticated import candidate](docs/development/PHASE6_AUTHENTICATED_IMPORT_2026-11-08.md)
  at `a6dd7fe` passed [all eight jobs](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42489992639),
  1,552 native tests with 25 skipped, and 32 no-asm tests. The readiness
  reopen, failed-import reservation, abrupt WAL recovery, and shielded
  proof and nullifier regressions passed.
- The [staging drain candidate](docs/development/PHASE6_STAGING_DRAIN_2026-11-08.md)
  at `cf098af` passed [all eight jobs](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42489994109),
  with 1,553 native tests, 25 skipped, and 32 no-asm tests. The staging
  cleanup and both abrupt WAL recovery regressions passed.
- The [lease write scope](docs/development/PHASE6_AUTHORITY_WRITE_SCOPE_2026-11-08.md)
  rechecks committed evidence on lease issuance and commit. Its source
  `c4a5aab` passed [all eight jobs](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42493733661)
  and 1,556 native tests. The [pruning session retention change](docs/development/PHASE6_PRUNING_SESSION_RETENTION_2026-11-08.md)
  at `efd3c5c` passed [all eight jobs](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42493736508)
  and 1,557 native tests.
- The [processor ownership candidate](docs/development/PHASE6_PROCESSOR_AUTHORITY_OWNER_2026-11-08.md) binds the inactive
  adapter to the owner created by the processor itself. Its exact
  [tested source](https://github.com/DeepFriedBlockchains/KascadeNetwork/commit/1e3cf487d66da46dfb35b04c027f1126e923070b)
  passed [all eight jobs](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42493738676),
  1,557 native tests with 25 skipped, and 32 no-asm tests.

## Authority integration

The public integration branch builds on `f436a1938def7370bf54d99d4f40606dff3f87ce`,
the documentation-only continuation of green source `1e3cf48`.
It preserves the PR #1 → #2 → #3 stack and brings the verified authority
candidates together with focused cross-component regressions. A processor
worker is detached, drained and reopened against the same RocksDB path.
An import token that observes a durable revision replacement stays revoked
until its worker releases the reservation.

See the [dated integration report](docs/development/PHASE6_AUTHORITY_INTEGRATION_2026-11-08.md).
Draft [PR #4](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/4) is stacked on PR #3 at `f64839c`.
The exact implementation head is `c44805170fb44dcd51e645e50341072c2a38e1e3` on
`feature/phase6-authority-integration-20261108`.
[PR run 42500808732](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42500808732) is the authoritative combined run
and passed all eight jobs. Both focused regressions passed, along with
1,559 workspace tests (25 skipped), 32 no-asm tests, and strict Clippy.
The superseded
[push run 42500792929](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42500792929) was cancelled by the PR run.
PR #4 retains its tested implementation head.

## Inactive staging coordinator

The [staging coordinator report](docs/development/PHASE6_STAGING_COORDINATOR_2026-11-08.md) describes the next stacked
candidate. One processor-owned session covers proof, SMT, shielded and
UTXO batches. A failed or interrupted component keeps readiness closed.
Authenticated completion issues the exact lease used by the inactive
promotion gate.

Restart on a database with descendants pins committed virtual and
selected-chain state, verifies the applied tip and pruning-point
shielded commitments, and checks the post-pruning nullifier projection.
Unavailable proof, a missing authenticated tip child or an inconsistent
committed view leaves authority closed.

## Candidate validation

[Draft PR #5](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/5) is stacked on PR #4.
The source checkpoint is `4eb422549fa822b804968f9c2911018b518286f0` on `feature/phase6-staging-coordinator-20261108`.
[PR run 42506751029](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42506751029) passed all eight jobs.
All four focused regressions and 1,561 native workspace tests passed
(25 skipped). The no-asm suite passed 32 tests. Formatting and strict
Clippy passed.
The same-SHA [push run 42506746483](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42506746483) was superseded.

[Run 42503818037](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42503818037)
reported the missing `kaspa_hashes::Hash` test import in Check and
Clippy. Its correction `6e5c4ae` passed both jobs and five other platform
and build checks, with seven of eight jobs passing overall in
[run 42504801081](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42504801081).
The focused suite passed three of four regressions, including committed
descendant recovery. The staging cancellation fixture expected an absent
anticone row, but consensus initialization creates it. The corrected test
requires both scoped rows to equal their pre-operation bytes after the
rejected batch. The staging and restart implementation remains unchanged.

## Typed UTXO adapter

[Draft PR #6](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/6)
is stacked on PR #5. The original typed chunk source
`2afec236ac42e03bdeaf21d06c0191a70bba99f7` passed all eight jobs in
[run 42509613211](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42509613211).
Four focused regressions, 1,561 native workspace tests (25 skipped), and
32 no-asm tests passed.

## Owner-bound completion and promotion receiver

The [November 10 report](docs/development/PHASE6_PROMOTION_RECEIVER_2026-11-10.md)
records the continuation on the PR #6 branch. The typed UTXO completion
worker verifies committed UTXO rows before publishing the position and
stable flag in the same authority-checked batch. The consensus manager has
a separate verified commit entry point. It asks the exact staging receiver
to consume the completion receipt before swapping consensus. At that checkpoint the receipt issuer and receiver were inactive test
code. The later preview wires them into production IBD behind a
default-off Simnet feature. The initial source `bc393eae2d9bd03df2f684d06e53ec78e865da60` reached
[run 42894808941](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42894808941).
Formatting reported two line wraps in the regression test. The correction
`72af6c818be80c8a0365036e23c4744da8b4bf94` passed formatting in
[run 42895086028](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42895086028).
Check and strict Clippy also passed. The full workspace result was
pending when the follow-up source was prepared.

## IBD proof receipt and promotion recheck

IBD now passes the exact proof accepted by the defender to the staging
receiver in a typed receipt. This uses the existing validation and
application logic. The inactive promotion commit now independently
rechecks the committed UTXO, SMT, proof, and shielded evidence before
spending the lease. A regression removes committed UTXOs after receipt
issuance and requires the write to fail with readiness closed. The follow-up passed all eight jobs in run 42896198192, recorded below.

## Owner-bound proof application

The candidate on `feature/phase6-owned-proof-import-20261110` builds on draft
[PR #6](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/6)
at `42476e2661b5e579f665407d18352a36af09c301`. The baseline
[run 42896198192](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42896198192)
had passed six jobs at candidate preparation. The Linux release build and
workspace Test Suite were still running. The candidate uses a separate
branch to preserve that run.

The [dated report](docs/development/PHASE6_OWNED_PROOF_IMPORT_2026-11-10.md) records the receiver-owned proof worker.
The coordinator binds the defender's exact receipt before its first
database write and keeps the proof evidence through completion. Both IBD
proof branches use the same proof and history application entry point.
The coordinator-specific entry point remains inactive. The initial proof candidate `863ec4fd7293fa3c54916b229c0f9c5f9a6ba659` passed formatting and Check in
[run 42897872282](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42897872282)
before the streaming follow-up.

The streaming follow-up also drains the SMT and shielded writer on a
stream error before returning to the staging caller. A focused test
covers error propagation only after worker release. The completed combined CI results are recorded below.

The combined source is `ecf0aacafa9cfc3028eb363021c5aebf733c62e1` on
`feature/phase6-owned-proof-import-20261110`. Its exact validation is
[run 42898217206](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42898217206).
The unchanged PR #6 baseline
[run 42896198192](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42896198192)
passed all eight jobs at `42476e2661b5e579f665407d18352a36af09c301`.
It passed six focused regressions, 1,563 native workspace tests
(25 skipped), and 32 no-asm tests. Combined run 42898217206 passed all eight jobs.

## Production IBD preview

See [the dated development report](docs/development/PHASE6_PRODUCTION_IMPORT_PREVIEW_2026-11-10.md). The continuation adds a
default-off `kaspa-consensus/phase6-staging-preview` feature for an
isolated Simnet staging receiver. It admits the exact defender-accepted proof
before writes, carries the same reservation through production IBD
workers, and verifies durable virtual UTXOs before verified promotion.
[Draft PR #7](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/7)
is stacked on the green `feature/phase6-owned-proof-import-20261110`
branch at `ecf0aacafa9cfc3028eb363021c5aebf733c62e1`. The initial head was
`ebcb3ce00043b0d3f73a2ee7508f0cc68a363a69` on `feature/phase6-production-import-preview-20261110`.
[Run 42909699012](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42909699012)
passed seven jobs and failed the two-daemon shielded preview on exact
descriptor verification. The correction and green replacement run are
recorded below. The parent passed eight focused regressions, 1,565
workspace tests (25 skipped), and 32 no-asm tests in run 42898217206.

## Descriptor preservation correction

[PR #7](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/7)
is validated at `2ff50a53e727511a738c04fec6ddcd432c389790` on
`feature/phase6-production-import-preview-20261110`.
[Run 42930280069](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42930280069)
passed all eight jobs, including formatting, strict Clippy, 11 focused
regressions, 1,567 workspace tests (25 skipped), and 32 no-asm tests.
Workspace doc tests, no-asm doc tests, cargo doc and kip10 example checks
also passed. The same-SHA push run 42930270803 was superseded.

The production sanity rebuild had replaced the authenticated external
descriptor with an optimized local descriptor. It now reconstructs
without descriptor or proof-cache writes. Exact descriptor verification
is unchanged. The original two-daemon shielded promotion regression
passed. See [the descriptor report](docs/development/PHASE6_STAGING_PROOF_DESCRIPTOR_2026-11-10.md).

## Peer interruption and active receiver role

[Draft PR #8](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/8)
is stacked on PR #7. Its exact source is
`bc886b6aaf9df3f2deceac75691f1a1bb932f9fa` on
`feature/phase6-preview-peer-interruption-20261110`.
[PR run 42935509499](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42935509499)
passed all eight jobs. Formatting, strict Clippy, all 15 focused
regressions, 1,568 workspace tests (25 skipped), and 32 no-asm tests passed.
Workspace doc tests, no-asm doc tests, cargo doc and the kip10 example
also passed. Same-SHA push run 42935435587 was superseded.
This documentation-only continuation changes no tested implementation.

The tests pause actual peer transfers, disconnect a temporary peer,
require reservation retention while paused and worker draining before
retry, then require verified promotion. The UTXO case reopens the same
data directory before retry. A separate persistent database regression
abandons a receipt before promotion, reopens incomplete SMT evidence and
requires fresh authentication.

Predecessor `b510f585f3e746e7541a58cc5e09b69c988189d4` passed seven jobs
and 14 of 15 focused regressions in
[run 42932087535](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/42932087535).
The remaining test exposed a real bug. Existing active databases skip
genesis initialization when reopened, but that flag was also used to
identify staging receivers. Fresh staging allocation now explicitly
assigns a volatile role, activation revokes it and active reopen starts
without it. The original rejection assertion remains. Successful import
tests additionally require a durable verified promotion record and a
closed active staging role.

See [the interruption report](docs/development/PHASE6_PEER_STREAM_INTERRUPTION_2026-11-10.md).
Shielded interruption occurs before metadata because this fixture has
zero spent nullifiers. Its transparent UTXO stream is empty and pauses
before the done frame. Nonempty payload interruption and abrupt process
termination before promotion remain additional coverage.

## Nonempty payload and abrupt restart validation

[Draft PR #9](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/9)
is stacked on PR #8. Its tested implementation is
`110d1625763c9fecd2cf2a226e5e7fb25add99bf` on
`feature/phase6-payload-crash-recovery-20261111`.
[Run 43068789717](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43068789717)
passed all eight jobs. Formatting, strict Clippy, 21 focused regressions,
1,568 workspace tests (25 skipped), 32 no-asm tests, doc tests,
cargo doc and the kip10 example passed. No implementation CI remains
pending for this milestone.

The fixtures mine a real Orchard spend and nonempty transparent UTXOs.
Ten signed user lanes are refreshed inside the pruning-point finality
window. Cancellation pauses after a real native SMT batch, nonempty
UTXO append or verified atomic shielded seed. The UTXO done frame is
held back until disconnect. Real SIGKILL cases reopen the same sender
and receiver directories, reject incomplete staging, then require fresh
authentication, verified promotion and successful post-IBD blocks.
All six new regressions passed with their safety assertions retained.

See [the dated report](docs/development/PHASE6_PAYLOAD_CRASH_RECOVERY_2026-11-11.md).
This documentation-only continuation changes no tested implementation.

## Active receiver admission validation

[PR #10](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/10)
retains documentation head `a0885ad19eac58edec15283394e9ad78cacc98d2`.
Implementation `509e54b5af6a686b24086eea30fe97e8dc02af23` passed
all eight jobs in [run 43076086692](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43076086692).
The completed job log confirms 21 focused tests, 1,568 workspace tests
(25 existing skips), and 32 no-asm tests. Formatting, strict Clippy,
documentation, example and platform/build checks passed.
Real authenticated receipts were rejected by actual admission calls
on ordinary active receivers before import and after promotion,
including the restart scenarios. Do not repeat this completed work.

## Tampered shielded stream validation

Draft [PR #11](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/11)
is validated at `9612aac2ebca91f384591c3c135fa9df57dbc6d3` on
`feature/phase6-tampered-shielded-stream-20261112`.
[Run 43309997530](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43309997530)
passed all eight jobs, independently rechecked November 13, 2026.
Logs confirm 23 focused tests, 1,568 workspace tests (25 skips), and
32 no-asm tests.
The original tampered-stream, same-directory recovery, active-admission
and verified-promotion assertions passed. Do not reimplement these.
Initial run 43308475970 failed five formatter hunks; the validated
correction changed formatting only.

## Bounded shielded ingestion — PR #12

Draft [PR #12](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/12)
is stacked directly on PR #11 at
`9612aac2ebca91f384591c3c135fa9df57dbc6d3`.
Branch: `feature/phase6-bounded-shielded-ingestion-20261113`.
Bounded ingestion implementation: `acba224032ab7613ac805bcb33160fc696436f2c`.
Current reopen test/CI correction: `f1808f1231697474de66bf3f99bad0c2f01ead0d`.
Later checkpoint commits contain documentation only.

Spent-nullifier ingestion no longer accumulates the full set or one
full-set membership batch. Frames are capped at 4,096 entries (128 KiB
raw payload). Each deferred synchronous RocksDB batch checks the exact
processor-owned session, database, revision and allowed shielded prefixes.
The existing proxy pruning guard and worker reservation remain pinned
through the blocking call; network waits hold no store locks.

Partial rows remain unready. Declared count, received accumulator and
streamed committed database evidence must all agree. Verified metadata
and readiness publish together in one atomic deferred batch, with cache
invalidation after persistence. Failed owned imports poison their session.
The raw adapter rejects isolated receivers lacking an authenticated permit.
Isolated completion/promotion checks also stream committed membership.

Eight new bounded_shielded_ regressions cover lazy large streams,
persistent close/reopen/retry, interrupted and corrupt payloads, duplicate
membership, changed committed evidence, rejected final publication,
stale authority, foreign ownership and deferred metadata/shared anchors.
Existing production shielded disconnect and SIGKILL controls now stop
after a real membership batch, before metadata publication. The original
23 authority integration cases remain selected, including tampered retry,
restart, activation rejection and verified successful promotion.

## PR #12 reopen correction and current validation

Run [43511658558](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43511658558)
finished with seven of eight jobs passing. Native job 132183262907 failed
bounded_shielded_partial_stream_reopens_unready_and_retries_fresh with
HashAlreadyExists while trying to insert committed genesis GHOSTDAG data.
Two focused cases passed, one failed, 28 were not run; full workspace
runtime validation did not execute. PR #12 is not validated.

This is a fixture initialization error: TestConsensus::with_db re-used
process_genesis=true when reopening a populated database. Production
Factory::new_active_consensus disables genesis processing for an Existing
entry. The correction uses skip_adding_genesis only on the fixture's
second open, matching that production contract. All prior assertions
remain, with an additional byte-for-byte persisted unready-marker check.
No production header or readiness check has been changed.

The native CI job now runs that focused regression first, before its
workspace build and broader 31-case selection. Require all eight jobs.
See [the correction report](docs/development/PHASE6_BOUNDED_SHIELDED_REOPEN_FIX_2026-11-13.md) for evidence and details.
Replacement source SHA and Actions run IDs will be recorded after push.

## Exact next executable checkpoint

Verify the corrected focused persistent reopen regression, then the
31 authority/bounded cases and full eight-job run. Fix genuine failures
without weakening readiness, authentication, worker draining, restart or
promotion assertions. Do not repeat completed earlier milestones.

Only after PR #12 independently passes, create a new stacked draft PR
for bounded failed-import cleanup: replace the legacy full-set deletion
batch with bounded durable deletions under the same owner permit. Keep
readiness false through interruption/restart and preserve the
no-validated-descendants precondition. Descendant recovery/export
snapshots remain subsequent independently validated milestones.

PUBLIC repository and GitHub Actions only. PRs #1–#12 remain intact,
draft and unmerged. Preview stays default-off and Simnet-only. No merge,
release, force-push, private-history import or consensus activation.

## Pushed correction checkpoint

Correction source: `f1808f1231697474de66bf3f99bad0c2f01ead0d`.
Remote PR #12 head was verified after push. Authoritative replacement
PR run: [43515652940](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43515652940).
Duplicate push run 43515643677 is being cancelled by workflow concurrency;
the PR run is pending while that cancellation finishes. No replacement
focused or full validation result is claimed. Native job order is the
single persistent-reopen regression, then workspace build, 31 focused
cases and full workspace validation. Resume this run rather than rerunning
the prior known-bad source. PR #12 stays draft and unvalidated.

## Isolated validation branch for stalled Actions cancellation

The push run 43515643677 has seven cancelled jobs but Lints job
132196802751 still reports in_progress with no steps. PR run 43515652940
remains pending with no jobs. The GitHub connector has no cancellation
action; no local or browser access is used as a workaround.

Branch `validation/phase6-bounded-reopen-20261113` carries the exact
same corrected Rust source and eight-job workflow as f1808f1, plus this
documentation checkpoint. Its push uses a different existing concurrency
group, avoiding the stuck group without modifying the workflow or its
checks. PR #12 is fast-forwarded to the same commit so that the exact
latest head is tested. No history rewrite or additional PR is involved.
The new validation push run is authoritative once its exact SHA and all
eight results are verified. Source and workflow equivalence will be
checked through GitHub's commit comparison. No pass is claimed yet.

## Active authoritative replacement run

Validation commit: `fa229e6524a78bb3bcd032d08e861f62a926637e`.
Both the PR #12 feature branch and `validation/phase6-bounded-reopen-20261113`
were verified at that commit. All eight jobs have started in push run
[43516463729](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43516463729).
GitHub's comparison f1808f1...fa229e6 lists only CURRENT_HANDOFF.md and
this correction report: all Rust source, tests and workflow are identical.
The original PR group's newer run 43516476491 remained pending; feature
push 43516466968 was cancelled. Use 43516463729 for actual validation,
not those duplicates. No replacement test result is claimed yet.
Any later handoff head is documentation-only unless explicitly recorded.

## Focused reopen regression passed

Authoritative run 43516463729 at validation commit
`fa229e6524a78bb3bcd032d08e861f62a926637e`, native job
132199538931, completed the dedicated persistent-reopen step successfully.
This was independently confirmed through the job-steps endpoint. All
retained restart, dirty-row, retry and readiness assertions, plus the
exact persisted-marker check, executed in that step. This confirms the
fixture initialization correction. The job has continued to workspace
build; the broader 31-case selection and full workspace suite are still
pending. PR #12 remains unvalidated until all eight jobs finish
successfully. Bounded cleanup remains gated on that result.

## PR #12 verified eight-job result

Validation commit `fa229e6524a78bb3bcd032d08e861f62a926637e` passed
all eight jobs in [run 43516463729](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43516463729).
The completed native job 132199538931 confirms the dedicated persistent
reopen regression passed first, all 31 authority/bounded cases passed,
1,576 workspace tests passed (25 existing skips), and all 32 no-asm tests
passed. Workspace and no-asm doc tests, cargo doc, the kip-10 example,
formatting, strict Clippy and platform/build checks also passed.

This independently validates the fixture-only correction at
`f1808f1231697474de66bf3f99bad0c2f01ead0d`: populated-database reopen
skips duplicate genesis initialization exactly as production Factory does.
No assertion, authentication check, header insertion rule or restart
guarantee was weakened. The exact persisted false marker assertion passed.

GitHub comparison from the validating commit through handoff head
`3ef81662656decfb6ba89595c0c82cdc4c38bf29` contains only the two
handoff documents. This milestone commit also changes documentation only.
PR #12 remains draft, unmerged and inactive. Its source is validated.

Next: a new stacked draft PR for bounded failed-import cleanup.
Keep descendant recovery and export snapshots as later milestones.

## Bounded failed-import cleanup candidate

Branch: `feature/phase6-bounded-failed-import-cleanup-20261113`,
stacked on the validated PR #12 handoff checkpoint
`3734e6fa30d2d5e4c82b30034f42dbedcf30bbd6`.
See [the cleanup report](docs/development/PHASE6_BOUNDED_FAILED_IMPORT_CLEANUP_2026-11-13.md).

The candidate persists false readiness before deleting membership in
synchronous batches of at most 4,096 nullifiers under the same authenticated
worker permit. It uses no full-set snapshot or deletion batch. Deferred
typed deletes invalidate caches only after persistence. Wrong owner,
point, component, busy worker or stale revision rejects writes; failure
requires a fresh session after worker drain. Existing validated-descendant
refusal is retained. Matching old snapshot roots cannot bypass the false
readiness left by interrupted cleanup.

Three new cleanup regressions cover durable interruption/reopen/retry,
rejected marker and snapshot batches, cache behavior and exact permit
ownership/reservations. The existing F-15 test retains every assertion.
All eight CI jobs remain required; cleanup source is not yet validated.
Exact PR, source and run IDs will be appended after push. Descendant
recovery and export snapshots remain subsequent milestones. No merge,
release or consensus activation.

## Initial cleanup validation checkpoint

Initial source `dafe86c7cde41e613a7666b9e2068c58fdda902c` is in draft
[PR #13](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/13),
stacked directly on PR #12.
[Run 43522414095](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43522414095)
reported four Rustfmt layout hunks. Their exact output is applied here,
without changing assertions or behavior. Replacement focused and complete
eight-job validation are required; no cleanup pass is claimed.
The PR #12 validation recorded above remains complete and unchanged.

## Cleanup compiler correction

Check job 132219833598 in run 43522414095 reported E0609 at the two
new batch constructors: ShieldedStateManager owns typed stores, not a
database field. The bounded helper now accepts the processor's existing
database handle explicitly; every typed deferred delete still verifies
database identity before any commit. The four formatter hunks are also
applied. No assertions, authentication or restart checks were relaxed.
Focused cleanup and full eight-job validation remain pending.

## PR #13 verified cleanup milestone

Verified November 22, 2026. Draft [PR #13](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/13) implements bounded
failed shielded-import cleanup and is stacked on draft PR #12.
Exact tested source: `8084f0e2edff50741e1781bd7a8b2495f7bebd01`.
[Actions run 43523739668](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/43523739668)
completed successfully in all eight jobs. In native job 132224353099,
the dedicated persistent-reopen test and three cleanup regressions passed
before the workspace build. The 34 focused tests, all 1,579 workspace
tests (25 skipped), and 32 no-asm tests passed. Strict Clippy, formatting,
Check, Linux release, WASM checks and tests, WASM SDK, no-std, and docs passed.

The runtime continues to reject destructive cleanup when validated
descendants exist. Next executable task: trace the persisted shielded
readiness and post-pruning nullifier evidence through descendant recovery
and IBD, then add a fail-closed reconciliation path and focused restart
coverage on a draft branch stacked on PR #13. Authenticated export
snapshots and testnet integration remain pending. Keep preview default-off
and Simnet-only. Keep all PRs unmerged.

## Descendant recovery candidate

November 22, 2026. Branch `feature/phase6-descendant-recovery-20261122` is stacked on draft PR #13
at documentation checkpoint `f74a4421c0f48f71931ee2d5be646d2872567056`.
See [the development report](docs/development/PHASE6_DESCENDANT_RECOVERY_2026-11-22.md).

When IBD encounters an unready shielded state with validated descendants,
the Simnet preview can verify the existing state and durably restore the
shielded readiness flag without running a destructive import. It requires
the authenticated pruning child and a selected-header child that commits the
pinned virtual tip. The committed selected chain, descendant diffs, tip
membership, and pruning-point projection must all agree. The full
historical membership set is streamed, with exact duplicate detection
over selected descendant diffs. On error readiness remains closed.

The persistent reopen fixture now checks rejected evidence, changed tip,
wrong commitment child, gated readiness publication and promotion record
preservation. GitHub Actions must pass the dedicated regression and all
eight jobs before advancing to authenticated export snapshots. The preview
remains default-off and Simnet-only.

Draft [PR #14](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/14) first ran at
`e9dd9376c6bc8d8e0fbfe1c354315133a4c5a715` in [run 45048948814](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45048948814).
Rustfmt reported three layout changes, applied in this revision. The
revision also pins the latest selected header tip through the final ancestry
check and marker commit. Complete validation is pending.

[Run 45049094412](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45049094412) at
`a2cdd7a21fc2283af7e2f0e41c787b1592e6e2f2` reported one import layout change in Lints job 137290088805.
This revision applies the exact Rustfmt output. Verify the replacement
run for this branch head before treating descendant recovery as validated.

## Verified descendant recovery milestone

Verified November 22, 2026. Draft [PR #14](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/14)
passed all eight jobs in [run 45049268981](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45049268981)
at exact source `e312306bce7c603a20c0e9251c7e784ab1c7e715`. Native job 137290622323 passed the persistent
reopen control, all three cleanup controls, the dedicated descendant
recovery regression, 34 focused regressions, 1,579 workspace tests
(25 skipped), 32 no-asm tests, docs and the kip-10 example. Strict Clippy,
formatting, Check, Linux release, WASM checks and tests, the WASM SDK,
and no-std passed.

Readiness reconciliation accepts only a corroborated committed state. If
the selected tip lacks an authenticated child or committed data diverges
from its chain commitments, readiness stays closed. Next executable task:
capture and verify shielded metadata, count and spent-nullifier rows in
one server-side export snapshot before sending any frames. Stack this as a
new draft PR on PR #14 and retain the Simnet-only preview gate. Remaining
work includes consensus integration and end-to-end testnet validation.

## Authenticated shielded export snapshot candidate

November 22, 2026. Branch `feature/phase6-authenticated-shielded-export-20261122` is stacked on
draft [PR #14](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/14) at documentation-only
checkpoint `e178963969ea9da2bc5b0a26feb9d3e5243a5252`. See [the dated report](docs/development/PHASE6_AUTHENTICATED_SHIELDED_EXPORT_2026-11-22.md).

The Simnet preview captures the pruning-point metadata and projected
nullifier rows from one pinned virtual/selected-chain view. It verifies
the selected child's header and coinbase body and checks the projected
membership against the resulting proof-of-work commitment before any frame
is sent. Missing or corrupt evidence, an unready point, and inconsistent
descendant diffs fail closed. Network backpressure holds only owned export
data. The rest of the network uses the existing transfer path.

The persistent regression now requires an authenticated stored child,
rejects wrong or unready points and divergent membership, and checks that
an already captured response and the promotion record survive later
state changes. The preview retains one projected nullifier vector per
active export. All eight jobs and the focused regression are pending.
Next, validate this candidate, then continue consensus integration and
end-to-end testnet readiness. Keep preview default-off and Simnet-only.

Draft [PR #15](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/15) initial source
`47a4f69a42e955a85036b5089ca7b24d4aa0ce72` reached [run 45055027648](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45055027648).
Lints job 137308268988 identified two Rustfmt layout changes. This
revision applies both formatter hunks. Review the focused regression and
the full workflow on the replacement head before validating this milestone.

## Verified shielded export milestone

Verified November 22, 2026. Draft [PR #15](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/15)
passed all eight jobs at exact source `6f3466f2e030934ffae9d926a2478fe25e1d7b60` in
[run 45055166221](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45055166221). Native job
137308724299 passed the dedicated recovery/export regression, 34 focused
regressions, 1,579 workspace tests (25 skipped), 32 no-asm tests, docs
and the kip-10 example. Strict Clippy, formatting, Linux release,
WASM checks/tests and SDK build, Check, and no-std passed.

Next executable task: normal IBD on an active consensus must obtain the
verified header of the committed tip's selected child before attempting
shielded readiness reconciliation. Add a two-node Simnet regression that
reconnects an unready receiver with committed descendants and requires it
to resume validation while preserving the promotion record. The preview
remains default-off and Simnet-only. Testnet activation remains pending.

## Simnet descendant IBD integration candidate

November 22, 2026. Branch `feature/phase6-simnet-descendant-ibd-20261122`, based on
draft [PR #15](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/15) at `8bd8fff703f612618b151358800f54c71cc636c7`.
See [the dated report](docs/development/PHASE6_SIMNET_DESCENDANT_IBD_2026-11-22.md).

The active Simnet preview obtains missing headers before shielded
reconciliation when the receiver already has a committed descendant
tip and stable SMT and UTXO state. It authenticates the committed tip
against its selected child before any missing descendant body is applied.
An already UTXO-validated peer pruning point on the local selected chain
also permits normal IBD when only shielded readiness is unstable.

A two-node Simnet regression performs an authenticated IBD promotion,
disconnects the receiver, sets its shielded readiness false, mines a
header gap, and requires the receiver to reconnect and resume validating
blocks while preserving the promotion record and active role. The
focused regression and all eight jobs are required. After validation,
continue with the remaining consensus and testnet acceptance coverage in
KASCADE-SPEC.md. Keep the preview default-off and Simnet-only.

Draft [PR #16](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/16) first ran at
`e147119245e990531fc77f74051b5ceab7b75e08` in [run 45058650015](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45058650015).
Seven jobs passed. Native job 137319441954 reached successful authenticated
promotion, then the focused test panicked when the fixture tried to ban a
permanent connection. The descendant fixture now opens its first peer as
temporary and still requires actual disconnect, readiness reconciliation,
and validated catchup. Production code is identical. Verify the replacement
focused regression and all eight jobs before validating this milestone.

[Run 45060976100](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45060976100) at `55cad3df2695ba27f8286a24ebb2a30f207a6d88`
passed the focused two-node test and seven jobs. In native job 137326618985
the test's combined-suite run logged successful recovery IBD and 20
validated blocks, then timed out waiting for the additional announcing
block. That block can be announced while the preceding IBD is already
processing a bounded request. The fixture now checks the exact pre-reconnect
gap tip by its UTXO-valid status, plus readiness and promotion preservation.
The subsequent finality-depth catch-up assertions still verify live relay
of newly mined blocks. The production patch is unchanged. Rerun all jobs.

## Verified Simnet descendant IBD milestone

Verified November 22, 2026. Draft [PR #16](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/16) passed all eight jobs
at exact implementation SHA `c9f378177c0ddd25f3152b55c8d34b593c3cfcc4` in
[Actions run 45063994270](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45063994270).
Native job 137335973190 passed the focused two-node recovery test and
the 35-case Phase 6 suite, which independently reran the two-node case.
The persistent reopen, cleanup, and export regressions passed, as did
1,579 workspace tests (25 existing skips), 32 no-asm tests, documentation,
and the kip-10 example. Formatting, strict Clippy, Check, no-std, Linux
release, and all WASM checks passed.

The two-node case verifies the exact committed gap tip, restored
shielded readiness, promotion preservation, and live block validation
after reconnect. The preview stays default-off and Simnet-only.

## Concurrent Phase 6 work

The [testnet acceptance matrix](docs/development/PHASE6_TESTNET_ACCEPTANCE_2026-11-22.md) records current
Simnet evidence and the remaining acceptance criteria. [Draft PR #17](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/17)
tracks Simnet shielded archive backfill and status verification. [Draft PR #18](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/18)
contains post-launch post-quantum wallet and transaction research on a separate branch.

## Isolated native proof-of-work acceptance

The [native PoW report](docs/development/PHASE6_NATIVE_POW_RELAY_2026-11-22.md) describes a focused two-node Simnet test on its own draft branch. The fixture enables native kHeavyHash verification for its isolated nodes, rejects a nonce above target, then requires valid blocks to become selected and relay in both directions. The run must pass on the exact source before it counts as acceptance evidence. Public network settings and shielded activation are unchanged.

## Verified native mining acceptance

All eight jobs passed on implementation `bd4f65851c0267f70aced3602f61391c5fdfc578` in [run 45081005178](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/45081005178). Native job 137388968702 passed the dedicated two-node native-work test and reran it in the 36-case Phase 6 suite. It also passed 1,579 workspace tests (25 skips), and 32 no-asm tests. The test rejected above-target native PoW and confirmed valid work was accepted and relayed in both directions.

The separately prepared [AuxPoW fixture](https://github.com/DeepFriedBlockchains/KascadeNetwork/commit/384d0bd221d05077f1afc66f03a552819a3fd798) is the next focused mining acceptance test. Its result is pending. This checkpoint changes documentation only.
