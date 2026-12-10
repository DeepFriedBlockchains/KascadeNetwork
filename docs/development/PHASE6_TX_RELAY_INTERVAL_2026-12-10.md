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

## How to measure (not done yet)

Run the ignored Phase 6 native signed throughput workloads in Simnet, once with the
default and once with, for example, `KASCADE_SIMNET_TX_RELAY_INTERVAL_MS=50`. Compare:

- miner-side propagation p50 (the 500 ms baseline run measured 351 ms);
- empty blocks mined inside the workload window;
- inclusion TPS at 1,000 and 1,500 offered TPS. The current harness workloads stop at a
  nominal 100 TPS, so these rates need their own workload configurations.

Also record the number of inventory messages and the bytes per node.

**Nothing has been measured with this change yet.** Do not change the production default
until these numbers exist.

## 1,000 and 1,500 offered TPS workloads (results pending)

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

**Results are pending.** No run of these workloads exists yet.
