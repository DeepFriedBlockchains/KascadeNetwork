# 02 — Unified Phase 6 integration candidate (#165 + #170)

Snapshot taken 2026-12-10 ~11:30 UTC. Public-safe. No Phase 7 material.

## Assignment
Qualify the combination of unified Phase 6 PR #165 and the convergence fix #170 against #165's full gated qualification
set (three-node convergence, restart, recovery and reorganization). Add concurrent RPC stress under sustained native 5 BPS
over impaired links. Do not merge anything without explicit owner approval.

## Repository and branches
- `DeepFriedBlockchains/KascadeNetwork` (public).
- Candidate branch: `claude/project-thread-vq1tfr` (no PR, by design; a PR would add a duplicate pull_request run).
- Candidate qualification commit: `90d7c47`. Later commits on this branch are `[skip ci]` handoff docs only.
- Lineage: #165 `428286c` → #170 `b8d8fc8` → `90d7c47`.

## What 90d7c47 adds
1. `.github/workflows/ci.yaml`: the candidate branch is added to every gate clause that selects the #165 branch (29 clauses). It therefore runs exactly #165's qualification set against the fix. No step, assertion or check was removed or relaxed.
2. New step `Verify coherent RPC snapshots under sustained native 5 BPS over impaired namespace links` and its evidence upload (`phase6-rpc-snapshot-stress`).
3. `scripts/phase6-routed-peer-links.sh`: new `rpc-stress` mode. The hub's P2P egress to leaf11 gets `netem delay 35ms 10ms loss 1%` for the whole run, and the mode asserts that netem dropped more than 0 packets.
4. Test `phase6_rpc_snapshots_stay_coherent_under_sustained_native_load` (`testing/integration/tests/phase6_loopback_cli_runbook.rs`):
   - The hub mines 300 native blocks at 200 ms start-to-start while six readers poll `getBlockDagInfo` on all three nodes.
   - Every (sink, virtual DAA score) pair must match the linear chain.
   - It fails closed if any node's readers saw no more than 150 distinct sinks.
   - It requires 4.5–5.05 submitted BPS and convergence of all three nodes on the final sink, DAA score and pruning point.

## Evidence
| Evidence | Result |
| --- | --- |
| Local, kaspad from `428286c` (pre-fix), driver copy without tc | **Failed**: 81 incoherent snapshots across the three nodes. |
| Local, kaspad from this tree, driver copy without tc | **3/3 passed**: 0 incoherent of ~118k–122k readings per run; 5.0146–5.0153 submitted BPS; 301 distinct sinks per node; clean daemon shutdown. |
| CI step 46 log (11:26 UTC) | **Passed under real netem** (5 packets dropped): 300 blocks, 5.015329 submitted BPS, 232,843 readings across hub/leaf11/leaf12, **torn=0**, converged at 59.921 s. |
| CI run [48530409665](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/48530409665) on `90d7c47` (real netem impairment) | At 11:27 UTC: 7/8 jobs passed. Test Suite still running. Passed steps include restart and staging cleanup recovery (26, 27, 30), bootstrap-offline catch-up (40), three-namespace convergence (42), impaired-link catch-up (44), **RPC snapshot stress under impairment (46)** and constrained-egress recovery (48). Still pending at snapshot: SIGKILL relay recovery (50), shielded reopen and descendant recovery regressions, difficulty reopen and retarget reorg (70, 71), and the workspace nextest. **Read the final result from the run; do not assume it passed.** |

Note: steps 12, 21, 22 and 29 (issuance checkpoint and live reorg issuance) are skipped on #165's branch as well. Their gates
select other branches, so they are not part of #165's qualification set.

## Reproduction
Follow the commands in `01_CORE_CONVERGENCE.md`. For the stress test, use mode `rpc-stress` as the 7th driver argument. It needs a
kernel with `sch_prio`, `cls_flower` and `sch_netem`; GitHub `ubuntu-latest` has them, Claude cloud containers do not.

## Next actions (priority order)
1. Read the final conclusion of run 48530409665. From the Test Suite log, extract the `phase6_rpc_snapshot_stress:` line (BPS, observations, torn=0) and the netem `dropped` count. Record them in `CURRENT_HANDOFF.md` and the acceptance matrix (`docs/development/PHASE6_TESTNET_ACCEPTANCE_2026-11-22.md`, on the #171 branch `docs/owner-decision-register-20261210`) with a `[skip ci]` commit.
2. If any step failed: diagnose at the root cause from the job log (`gh api repos/<repo>/actions/jobs/<job>/logs`; artifact downloads may be proxy-blocked). Do not relax assertions or pacing bounds.
3. **Owner decision:** merge #170 into #165 (#170 is qualified on its own, see 01). After that, #165's own branch will run the convergence step with the fix. Consider upstreaming the rpc-stress step to #165 in a reviewed PR.
4. Transaction-throughput convergence under load: see the UNVERIFIED observer patch in `patches/` (it depends on #179; the performance thread owns that file).
5. PRs stacked on #165 without #170 (#172, #173, and #179 via #172) will still hit the torn read if they ever gate the routed step. Rebase or merge onto #165 only after the owner approves the #170 merge.

## Dependencies
- Depends on #165 (`428286c`) and #170 (`b8d8fc8`). Independent of H-2 (#178), KRN (#177) and M-7 (#176).
- Performance (#172/#179) should consume #170 after the owner merges it into #165.

## Prohibited
No merge into #165 or main without explicit owner approval. No consensus, monetary, genesis or activation changes.
No force-push. No weakening of assertions, pacing bounds or gates. No duplicate CI: push to this branch only when a run is needed, and use `[skip ci]` for documentation.

## Continuation prompt
> You are continuing KASCADE core assignment "02 Unified Phase 6 integration" in the public repo DeepFriedBlockchains/KascadeNetwork. Read `handoffs/2026-12-10/02_UNIFIED_PHASE6_INTEGRATION.md` on branch `claude/project-thread-vq1tfr`. The candidate commit 90d7c47 is #165 (428286c) + #170 (b8d8fc8) with the branch added to all #165 CI gates, plus a new rpc-stress step: 300 native blocks at 5 BPS, six getBlockDagInfo readers on three namespace-linked nodes, netem delay and loss. First read the final result of CI run 48530409665 (do not re-run it unless it failed for an infrastructure reason, and then only once). Extract the phase6_rpc_snapshot_stress summary and netem drop counts from the Test Suite job log. If everything passed, record the evidence in CURRENT_HANDOFF.md and the Phase 6 acceptance matrix on branch docs/owner-decision-register-20261210 (PR #171) with a [skip ci] commit. If anything failed, find the root cause and fix it on claude/project-thread-vq1tfr without weakening any assertion, then push once. Never merge, activate or change consensus or monetary rules without explicit written owner approval.
