# Phase 6: RPC transaction admission bottleneck (2026-12-11)

Status: measurement only. No node, RPC or consensus code changed. Not CI evidence.

## Question
#179 showed admission topping out near 1,879 TPS (release, open loop, one gRPC
connection) and near 450–500 TPS in debug, with higher in-flight counts only
adding latency. Is that the node's RPC capacity, or something in front of it?

## Code finding
The gRPC server gives `SubmitTransaction` the default route properties:
1 handler task and a 256-slot queue per connection, `Enqueue` policy
(`rpc/grpc/server/src/request_handler/factory.rs`, defaults in `method.rs`;
only `SubmitBlock` is widened). The handler loop (`handler.rs`) awaits each
request before taking the next, so **one gRPC connection admits transactions
strictly one at a time**. Client in-flight requests only pipeline the network
hop; extra requests wait in that queue. The throughput harness submits over a
single `GrpcClient`, so it measured one connection's serial admission rate.
Behind the route, `validate_and_insert_transaction` runs on the blocking pool
and verifies signatures outside the mempool lock, so separate connections can
admit in parallel up to the mempool write lock and CPU.

## Measurement
Test: `phase6_measures_rpc_admission_capacity_with_{2,4}_driver_workers`
(`testing/integration/tests/support/native_signed_throughput.rs`, ignored).
Release build, 4 vCPU container, single-process 3-node native Simnet
(leader/submitter/follower), 100 ms tx relay. 21,000 funded 1-in/1-out signed
spends; 7 steps of 3,000; **no mining during a step**; every step starts from
empty mempools; mempools drained by mining between steps. Admission TPS =
spends / (first attempt to last admission). CPU is the whole shared process.

| Connections x in-flight | Run A TPS (2 driver threads) | Run B TPS (4 driver threads) | Latency p50 / p99 (A) | Process CPU cores |
|---|---|---|---|---|
| 1 x 1 | 1,640 | 1,579 | 0.52 / 3.4 ms | 1.65–1.68 |
| 1 x 8 | 3,187 | 3,227 | 1.9 / 9.9 ms | 2.50–2.56 |
| 1 x 32 | 3,113 | 2,882 | 8.3 / 22.8 ms | 2.53–2.59 |
| 1 x 128 | 2,866 | 3,002 | 43.1 / 66.2 ms | 2.49–2.51 |
| 4 x 8 | 8,771 | 8,394 | 3.2 / 9.0 ms | 3.27–3.39 |
| 4 x 32 | 10,658 | 7,402 | 10.6 / 23.2 ms | 3.33–3.34 |
| 8 x 32 | 8,824 | 10,972 | 22.5 / 75.4 ms | 3.47–3.50 |

Both runs: 21,000/21,000 admitted, 0 rejected, every spend settled on all three
nodes, mempools empty at the end. Peers held every admitted spend 0.25–0.63 s
after the last admission. Raw lines: `evidence/phase6-rpc-admission-sweep-20261211.txt`.

## Conclusions (measured unless marked)
1. One connection plateaus at about 2,900–3,200 TPS no matter how many requests
   are in flight; going from 8 to 128 in flight raised p50 latency from 1.9 to
   43 ms with no throughput gain. That is a serial queue, as the code shows.
2. Four or more connections reach 7,400–11,000 TPS, with the process at
   3.3–3.5 of 4 cores. Multi-connection admission is CPU-bound on this host;
   step-to-step spread is wide because each step lasts only ~0.3 s.
3. RPC admission has at least 5x headroom over the ~1,535 TPS compute-mass
   inclusion ceiling, provided submitters use more than one connection.
4. Inference, not measured here: #179's 1,879 TPS admission was one connection
   while blocks were mined and 300-spend blocks processed on the same 4 cores,
   which lowers the ~3,000 TPS no-mining single-connection rate. The debug-build
   ~500 TPS cap is the same serial route with slower per-transaction work; a
   debug sweep was not run.

## Implications
- Throughput harnesses should spread submissions over several connections
  (for example `Daemon::new_clients`) before attributing limits to the node.
- Wallets and pools submitting high volumes over one gRPC connection are capped
  by this route. Widening `SubmitTransaction` tasks (as was done for
  `SubmitBlock`) is a possible node change; it is not made here and would need
  its own review (fairness across connections, mempool lock contention, DoS).
- Not covered: wRPC (Borsh/JSON) path, separate-host clients, admission while
  mining at full blocks over several connections, debug build, larger steps.
