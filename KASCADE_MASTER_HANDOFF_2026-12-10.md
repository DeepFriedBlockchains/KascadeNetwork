# KASCADE Master Handoff — 2026-12-10 (public-safe)

Assembled 2026-12-10 ~11:40 UTC at owner-ordered controlled closeout. Public-safe: Phase 7 (post-quantum authorization) and private wallet details are recorded only in the private wallet repository (`DeepFriedBlockchains/Kascade-Desktop-Wallet`, branch `claude/project-thread-6bj0v2`, file `KASCADE_MASTER_HANDOFF_2026-12-10_CONFIDENTIAL.md`).

GitHub is the source of truth. Every SHA below was read from the live GitHub API at assembly time. Task packages: [`handoffs/2026-12-10/00_MASTER_INDEX.md`](handoffs/2026-12-10/00_MASTER_INDEX.md).

## 1. Executive status

- Nothing merged, activated or launched. All work is in draft PRs stacked on #165 (`428286c`).
- Green in CI and awaiting owner decisions: #170 (coherent DAG snapshot, fixes #165), #172 (Simnet-only relay interval), #173 (29B emission, disabled), #175, #176 (M-7, unwired), #177 (KRN, unwired).
- CI still running at closeout: 3-node candidate `90d7c47`, #178 `b8f4235`, #179, #180, #181 (see §6).
- Not started: physical three-host rehearsal; independent security review of an integrated candidate.
- Lost: KRN commit `e118661` (reimplemented as #177).
## 2. Phase 6 acceptance matrix (summary; authoritative matrix: `docs/development/PHASE6_TESTNET_ACCEPTANCE_2026-11-22.md` on `docs/owner-decision-register-20261210`)

| Gate | Evidence | Status |
| --- | --- | --- |
| Unified 5-BPS candidate (#165) | #165 failed on torn `getBlockDagInfo` read; fix #170 | **Blocked on #170 integration** (owner decision: merge #170 into #165) |
| Coherent DAG snapshot (#170) | `b8d8fc8` CI run 48519119880, 8/8 green | Validated in CI, not merged |
| 3-node convergence candidate | `claude/project-thread-vq1tfr` `90d7c47`, run 48530409665 | 7/8, **Test Suite pending** |
| Configurable tx relay, Simnet-only (N-3) (#172) | `87a2d39` run 48507573209 8/8 | Green, not merged |
| Finite 29B emission + split, DISABLED (#173) | `bbae567` 8/8 | Green; **not active in consensus**; live `coinbase.rs` still pays tail + 5% dev fee |
| M-7 reward-slot ownership model (#176) | `0a71b3e` run 48508121028 8/8 | Green, unwired, pending owner approval |
| KRN reference model (#177) | `6de0bb4` run 48508259405 8/8 | Green, unwired, **does not yet match final K-rulings** |
| Pruned issuance authentication test (#175) | `d01008c` run 48502891851 8/8 | Green |
| H-2 isolated Simnet rule (#178) | `b8f4235` run 48529295961 | **Test Suite pending**; V2 preserved on `claude/h2-v2-incremental-20261210` `a829a1f` (local 238 pass, no CI) |
| Address identity `kcade*` (#181) | `75716fa` run 48532060790 | **Test Suite pending**; opt-in feature only |
| Inherited txscript/address fixture fix (#180) | `333a495` runs 48534020847/48534026781 | **In progress**; previous head `a2f3c61` failed |
| 500 TPS concurrent signed (#169) | run 47590738748 | Offered 506.2 / included 489.3 / settled 483.8 TPS, 0 rejections |
| 1,000 / 1,500 TPS offered (#179) | `e2cfdfc` run 48533764757 (head `2867fa5` is `[skip ci]` docs) | **CI pending**; local results in package 03 |
| Physical three-host rehearsal | none | **Not started** (no physical-host evidence exists) |
| Reward split 90/10 → 90/8/2 in live consensus | none | **Not implemented in active code** |

## 3. Verified performance results (controlled Simnet, not public-network evidence)

- #169: 5,000 signed spends at 500 TPS offer: offered 506.2, admission 506.0, inclusion 489.3, fee-settlement 483.8 TPS; inclusion p50/p95/p99 493/756/851 ms; 0 rejections; fees conserved. CI run 47590738748.
- Block capacity estimate: 307 spends per full block (compute mass 499,182 / 500,000) → ~1,520 TPS ceiling at 5 BPS for that tx shape. **Estimate, not measured.**
- 1,000 / 1,500 / 1,750 / 2,000 TPS offered: local debug and release runs on a 2-4 core cloud container. Raw logs + patches in project files `results/tps-1000-1500-20261210/` and `results/tps-1500-2000-release-20261210/`; write-up in package 03. These are single-host local measurements, not CI-qualified; CI run 48533764757 is the first remote check.

## 4. Repository and branch inventory (core, public)

Base of the current stack: `validation/phase6-unified-five-bps-hard-exit-20261205` @ `428286c` (#165). Nothing below is merged to `main`.

| Branch | Head | PR | Owner package |
| --- | --- | --- | --- |
| `fix/phase6-coherent-dag-info-snapshot-20261210` | `b8d8fc8` | #170 | 01 |
| `claude/project-thread-vq1tfr` | `878e07b` (candidate `90d7c47`) | none | 01, 02 |
| `feat/phase6-configurable-tx-relay-interval-20261210` | `87a2d39` | #172 | 03 |
| `claude/project-thread-jd25uq` | `2867fa5` | #179 | 03 |
| `validation/phase6-tps-1000-1500-profiles-20261210` | `47bc8a6` | none | 03 |
| `feat/phase6-finite-emission-correction-20261210` | `bbae567` | #173 | 05 |
| `docs/phase6-krn-selection-design-20261210` | `d32fbd9` | #174 | 05 |
| `feat/phase6-reward-slot-ownership-model-20261210` | `0a71b3e` | #176 | 05 |
| `experimental/krn-reference-model-20261210` | `6de0bb4` | #177 | 05 |
| `feat/phase6-pruned-issuance-authentication-20261210` | `d01008c` | #175 | 04 |
| `claude/project-thread-33p76s` | `b8f4235` | #178 | 04 |
| `claude/h2-v2-incremental-20261210` | `a829a1f` | none | 04 |
| `claude/project-thread-yj96zi` | `b65c9eb` | none (H-2 independent review) | 04 |
| `claude/address-identity-kcade-20261210` | `75716fa` | #181 | 11 |
| `claude/project-thread-lygtyr` | `333a495` | #180 | 11 (fixture fix) |
| `docs/owner-decision-register-20261210` | `412dba5` | #171 | register, CURRENT_HANDOFF, 04/05/11 |
| `claude/project-thread-6bj0v2` | this commit | none | master handoff (fast-forward of #171 branch) |

## 5. Open PR inventory (core)

All 100+ open PRs are **drafts**. #82-#169 are the stacked Phase 6 qualification history (Nov 25 – Dec 6); treat them as evidence, not as work to redo. Active Dec 10 PRs: #170, #171, #172, #173, #174, #175, #176, #177, #178, #179, #180, #181 (heads in §4).

## 6. CI status at closeout (2026-12-10 ~11:35 UTC)

Core is public: Actions minutes are free. Test Suite normally takes 50-80 min; paired `cancelled` runs are the concurrency group, not failures.

| Run | Branch @ SHA | State | Follow-up |
| --- | --- | --- | --- |
| 48530409665 | `claude/project-thread-vq1tfr` @ `90d7c47` | Test Suite pending | If green: owner decides #170 → #165 merge (pkg 01) |
| 48529295961 | `claude/project-thread-33p76s` @ `b8f4235` (#178) | Test Suite pending | If green: fast-forward #178 to `a829a1f` (V2), one CI run (pkg 04) |
| 48532060790 | `claude/address-identity-kcade-20261210` @ `75716fa` (#181) | Test Suite pending | Read result; fix at root cause (pkg 11) |
| 48533764757 | `claude/project-thread-jd25uq` @ `e2cfdfc` (#179) | pending | Compare with local TPS results (pkg 03) |
| 48534020847 / 48534026781 | `claude/project-thread-lygtyr` @ `333a495` (#180) | in progress | Previous head failed (runs 48529720168/48529776936) |

Read a finished run: `gh api repos/DeepFriedBlockchains/KascadeNetwork/actions/runs/<id>/jobs --jq '.jobs[]|"\(.name) \(.conclusion)"'`. Job logs: `gh api repos/.../actions/jobs/<job_id>/logs`. Artifact downloads were blocked by the proxy in Claude cloud containers.

## 7. Security findings (public-safe)

- H-2: V1 issuance rule defects R-1 (corrupt parent record severs replay) and R-2 (local fault → permanent disqualification) found by independent review (`b65c9eb`). V2 design avoids both; V2 needs its own independent review.
- Fresh pruned receivers cannot independently authenticate historical issuance without genesis replay; V2 relies on honest-majority PoW like the UTXO commitment. Documented, unresolved by design.
- Live consensus still pays a perpetual tail and 5% dev fee; 29B cap is **not enforced** until #173 (disabled) is activated with owner approval.
- Wallet-side security findings are tracked in the private wallet repository.
- Phase 7 (post-quantum authorization): private research; see the private wallet repository. No Phase 7 code is in this repository.

## 8. Owner-approved decisions (authoritative text: `docs/OWNER_DECISIONS.md` on #171 branch)

- 29B KCADE hard cap: 21B main + 8B tail. Reward 90/10 (miner/dev) to block 1,500, then 90/8/2 (miner/dev/KRN). Not yet in active consensus.
- KRN: 30,000 KCADE collateral, max 300 nodes, no slashing (K-2..K-7 in register).
- 5 BPS target. Privacy optional, not default.
- N-3: `--tx-relay-interval-ms` is Simnet-only (implemented #172).
- N-4: `kcade:` / `kcadetest:` / `kcadesim:` / `kcadedev:` approved for **isolated testing only**; keep `kaspa:` for merge-mining payouts; `zkas*` never interchangeable.
- H-2: #178 is an isolated Simnet experiment; never merge or activate. V2 incremental state with mandatory commitments approved for isolated Simnet only; independent non-author review required.
- #178 current CI must finish before stacking more integration work.

## 9. Unresolved owner decisions (do not infer approval from silence)

1. Merge #170 into the #165 unified candidate.
2. KASCADE-native network-ID string (currently inherited `zkas-<net>`, used in P2P handshake and data-directory names).
3. Final network identity and address-prefix migration/compatibility for shared networks.
4. CI gating of the network tests on #172-#177; whether to add release-build CI for TPS qualification.
5. H-2: limits of fresh-pruned P2P sync / historical issuance authentication for receivers that skip genesis replay.
6. Activation of the finite 29B schedule and 90/10 → 90/8/2 split in consensus (#173 stays disabled).
7. M-7 slot ownership model approval (#176); KRN model alignment with final K-rulings (#177).
8. Wallet decisions: private; see the private wallet repository.
9. Phase 7 decisions: private; see the private wallet repository.

## 10. Testnet launch blockers

- #165 unified candidate not green; #170 not integrated.
- Finite emission / reward split not active; M-7 and KRN models unwired.
- No physical three-host rehearsal evidence.
- Network-ID string and address identity not finalized (N-4 isolated only).
- H-2 V2 not CI-qualified or independently reviewed.
- No independent security review of the integrated candidate.
- Public testnet launch, genesis, and activation all require explicit owner approval.

## 11. Dependencies and recommended integration order

1. Wait for/read pending CI (§6). Do not re-trigger runs that are still in progress.
2. Owner decision on #170 → #165; then rerun the 3-node convergence candidate once (pkg 01, 02).
3. Rebase #172 onto the integrated #165, then #179 TPS qualification (pkg 03).
4. #180 fixture fix (independent; can land anywhere after its CI is green).
5. #173 → #176 (M-7) → #177 (KRN) → #174 design alignment (pkg 05). Stay unwired/disabled.
6. #175 → #178 → V2 fast-forward → independent V2 review (pkg 04). Never merge/activate.
7. #181 address identity (pkg 11) after network-ID decision.
8. Physical three-host rehearsal on the integrated candidate.

## 12. Agent ownership boundaries

- One agent per package; each agent pushes only to its own new branch (`<agent>/<pkg>-<date>`) or the working branch named in its package. Never push to another package's branch.
- Implementation, independent review and qualification must be different agents (H-2 V2 review and Phase 7 review explicitly require a non-author).
- Only one agent triggers CI per branch; check `actions/runs?branch=<b>` before pushing.
- Integration (merging into #165 or `main`) is owner-only.

## 13. Known environmental limitations

- Claude cloud containers: 2-4 cores; Rust workspace builds locally (kaspad ~15 min; needs `protoc` via apt); full `cargo test -p kaspa-consensus --lib` feasible. Earlier containers had static.crates.io proxy 403s — check first.
- GitHub Actions artifact downloads blocked by proxy; use job logs.
- `gh` GraphQL/`gh pr` blocked; use `gh api` REST.
- Usage limits ended the Dec 10 session; push checkpoints early.

## 14. Lost or unpreserved work

- KRN `e118661` was never pushed and is lost; reimplemented as #177 (`6de0bb4`).
- DELTA (original H-2 work) pushed nothing; rebuilt as #178.
- Uncommitted TPS observer patch preserved only as `handoffs/2026-12-10/patches/01_tps_dag_snapshot_observer_UNVERIFIED.patch` (branch `claude/project-thread-vq1tfr`).

## 15. Exact recovery instructions

```bash
git clone https://github.com/DeepFriedBlockchains/KascadeNetwork && cd KascadeNetwork
git fetch origin claude/project-thread-6bj0v2 docs/owner-decision-register-20261210 claude/project-thread-vq1tfr claude/project-thread-jd25uq
git checkout claude/project-thread-6bj0v2          # this handoff + register + packages 04, 05, 11
git show origin/claude/project-thread-vq1tfr:handoffs/2026-12-10/01_CORE_CONVERGENCE.md
git show origin/claude/project-thread-vq1tfr:handoffs/2026-12-10/02_UNIFIED_PHASE6_INTEGRATION.md
git show origin/claude/project-thread-jd25uq:handoffs/2026-12-10/03_PERFORMANCE_QUALIFICATION.md
```
Then pick one package from `handoffs/2026-12-10/00_MASTER_INDEX.md` and follow its continuation prompt.

## 16. Prohibited without explicit owner approval

Consensus activation, mainnet genesis, public testnet launch, public releases, repository visibility changes, production deployment, tokenomics changes, new spending, merging any draft PR, force-pushing, and placing Phase 7 code in this public repository.
