# Phase 6: what limits native signed throughput at ~1,495 included TPS (2026-12-11)

**Status: local release-build analysis on a single host. Not CI evidence, not a public
claim.** No consensus limit was changed.

**Setup for every figure:**

- Release build (`--release`, lto thin, `overflow-checks = true`).
- 4 vCPU Intel Xeon @ 2.10 GHz container, 15.7 GiB RAM, rustc 1.97.0.
- Three in-process Simnet nodes on loopback, about 5 BPS native mining, 100 ms tx relay.
- 1-in/1-out signed spends with the same fee.

Raw lines, per-block inclusion lists and log hashes:
`evidence/phase6-tps-openloop-relay-release-20261211.txt`.

## Answer

The ~1,495 TPS figure is **not a node limit**. It is the compute-mass limit of this
transaction shape (307 spends per block) multiplied by the block rate. A short measurement
window also dilutes it, because it contains one empty leading block and one partial trailing
block. Steady-state inclusion is **307 × ~5.0 BPS ≈ 1,535–1,538 TPS**. CPU, memory, RPC
admission and P2P bandwidth all had headroom.

## Evidence, stage by stage

| Stage | What was measured | Result |
| --- | --- | --- |
| Offered | Submission attempts per second (open-loop submitter, 2,000 nominal) | 1,879 TPS. The submitter itself stops short of 2,000 once admission slows under backlog (admission p95 102 ms). |
| Accepted (admitted) | RPC `submitTransaction` successes per second | 1,878 TPS. Zero rejections in every run, because any rejection panics the test. |
| Included | Spends in window blocks ÷ window time | 1,495.5 TPS over a 13.37 s window. |
| Settled | Fees settled by the next block ÷ window time | 1,473.6 TPS. The lag is one block, and the coinbase carries the parent's fees. |
| Backlog | Mempool depth sampled every 50 ms per node | It grows at offer − capacity, about 340 TPS, to a peak of 4,302. It drains to empty after the offer stops. |

### Block mass is the binding limit

Per-block inclusion in the overloaded runs (open loop 1,750 and 2,000), in block order:
`[0, 307, 307, …, 307, 45]` and `[0, 307, …, 307, 1]`. **Every block between the first and
the last holds exactly 307 spends.**

- Block 307 compute mass is 499,182 of 500,000 (99.84%). Each spend costs exactly 1,626
  compute mass, so ⌊500,000 / 1,626⌋ = 307. A 308th spend would exceed the limit.
- Transient mass is 326,648 of 1,000,000 (33%). Storage mass is 0 of 500,000, because the
  output equals the input minus the fee. Neither of these binds.
- The first window block is mined about 200 ms after submission starts, before any spend
  reaches the miner's mempool, so it is empty. The last block holds only the remainder.

2,000 nominal: 65 full blocks × 307 = 19,955 spends over 65 block intervals at 5.01 BPS gives
1,538 TPS. Spreading 20,000 spends over the whole 13.37 s window, including the empty first
block and the partial last block, gives 1,495.5 TPS. The gap between the two figures is
measurement-window overhead. It is not lost capacity.

### Below the ceiling, inclusion follows the offer

The 30 s sustained run offered 45,000 spends at 1,500 nominal, closed loop. It settled all of
them. It offered 1,508.2, admitted 1,507.7, included **1,489.8** and fee-settled **1,480.9**
TPS over a 30.2 s window. Wall clock was 20:13, and peak process RSS was 1.71 GiB.

Blocks alternated 307 / 293 (mean 300.0 per block after the first). The submitter delivers
600 spends per 400 ms, which is 300 per 200 ms block. The miner takes a full 307-spend block,
and the remainder of that wave fills the next block. At 1,500 TPS the chain is
**supply-limited**, just under capacity, which is why the backlog stays at about 600–756 and
does not grow.

### CPU, memory and network had headroom

- **CPU:** 1.7–2.7 cores mean out of 4 in-window, with p95 at most 2.94. That covers all three
  nodes plus the load driver. Nothing pinned at 4.
- **Memory:** in-window RSS peaked at 1.09 GiB for the 10–13 s runs and 1.48 GiB for the 30 s
  run. It grows with the UTXO set and mempool, not with rate.
- **RPC admission:** in release builds, admission p50 was 6–11 ms. Debug builds cap admission
  near 500 TPS, so CI debug runs are correctness checks only.
- **P2P bytes:** for 15,000 spends at 1,500, the three nodes sent 12.3–12.6 MB in total, at
  every relay interval from 50 to 500 ms. That is about 0.8 KB per spend across the network,
  and the spread between intervals is under 2%. Loopback imposes no bandwidth or latency, so
  **this does not show a real network would keep up** (see Limits).
- **Relay interval:** at 1,500, 250 ms and 500 ms lower inclusion to 1,458 and 1,404 TPS
  respectively. Those intervals deliver spends to the miner in bursts, so some blocks are
  built before the next burst arrives. 50 ms and 100 ms are within run-to-run spread
  (1,456–1,487 over 4 runs at 100 ms).

## What would raise the ceiling, and what must not

- Raising the compute-mass limit or the block rate would raise the number. That is a
  consensus change, and **it is not proposed here**.
- Smaller transactions would fit more per block at the same limit. A different shape, such as
  multi-output batches, gives a different TPS, but not more value transfer per mass.
- Neither the node nor its host is the bottleneck below the mass ceiling on this hardware.
  Optimizing node CPU paths would not raise included TPS until a real-network run shows CPU or
  propagation binding first.

## Limits of this analysis

- Single process, loopback links, one transaction shape and fee.
- A separate-host run needs three machines plus an external submitter client. It has not been
  done, so propagation time and bandwidth under real latency are unmeasured.
- Only 10–30 s measured windows. The longest is the 30 s / 45,000-spend run.
- One run per configuration, except four runs at 1,500 / 100 ms.
