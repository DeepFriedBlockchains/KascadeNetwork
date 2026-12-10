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
