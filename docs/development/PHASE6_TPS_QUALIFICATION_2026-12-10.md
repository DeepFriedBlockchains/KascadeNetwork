# Phase 6: native signed throughput qualification at 1,500 / 1,750 / 2,000 offered TPS (2026-12-10)

**Status: local release-build performance evidence. Not CI evidence, not a public
result.** Do not merge or announce without owner approval.

## Two kinds of evidence, kept separate

| Kind | Build | Where | What it establishes |
| --- | --- | --- | --- |
| Performance evidence | `--release` (lto thin, `overflow-checks = true`) | Local container runs, listed below | Throughput, latency, block use, CPU, memory, backlog, and convergence under load |
| Correctness validation | debug `test` profile | GitHub Actions `Test Suite` | All spends settle, no rejections, fees conserved, three nodes converge. **Not a throughput measurement.** Debug admission caps at about 450–500 TPS (see `PHASE6_TX_RELAY_INTERVAL_2026-12-10.md`) |

A debug CI pass on these workloads says nothing about 1,000+ TPS. A release number does
not replace the debug correctness run.

## Configuration

- **Host:** cloud container, 4 vCPU Intel Xeon @ 2.10 GHz (1 thread per core), 15.7 GiB RAM,
  Linux 6.18, rustc 1.97.0. Raw host dump: `evidence/phase6-tps-1500-2000-release-20261210.txt`.
- **Topology:** three in-process Simnet daemons (miner, submitter, follower) in one process,
  connected on loopback. Leader-centred: miner↔submitter and miner↔follower. Spends go to
  the submitter over gRPC. Blocks are built from the miner's template. P2P tx relay is
  100 ms on all nodes.
- **Mining:** native PoW Simnet, guarded 200 ms block interval (about 5 BPS). Mass limits are
  unchanged (compute 500,000). No validation is weakened. Assertions are correctness-only, and
  no minimum TPS is asserted.
- **Transactions:** 1-in/1-out signed P2PK spends with the same fee. A full block holds
  307 (compute mass 499,182), so the shape's ceiling is about 1,520 TPS at 5 BPS.
- **Offer:** waves every 400 ms, 32 concurrent submissions. A wave waits for its last
  admission, so a late wave delays the next one (closed loop).

| Test | Spends | Per wave | Nominal | Block bound |
| --- | --- | --- | --- | --- |
| `phase6_measures_15000_native_signed_spends_at_1500_offered_tps` | 15,000 | 600 | 1,500 TPS × 10 s | 300 |
| `phase6_measures_17500_native_signed_spends_at_1750_offered_tps` | 17,500 | 700 | 1,750 TPS × 10 s | 350 |
| `phase6_measures_20000_native_signed_spends_at_2000_offered_tps` | 20,000 | 800 | 2,000 TPS × 10 s | 400 |

## Results (release, one run each, 2026-12-10 10:52–11:17 UTC)

| Nominal | Offered (achieved) | Admitted | **Included** | **Fee-settled** | Window | Blocks (empty / ≥99% full) | Mean compute use |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1,500 | 1,520.6 | 1,519.5 | **1,483.5** | **1,458.6** | 10.11 s | 51 (1 / 35) | 95.6% |
| 1,750 | 1,561.0 | 1,560.3 | **1,492.3** | **1,470.3** | 11.73 s | 59 (1 / 54) | 96.5% |
| 2,000 | 1,633.5 | 1,632.8 | **1,498.9** | **1,477.2** | 13.34 s | 67 (1 / 65) | 97.1% |

Latency (µs, p50 / p95 / p99 / max):

| Nominal | Admission | Inclusion | Fee settlement | Miner mempool propagation p50 / p95 |
| --- | --- | --- | --- | --- |
| 1,500 | 9,249 / 40,487 / 56,206 / 71,145 | 268,281 / 478,021 / 571,127 / 1,238,151 | 466,967 / 676,591 / 762,284 / 1,439,327 | 153,992 / 227,428 |
| 1,750 | 11,703 / 58,753 / 80,415 / 104,621 | 377,345 / 1,087,752 / 1,598,398 / 3,353,931 | 577,685 / 1,285,276 / 1,790,204 / 3,535,786 | 175,381 / 260,729 |
| 2,000 | 9,614 / 65,778 / 87,948 / 111,307 | 584,665 / 2,151,505 / 3,323,077 / 6,105,419 | 783,750 / 2,355,998 / 3,528,708 / 6,339,251 | 199,608 / 287,316 |

Resources and backlog (whole process: three nodes plus the load driver):

| Nominal | CPU cores in window, mean (p50 / p95 / max) of 4 | RSS in window start → peak | Process max RSS (`time -v`) | Peak mempool (miner / submitter / follower) | P2P bytes tx, miner / submitter / follower |
| --- | --- | --- | --- | --- | --- |
| 1,500 | 2.24 (2.23 / 2.63 / 2.72) | 598 → 766 MiB | 853 MiB | 626 / 691 / 405 | 7.7 / 3.7 / 1.0 MB |
| 1,750 | 2.69 (2.74 / 2.92 / 2.98) | 650 → 865 MiB | 952 MiB | 960 / 1,052 / 772 | 9.1 / 4.4 / 1.2 MB |
| 2,000 | 2.58 (2.71 / 2.84 / 3.01) | 668 → 967 MiB | 1,044 MiB | 1,709 / 1,832 / 1,619 | 10.4 / 5.0 / 1.4 MB |

**Three-node convergence (asserted in every run):** after the drain all three nodes
reported:

- the same sink, virtual DAA score and pruning point;
- the identical virtual chain from the anchor, with no removed chain blocks;
- every settled spend in its UTXO set, with the input spent;
- an empty mempool.

All tips were observed within 2.8 ms, 5.8 ms and 5.8 ms of the closing block. Each block's
coinbase carried exactly its parent's subsidy plus fees.

## Interpretation

- **Sustained settled throughput saturates at about 1,480 TPS** fee-settled and 1,499 TPS
  included. That is 98–99% of the ~1,520 TPS compute-mass ceiling for this transaction shape
  at 5 BPS. Raising the offer from 1,500 to 2,000 raised inclusion by only 1%, while the share of
  blocks at least 99% full rose from 69% to 97%. Block space is the binding limit, as designed. It is not a node failure.
- **Overload behaviour is orderly:** zero rejections, a backlog that grows (peak 1,832 at
  2,000) and then drains to empty, and a three-node chain that stays identical. Tail inclusion
  latency degrades with the backlog: p99 is 0.57 s at 1,500, 1.6 s at 1,750 and 3.3 s at 2,000.
- **The offer did not reach 1,750 or 2,000.** The closed-loop submitter achieved 1,561 and
  1,634 TPS, because admission slowed under backlog (p95 59–66 ms) and late waves pushed
  later ones back. Those two rows are therefore "≥1,561" and "≥1,634" offered, not 1,750 and
  2,000. An open-loop submitter, or several submitter nodes, would be needed to offer a true
  2,000.
- **CPU headroom:** 2.2–2.7 of 4 cores for all three nodes plus the driver. Not CPU-bound here.

## Limits of this evidence

- Single host, loopback links, in-process daemons. There is no real network latency or
  bandwidth constraint, and nothing was run on separate machines.
- One transaction shape and fee, so no fee-market or mempool-eviction behaviour.
- 10-second offers, not hours of sustained load. One run per point, so no variance estimate.
- No CI confirmation. The CI steps on the `validation/...` branch run the debug profile and
  do not include 1,750 or 2,000.

## Next executable checks

1. Repeat each point 3× for variance, and add 30–60 s offers (funding time grows linearly:
   about 7 min of setup per 15,000 spends).
2. Use an open-loop or multi-submitter offer so the 1,750 and 2,000 points actually reach
   their nominal rate.
3. Switch the CI TPS steps to a release build if CI is to produce performance evidence. That
   is about 16 min of extra build, and the repository is public, so it costs no budget.
4. Run the three-host physical topology (#159 package).
