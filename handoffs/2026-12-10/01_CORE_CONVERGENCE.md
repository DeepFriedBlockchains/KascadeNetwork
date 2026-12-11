# 01 — Core three-node convergence (PR #170)

Snapshot taken 2026-12-10 ~11:35 UTC. Public-safe (core repo is public). No Phase 7 material.

## Assignment
Fix the PR #165 CI failure in `Verify native blocks converge over three isolated namespace links`
(run 47590632729, job 145895944610) at its root cause, without weakening assertions, then prove the fix in CI.

## Repository
- `DeepFriedBlockchains/KascadeNetwork` (public; Actions are free).
- PR [#170](https://github.com/DeepFriedBlockchains/KascadeNetwork/pull/170), draft, branch `fix/phase6-coherent-dag-info-snapshot-20261210`.
- Base: #165 `validation/phase6-unified-five-bps-hard-exit-20261205` @ `428286c9049a35add0db361d529fcfd17f059ebe`.
- Head: `b8d8fc8a2c1b4d315b69220ffeeb819842c42c0b` (commits `94d55be`, `cf104fb`, `b8d8fc8`).

## Status: COMPLETE, awaiting owner merge decision
Root cause: `getBlockDagInfo` (`rpc/service/src/service.rs`) joined `get_stats()` and `get_sink()`, two separate
`lkg_virtual_state` ArcSwap loads. A virtual commit between them paired a new sink with the previous DAA score
(CI showed `virtual_daa_score == sequence - 1`). It was a torn RPC read, not a P2P or consensus defect.
Fix: `VirtualStateStats` carries `sink` from the same snapshot (`consensus/core/src/api/stats.rs`,
`consensus/src/model/stores/virtual_state.rs`); the RPC takes the sink from that snapshot. This is a non-consensus change.

## Evidence
| Evidence | Result |
| --- | --- |
| CI run [48519119880](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/48519119880) on `b8d8fc8` | **8/8 passed**. The routed convergence step ran (branch added to its gate) and passed 12/12 sequences, all tips observed in 110–113 ms; artifact `phase6-routed-peer-links`. Workspace nextest 1630 passed, 36 skipped. |
| Regression `daemon_integration_tests::daemon_block_dag_info_pairs_sink_with_daa_score` | Passed in that CI run. Locally against the pre-fix handler: **failed 3/3** (38–47 torn snapshots per run, both directions). With the fix: 6/6 pass, 0 torn over ~7,200 observations each. |
| Local A/B of the routed test in real network namespaces (4 cores, debug) | `428286c`: **5/25 failed** with the CI signature. Fix: **28/28 passed**. |
| Earlier "green" runs on #170 before `b8d8fc8` | Did NOT execute the routed step; the namespace steps in `ci.yaml` are gated by branch name. |

Audit: no other RPC handler returns a sink/DAA pair from separate loads (`getServerInfo`, `getSinkBlueScore`, and
`getBlocks` were checked). `pruning_point` and `tips` in `getBlockDagInfo` remain separate reads, as upstream does.

## Not done or not verified
- **TPS-load coherence observer:** local only, preserved as
  `handoffs/2026-12-10/patches/01_tps_dag_snapshot_observer_UNVERIFIED.patch`.
  - Base: #179 branch `claude/project-thread-jd25uq` @ `e2cfdfc` merged with #170 `b8d8fc8`. The merge was clean.
  - The patch touches only `testing/integration/tests/support/native_signed_throughput.rs`. It adds the opt-in env var `KASCADE_SIMNET_DAG_SNAPSHOT_OBSERVER=1` and a select arm in `run_workload`.
  - **It has not been compiled with `--features phase6-staging-preview` (required by that test file) and has not been run.**
  - The #179 thread owns that file. Apply the patch only on a separate branch stacked on #179 and #170.
- The routed test cannot be run with `tc`/netem in Claude cloud containers: `sch_prio`/netem are unavailable, so `tc` fails with "Specified qdisc kind is unknown". Impairment modes are CI-only there.

## Reproduction
```bash
# Prerequisites (Ubuntu): sudo apt-get update && sudo apt-get install -y iproute2 protobuf-compiler jq
git checkout b8d8fc8
cargo build --locked -p kaspad
BIN=$(cargo test --locked -p kaspa-testing-integration --test phase6_loopback_cli_runbook --no-run --message-format=json \
  | jq -r 'select(.reason=="compiler-artifact" and .target.name=="phase6_loopback_cli_runbook" and .executable!=null)|.executable')
mkdir -p /tmp/ev && chmod 777 /tmp/ev
sudo timeout 300s unshare --net --fork --kill-child bash scripts/phase6-routed-peer-links.sh \
  "$(readlink /proc/self/ns/net)" "$PWD/target/debug/kaspad" "$BIN" /tmp/ev <non-root-uid> <gid>
cargo test --locked -p kaspa-testing-integration --lib -- daemon_integration_tests::daemon_block_dag_info_pairs_sink_with_daa_score --nocapture
```

## Next actions (priority order)
1. **Owner decision:** approve or decline merging #170 into #165. It is qualified. Do not merge without explicit owner approval.
2. After the merge, remove nothing: the #170 branch gate clause can stay, or be dropped in a follow-up once #165's own run is green.
3. Optional: compile and run the observer patch on a new branch stacked on #179 + #170 (debug: `phase6_measures_500_native_signed_spends_at_100_offered_tps`; release for 1,000+ TPS). Coordinate with the performance owner.

## Prohibited
No assertion relaxation, no test skipping, no force-push, no merge or activation without owner approval, no consensus, monetary, or genesis changes.

## Continuation prompt
> You are continuing KASCADE core assignment "01 Core convergence" in the public repo DeepFriedBlockchains/KascadeNetwork. Read `handoffs/2026-12-10/01_CORE_CONVERGENCE.md` on branch `claude/project-thread-vq1tfr`. PR #170 (head b8d8fc8) fixes the #165 torn getBlockDagInfo read and passed CI run 48519119880 8/8, including the gated three-namespace convergence step and the regression test daemon_block_dag_info_pairs_sink_with_daa_score. Verify the PR head is still b8d8fc8 and CI is still green. Do not merge unless the owner explicitly approves in writing. If approved, merge #170 into #165 with a merge commit (no squash or rebase of others' branches) and confirm #165's next CI run passes the routed convergence step. Optionally validate the UNVERIFIED observer patch in handoffs/2026-12-10/patches on your own branch stacked on #179 (claude/project-thread-jd25uq) + #170. First compile it with --features phase6-staging-preview, then run phase6_measures_500_native_signed_spends_at_100_offered_tps with KASCADE_SIMNET_DAG_SNAPSHOT_OBSERVER=1. Report exact commands, run IDs and results; never weaken assertions.
