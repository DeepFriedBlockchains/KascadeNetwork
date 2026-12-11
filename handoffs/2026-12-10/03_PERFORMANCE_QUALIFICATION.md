# 03 — Performance qualification (PRs #172 and #179)

Written 2026-12-10 ~11:30 UTC at closeout. Public repository: `DeepFriedBlockchains/KascadeNetwork`. No Phase 7 or wallet-private content belongs here.

## Assignment and objective

Measure native signed-transaction throughput of the Phase 6 Simnet candidate at high offered rates, without touching consensus mass limits or weakening validation. Report sustained settled TPS, latency, block utilization, CPU, memory, mempool backlog and three-node convergence. Keep **release-build performance evidence** separate from **debug-build CI correctness validation**. Do not merge, and do not announce performance results publicly, without owner approval.

## Branches, commits, PRs

| PR | Branch | Head | Base | State |
| --- | --- | --- | --- | --- |
| #172 | `feat/phase6-configurable-tx-relay-interval-20261210` | `87a2d39` | #165 branch | Draft. `--tx-relay-interval-ms` (10..=5000, default 500 ms unchanged), Simnet-only (owner N-3). **CI run 48507573209: 8/8 green.** |
| #179 | `claude/project-thread-jd25uq` | `e2cfdfc` (+ this handoff commit, `[skip ci]`) | #172 branch | Draft, assigned DeepFriedBlockchains. Workloads + results + harness instrumentation. |
| — | `validation/phase6-tps-1000-1500-profiles-20261210` | `47bc8a6` | #172 | Superseded by #179 (same commits `48c2e50`, `47bc8a6` are in #179). Do not delete without owner OK. |

#179 commits on top of #172's `1a59291`: `48c2e50` (1,000/1,500 workloads), `47bc8a6` (`[skip ci]` marker), `cde0f71` (1,000/1,500 results, `KASCADE_SIMNET_THROUGHPUT_IN_FLIGHT` override), `e2cfdfc` (1,750/2,000 workloads, in-window CPU/RSS sampler, results, acceptance matrix + CURRENT_HANDOFF.md update). **Note:** #179's base is `1a59291`, not `87a2d39`; merge #172's branch into #179 before integration (no rebase/force-push).

**CI:** run **48533764757** on `e2cfdfc`: **8/8 green** (completed 12:22 UTC). The TPS CI steps in `.github/workflows/ci.yaml` are gated on the `validation/...` branch name, so they do **not** run on #179.

## Verified results (local runs, not CI)

Host: cloud container, 4 vCPU Intel Xeon @ 2.10 GHz, 15.7 GiB, rustc 1.97.0. Three in-process Simnet daemons (miner/submitter/follower), loopback, ~5 BPS native mining, 1-in/1-out signed spends, same fee, 10 s offers in 400 ms waves, 32 in flight, 100 ms relay unless stated. One run per point.

Release build (`--release`, lto thin, overflow-checks on):

| Nominal | Offered (achieved) | Included TPS | Fee-settled TPS | Blocks ≥99% full | Inclusion p50 / p99 | CPU cores (of 4) | Peak RSS |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1,000 | 1,021 | 989.5 | 971.5 | 23/51 | 246 ms / 463 ms | — | — |
| 1,500 | 1,521 | 1,483.5 | 1,458.6 | 35/51 | 268 ms / 571 ms | 2.24 | 853 MiB |
| 1,750 | 1,561 | 1,492.3 | 1,470.3 | 54/59 | 377 ms / 1.6 s | 2.69 | 952 MiB |
| 2,000 | 1,634 | 1,498.9 | 1,477.2 | 65/67 | 585 ms / 3.3 s | 2.58 | 1,044 MiB |
| 1,500 @ 500 ms relay | 1,503 | 1,401.9 | 1,378.0 | 44/54 | 667 ms / 1.56 s | — | — |

- Saturates at the ~1,520 TPS compute-mass ceiling of this tx shape (307 spends/block, 499,182/500,000 compute mass). Block space, not the node, is the limit.
- Every run: all spends settled, zero rejections (any rejection panics), per-block fee conservation, and asserted three-node convergence (same sink, DAA score, pruning point, identical virtual chain, all UTXOs, empty mempools).
- 1,750/2,000 offers are lower bounds: the closed-loop submitter (each wave waits for its admissions) reached only 1,561/1,634.
- Debug build (CI profile) caps at ~446–498 TPS offered; 32→128 in-flight left it flat (node-side debug RPC admission). Debug CI runs are **correctness only**.
- 100 ms vs 500 ms relay: 500 ms halves miner-side freshness (debug 1,000: 59/103 empty blocks; release 1,500: inclusion p50 667 vs 309 ms). Per-message relay bandwidth not isolated.

Evidence: `docs/development/PHASE6_TPS_QUALIFICATION_2026-12-10.md`, `docs/development/PHASE6_TX_RELAY_INTERVAL_2026-12-10.md`, `docs/development/evidence/phase6-tps-1000-1500-local-20261210.txt`, `docs/development/evidence/phase6-tps-1500-2000-release-20261210.txt` (parsed lines + sha256 of full logs). Full gzip driver logs, `time -v` output, host dumps and patches: project file store `results/tps-1000-1500-20261210/` and `results/tps-1500-2000-release-20261210/` (not in git; logs are 2–3 MB each).

## Relevant files

- `testing/integration/tests/support/native_signed_throughput.rs` — workloads (`phase6_measures_{10000,15000,17500,20000}_native_signed_spends_at_{1000,1500,1750,2000}_offered_tps`), `submit_waves`, `sample_process`, `run_workload`.
- `testing/integration/tests/phase6_native_pow_relay.rs` — test binary.
- `protocol/flows/src/flowcontext/transactions.rs`, `kaspad/src/args.rs` — relay interval (#172).
- `.github/workflows/ci.yaml` — TPS steps (debug, branch-gated).

## Build and reproduce

```bash
sudo apt-get install -y protobuf-compiler time        # protoc is required
cargo test --locked --release -p kaspa-testing-integration --test phase6_native_pow_relay \
  --features phase6-staging-preview --no-run           # ~16 min cold on 4 vCPU; debug ~10 min
B=$(ls -t target/release/deps/phase6_native_pow_relay-* | grep -v '\.d$' | head -1)
/usr/bin/time -v $B --ignored --exact \
  native_signed_throughput::phase6_measures_15000_native_signed_spends_at_1500_offered_tps --nocapture > driver.log 2>&1
grep -E 'throughput_(window|summary|accounting|process|backlog_summary) ' driver.log
```
Env overrides: `KASCADE_SIMNET_TX_RELAY_INTERVAL_MS` (10..=5000), `KASCADE_SIMNET_THROUGHPUT_IN_FLIGHT` (1..=1024). Run one benchmark at a time (CPU contention skews results). Runtime: ~5 min (10k) to ~9 min (20k), dominated by funding.

## Next tasks (priority order)

1. (Done: CI run 48533764757 on `e2cfdfc` 8/8 green.)
2. Merge #172's branch (`87a2d39`) into #179's branch so #179 carries N-3; one CI run.
3. Open-loop or multi-submitter offer so 1,750/2,000 points reach their nominal rate (harness-only change).
4. 3× repeats per point for variance; 30–60 s offers.
5. Isolate relay bandwidth (inventory messages, bytes per node) at 50/100/250/500 ms.
6. Optional: release-build CI step (public repo, no budget cost; ~16 min build) if CI should produce performance evidence.
7. Three-host physical run (#159 operator package) — needed before any public performance claim.

## Dependencies and coordination

- Based on #172 → #165. #170 (coherent `getBlockDagInfo`) is **not** in this lineage; these runs never compare sink and DAA score from one response, so unaffected.
- The three-node convergence thread (branch `claude/project-thread-vq1tfr`) may add a `getBlockDagInfo` coherence observer to `native_signed_throughput.rs`, stacked on `e2cfdfc` in its own branch. Coordinate before editing `run_workload`.

## Owner decisions

- Approved: N-3 (relay override Simnet-only); 5 BPS target; 29B cap unchanged (not touched here).
- Owner instruction 10:44 UTC: do not merge or publicly announce performance results without owner approval.
- Unresolved: whether to change the production relay default from 500 ms (not proposed; bandwidth unmeasured); whether CI should gain a release-build TPS step.

## Acceptance criteria

Each reported point: exact SHA, build profile, host spec, raw log hash; all spends settled, zero rejections, fee conservation, three-node convergence asserted; release vs debug labelled; no minimum TPS asserted in tests.

## Prohibited

Changing consensus mass limits, block rate, validation, emission/tokenomics; changing the 500 ms production relay default; asserting TPS minima to "pass"; merging; force-pushing; public announcements of results; touching private Phase 7 material.

## Continuation prompt (copy-ready)

> You are continuing KASCADE Phase 6 performance qualification in the public repo DeepFriedBlockchains/KascadeNetwork. Read `handoffs/2026-12-10/03_PERFORMANCE_QUALIFICATION.md` and `docs/development/PHASE6_TPS_QUALIFICATION_2026-12-10.md` on branch `claude/project-thread-jd25uq` (draft PR #179, based on #172). CI run 48533764757 on e2cfdfc passed 8/8. First, merge #172's branch (`feat/phase6-configurable-tx-relay-interval-20261210` @ 87a2d39) into the #179 branch (no rebase or force-push). Next, make the throughput harness offer open-loop (or use multiple submitters) so the 1,750 and 2,000 TPS points reach their nominal rate, then run each of 1,500/1,750/2,000 three times in a release build, one at a time, recording SHA, host, raw log hashes, settled TPS, latency, block utilization, CPU, RSS, backlog and convergence. Keep release performance evidence separate from debug CI correctness. Do not change consensus mass limits, validation, block rate, tokenomics or the 500 ms production relay default. Do not merge or announce results; open/update draft PRs only, and push checkpoints often.

## Update 2026-12-11 ~01:15 UTC (restart, owner section 9)

- #179 head is now past `dca14a7`. The commits are: `73448bc`, which merges #172 `87a2d39` (N-3) without rebase; `9f8765b`, the opt-in open-loop offer `KASCADE_SIMNET_THROUGHPUT_OPEN_LOOP=1`; `e7c1997`, the label-gated `.github/workflows/perf-smoke.yaml`; and the results commit that carries this update.
- Perf smoke: Actions run 48629238270 passed, taking 21.5 min (16.5 build plus 4.7 run). The hosted runner reproduced 992.4 included TPS at 1,000. **Tests run 48629238089 on `e7c1997`: success.** To rerun, add the `perf-smoke` label to the PR. It reruns on every push while the label is present, so remove it afterwards.
- New release results, with build profile, hardware and duration in `docs/development/PHASE6_TPS_QUALIFICATION_2026-12-10.md` (Addendum):
  - Open-loop 1,750 offered 1,745 TPS and included 1,492.8 TPS.
  - Open-loop 2,000 offered 1,879 TPS and included 1,495.5 TPS, with a backlog of 4,302 and inclusion p99 of 7.0 s.
  - The relay sweep at 1,500 included 1,486.9 TPS at 50 ms, 1,470.7 TPS at 100 ms (mean of 4, range 1,456–1,487), 1,457.8 TPS at 250 ms and 1,403.6 TPS at 500 ms.
  - Every run settled every spend and converged.
- Still open: separate-host runs (blocked here: they need an external submitter client and the operator package on three machines), per-interval relay bandwidth, and offers of 30 s or longer.

## Update 2026-12-11 ~06:00 UTC (owner campaign section 8)

- `e70c7b1` adds `KASCADE_SIMNET_THROUGHPUT_SPENDS` (1..=200,000). It lengthens an offer and scales the block bound.
- 30 s sustained run at 1,500 nominal: 45,000 spends, closed loop, release build, 4 vCPU container, 20:13 wall clock. All spends settled and the nodes converged. Offered 1,508.2, included 1,489.8 and fee-settled 1,480.9 TPS. Peak backlog 756.
- Ceiling analysis: `docs/development/PHASE6_TPS_CEILING_ANALYSIS_2026-12-11.md`.
  - Under overload, every interior block holds exactly 307 spends, at compute mass 499,182 of 500,000 (1,626 per spend).
  - Steady-state capacity is 307 × ~5.0 BPS ≈ 1,535–1,538 TPS. The ~1,495 figure comes from the empty first block and the partial last block in a 10–13 s window.
  - CPU, RAM, release RPC admission and loopback P2P bytes all had headroom.
- Relay bytes do not depend on the interval: 12.3–12.6 MB were sent per 15,000 spends at 50–500 ms.
- Next: separate-host run (external submitter client + three machines); real-network propagation; offers longer than 30 s. No consensus limit change is proposed.
