# Phase 6: configurable P2P transaction relay interval (2026-12-10)

## What changed

- `TransactionsSpread` (protocol/flows/src/flowcontext/transactions.rs) now stores its
  inventory batching interval as a field. The former `BROADCAST_INTERVAL` const is now
  `DEFAULT_BROADCAST_INTERVAL = 500 ms`.
- New daemon flag `--tx-relay-interval-ms=<MS>` (env `KASPAD_TX_RELAY_INTERVAL_MS`, config
  file key `tx-relay-interval-ms`). It accepts 10..=5000. Values outside that range fail at
  startup, whether they come from the command line or the config file.
- Plumbing: `Args.tx_relay_interval_ms: Option<u64>` -> `Args::apply_to_config` ->
  `Config.tx_relay_interval_ms` -> `FlowContext::new` ->
  `TransactionsSpread::with_broadcast_interval`.
- Integration harness: the native signed throughput tests read
  `KASCADE_SIMNET_TX_RELAY_INTERVAL_MS`. `ArgsBuilder::tx_relay_interval_ms` is also
  available.

## Default preserved

If the flag is absent, the value is `None` at every layer. `FlowContext` then uses
`DEFAULT_BROADCAST_INTERVAL`, which is still exactly 500 ms. Every network (mainnet,
testnet, devnet, simnet) behaves as before. Existing integration tests do not set the
value. Unit tests pin the default to 500 ms, and an args test checks that the CLI default
constant matches the p2p default.

## Bandwidth trade-off

A shorter interval spreads the same transactions over more, smaller `InvTransactions`
messages. Each one is sent to every peer, or to 8 peers for throttled rebroadcasts. Each
peer then sends more transaction requests and responses. Per-message overhead and peer
round trips grow roughly in proportion to 500 / interval when inventory flows steadily.
The total number of transaction IDs and transaction bodies stays the same. A full message
(`MAX_INV_PER_TX_INV_MSG`) still flushes right away, whatever the interval.

## How to measure

Run the ignored Phase 6 native signed throughput workloads in Simnet, once with the
default and once with, for example, `KASCADE_SIMNET_TX_RELAY_INTERVAL_MS=50`. Compare:

- miner-side propagation p50 (the 500 ms baseline run measured 351 ms);
- empty blocks mined inside the workload window;
- inclusion TPS at 1,000 and 1,500 offered TPS. The current harness workloads stop at a
  nominal 100 TPS, so these rates need their own workload configurations.

Also record the number of inventory messages and the bytes per node.

Throughput and latency for both intervals are now measured locally (see Results below).
Inventory message counts and bytes per node are still unmeasured. Do not change the
production default until they are.

## 1,000 and 1,500 offered TPS workloads

Two ignored-by-default tests in `testing/integration/tests/support/native_signed_throughput.rs`
supply the workload configurations mentioned above. Consensus code and mass limits do not change:

| Test | Spends | Wave (every 400 ms) | Nominal offer | Block bound |
| --- | --- | --- | --- | --- |
| `phase6_measures_10000_native_signed_spends_at_1000_offered_tps` | 10,000 | 400 | 1,000 TPS for 10 s | 250 |
| `phase6_measures_15000_native_signed_spends_at_1500_offered_tps` | 15,000 | 600 | 1,500 TPS for 10 s | 300 |

- The setup matches the 500 TPS run: three in-process Simnet daemons (miner, submitter and
  follower), about 5 BPS guarded native mining, and 1-in/1-out signed spends with the same
  fee. Each test sets the relay interval to 100 ms on all three nodes. The
  `KASCADE_SIMNET_TX_RELAY_INTERVAL_MS` override still takes precedence. The test prints the
  interval it used.
- Submission is concurrent, with 32 RPC calls in flight per wave. This uses the bounded
  `buffer_unordered` submitter ported from PR #169.
- Funding: each mature coinbase output is split into 8 equal outputs by standard fan-out
  transactions (storage mass is about 53k, below the 100k standard cap). These transactions
  are mined before the measured window. Funding therefore needs about `spends / 8` coinbase
  blocks instead of one per spend: about 1,880 blocks rather than 15,000 for the larger run.
- Mining stops as soon as every spend is included, or when it reaches the block bound.
- The `phase6_native_signed_throughput_window` line reports in-window values only, from the
  first submission attempt to the block that carries the last inclusion:
  - window blocks and how many were empty or at least 99% full;
  - compute-mass utilization (mean, p50, p95 and max);
  - offered, admission, inclusion and fee-settlement TPS;
  - latency p50, p95, p99 and max.
- Per-node `backlog_summary` lines give the peak and final mempool depth.
- Assertions cover correctness only: every spend settles, there are zero rejections, fees
  are conserved per block, and the three nodes agree. **No minimum TPS is asserted.**
  Throughput is measured to find where inclusion stops following the offer. The compute-mass
  ceiling for this transaction shape is about 1,520 TPS at 4.96 BPS.
- CI: on `validation/phase6-tps-1000-1500-profiles-20261210`, each test has its own step
  and evidence upload (`phase6-native-signed-1000-tps` and `phase6-native-signed-1500-tps`).
  Each step is bounded at 30 or 35 minutes.

## Results: local runs, 2026-12-10

**Where:** one cloud container (4 vCPU Intel Xeon @ 2.10 GHz, 15 GiB, rustc 1.97.0). All
three daemons run in one process, so this is a single-host Simnet, one transaction shape
(1-in/1-out signed, same fee). These are **local runs, not CI**. No GitHub Actions run of these
steps exists yet. Raw lines and log hashes are in
`docs/development/evidence/phase6-tps-1000-1500-local-20261210.txt`.

Every run passed every correctness assertion: all spends were admitted, included and
fee-settled, no submission was rejected (any rejection panics the test, so the printed
`rejected=0` is enforced, not just printed), fees were conserved per block, and the three
nodes agreed on the tip.

### Release build (`cargo test --release`): the real node numbers

| Nominal offer | Relay | Offered TPS | Inclusion TPS | Fee-settled TPS | Window blocks (empty / ≥99% full) | Mean compute use | Inclusion p50 / p95 / max | Peak backlog (submitter) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1,000 | 100 ms | 1,021.1 | 989.5 | 971.5 | 51 (1 / 23) | 64% | 246 / 437 / 478 ms | 400 |
| 1,500 | 100 ms | 1,519.2 | 1,455.9 | 1,429.2 | 52 (1 / 37) | 94% | 309 / 569 / 1,352 ms | 740 |
| 1,500 | 500 ms (default) | 1,503.4 | 1,401.9 | 1,378.0 | 54 (2 / 44) | 90% | 667 / 1,225 / 2,459 ms | 1,349 |

- At a 1,500 TPS offer the chain runs at its compute-mass ceiling: 37 of 52 window blocks are
  at least 99% full and mean utilization is 94%. Inclusion (1,456 TPS) is about 96% of the
  offer. The rest drains in the few blocks after the offer ends. The ~1,520 TPS ceiling is a
  property of this transaction shape at 5 BPS, not a node bottleneck.
- At a 1,000 TPS offer inclusion tracks the offer (99%) with headroom: most blocks are not full.

### Debug build (`cargo test`, the profile CI uses)

| Nominal offer | Relay | In flight | Offered TPS | Inclusion TPS | Window blocks (empty / ≥99% full) | Admission p50 | Inclusion p50 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1,000 | 100 ms | 32 | 446.1 | 443.0 | 112 (1 / 0) | 69 ms | 344 ms |
| 1,500 | 100 ms | 32 | 498.0 | 493.8 | 151 (1 / 0) | 62 ms | 356 ms |
| 1,000 | 500 ms | 32 | 479.8 | 466.0 | 103 (59 / 2) | 52 ms | 682 ms |
| 1,000 | 100 ms | 128 | 484.2 | 473.9 | 105 (1 / 0) | 239 ms | 506 ms |

- In the debug build the submitter could not offer more than about 450–500 TPS. Raising
  in-flight RPC submissions from 32 to 128 left throughput flat and quadrupled admission
  latency, so the limit is the debug node's RPC admission path, not the client. The release
  build removes it (admission p50 9–11 ms).
- **Consequence for CI:** the CI steps on this branch use the debug profile. They will
  pass, but they measure about 450–500 TPS, not 1,000 or 1,500. They should not be read
  as 1,000/1,500 TPS evidence unless the steps are changed to a release build.

### Relay interval comparison

- With the default 500 ms relay, transactions reach the miner in bursts. In the debug
  1,000 TPS run, 59 of 103 window blocks were empty, and inclusion p50 was 682 ms against
  344 ms at 100 ms.
- At 1,500 TPS in release, 500 ms relay gave lower inclusion TPS (1,402 vs 1,456),
  inclusion p50 667 ms vs 309 ms, and a peak submitter backlog of 1,349 vs 740.
- The 100 ms setting cuts first-inclusion latency roughly in half under load. Inventory
  message counts and bytes per node were **not** measured. The bandwidth cost in the section
  above is still unquantified, so the production default stays 500 ms.

### Harness change

`KASCADE_SIMNET_THROUGHPUT_IN_FLIGHT` (1..=1024) overrides the per-wave in-flight
submission count for the native signed throughput workloads. Unset keeps each workload's
value. It was used for the 128 in-flight run above. No node or consensus code changed.

### Not covered

- Multiple hosts, real network latency, and mixed transaction shapes or fees.
- A single run per configuration. No repeat runs, so no variance estimate.
- CI confirmation. No GitHub Actions run of these steps exists yet.
