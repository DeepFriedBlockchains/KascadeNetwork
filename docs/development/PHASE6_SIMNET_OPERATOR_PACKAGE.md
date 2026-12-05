# Native Simnet operator package

This packaged Linux lab uses the inherited Simnet identity and genesis, native proof of work, transparent test coinbase, disabled DNS seeds and disabled UPnP. The configured target time is reported by the profile inspector. Maintain isolation through an approved VPN, private segment, or loopback. Keep mainnet and public testnet disabled.

## Build and verify

From a clean, pinned checkout with Rust and Protoc installed:

```sh
cargo build --locked --release -p kaspad -p kaspa-miner
bash scripts/phase6-simnet/package.sh target/release ./dist/kascade-simnet.tar.gz
cd dist
sha256sum -c kascade-simnet.tar.gz.sha256
tar -xf kascade-simnet.tar.gz
cd kascade-simnet
sha256sum -c SHA256SUMS
```

The package normalizes archive ordering, timestamp and ownership. Running packaging twice with identical binaries, tracked assets and toolchain metadata produces the same archive. Compare binary digests separately when qualifying independent builds. The package includes the node, miner, native JSON profile, launcher, license and selected build provenance.

## Select the physical rehearsal archive

Use one verified archive and its checksum on all three hosts. Actions run 47464239809 built the daemon and miner once and packaged both variants. Its build provenance records checkout `fa3b2a0edcca6a8c3a60eed765a5710a76a933ae`, the merge of PR #161 head `9584e1c140cf874d4a0d6cb102bdd68bfb606a56` into the approved candidate base.

| Isolated Simnet profile | Actions artifact | Configured interval | Loopback smoke |
| --- | --- | --- | --- |
| Native 10 BPS inherited profile | [15909316048](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47464239809/artifacts/15909316048) | 100 ms | Native acceptance and identical selected tip, pruning point and DAA 44 after clean reopen |
| Native 5 BPS operator fixture | [15909575452](https://github.com/DeepFriedBlockchains/KascadeNetwork/actions/runs/47464239809/artifacts/15909575452) | 200 ms | Native acceptance and identical selected tip, pruning point and DAA 41 after clean reopen |

Extract the archives into separate directories and use fresh data for each profile. Both share the Simnet identity and genesis. Use separate lab networks or separate rehearsal windows and stop all processes from the prior profile before changing profiles.

The 5 BPS profile also changes the inherited block-derived sampling, coinbase maturity and pruning settings. It retains the inherited Simnet reward settings outside the blockrate structure. Its single-node loopback smoke checks archive operation and startup. Report physical continuity, observed accepted BPS, and issuance qualification as separate results.

## Loopback and physical rehearsal

Run each node in a dedicated foreground service on a sandbox host. Retain each data directory through clean shutdowns.

A fresh seed may require bootstrap mining because the Simnet genesis is stale. Prepare the seed with a local gRPC observer and a disposable Simnet payout address. Leave the seed peerless on loopback for this step.

```sh
python3 lab.py profile --data ./seed --bootstrap-mining
python3 lab.py start --data ./seed --bootstrap-mining
```

In a second terminal, check the listener and start the bundled native miner:

```sh
python3 lab.py health --rpc-port 19110
python3 lab.py mine --rpc-port 19110 --mining-address "$SIMNET_PAYOUT"
```

The health command reports TCP reachability. Use the local gRPC observer to confirm that the native block appears in the selected chain, then record the selected tip, pruning point and DAA score. Stop the miner and seed cleanly and keep the seed database.

For a same-host rehearsal, reopen the seed with its normal synchronized-template check and start the follower after the seed has opened its P2P listener:

```sh
python3 lab.py start --data ./seed
python3 lab.py start --data ./follower --p2p 127.0.0.1:19211 --rpc-port 19210 --peer 127.0.0.1:19111
```

For an approved three-host lab, use identical verified archives and substitute the actual RFC1918 addresses for the example addresses below. Permit the selected P2P ports only across the approved lab segment. Each gRPC listener binds to local loopback. First run and save the effective profile on each host by replacing `start` with `profile` in its command.

| Host | Start command |
| --- | --- |
| Seed | `python3 lab.py start --data ./seed --p2p 10.23.0.11:19111` |
| Follower B | `python3 lab.py start --data ./follower --p2p 10.23.0.12:19111 --peer 10.23.0.11:19111` |
| Follower C | `python3 lab.py start --data ./follower --p2p 10.23.0.13:19111 --peer 10.23.0.11:19111` |

Start the seed with its bootstrapped data directory. Verify that it reports the persisted bootstrap tip, pruning point and DAA score. Start both followers only after confirming the seed's P2P listener. Confirm the expected direct connections and the same selected tip, pruning point and DAA across all three local gRPC observers. Then resume native mining on the seed with the normal synchronized-template check. If that check rejects the template because the lab tip has become stale, repeat the isolated loopback bootstrap on the seed before continuing.

Capture each node's local DAG state through its loopback gRPC listener. Run this command on each host from the pinned source checkout with Protoc and HTTP/2-enabled curl. Substitute the node's local RPC port and a distinct evidence filename.

```sh
python3 scripts/phase6-simnet/dag_snapshot.py rpc/grpc/core/proto \
  --rpc-port 19110 > dag-seed.json
```

The command records the network name, selected tip, pruning-point hash and virtual DAA score. Record separate snapshots before the shutdown, after the seed reopens, and once both followers converge. Preserve the ordered recovery evidence separately through the local gRPC observer.

Record actual host boundaries, interfaces, impairment settings, source commit and archive digests. Measure convergence through each host's local gRPC observer. Physical multi-host qualification requires results from the actual hosts.

The package CI smoke uses a disposable loopback directory and the bundled miner. It captures a native submission from the miner log, queries the selected DAG through gRPC, stops the daemon cleanly, and compares the selected tip, pruning point and DAA score after reopening the same database. Replay the smoke from a checkout with Python 3, Protoc, and an HTTP/2-enabled curl:

```sh
python3 scripts/phase6-simnet/smoke-miner-reopen.py \
  /path/to/extracted/kascade-simnet rpc/grpc/core/proto /path/to/new/evidence
```

## Three-host qualification procedure

### Host and archive preflight

The verified Linux x86-64 archives in Actions run 47464239809 contain the same dynamically linked ELF binaries. Its daemon references GLIBC_2.38 and GLIBCXX_3.4.30, and its miner references GLIBC_2.34. Check those requirements for the actual archive on every host. ARM hardware requires a separately built and qualified archive.

After verifying the outer archive checksum and inner `SHA256SUMS`, retain `BUILD-PROVENANCE.txt` and record each host's CPU model, RAM, kernel and distribution, storage device and free space, link interface and negotiated speed. For a pull-request build, the provenance commit can be the CI-generated merge checkout. Record both that commit and the approved PR head, with the workflow run that ties them together. Use the trusted extracted binaries for loader checks.

```sh
uname -m
getconf GNU_LIBC_VERSION
ldd -v bin/kaspad
ldd -v bin/zkas-miner
```

A missing runtime library, mismatched architecture or failed local daemon profile blocks that host until a compatible archive or host is available. A short same-host smoke can establish local startup before scheduling all three hosts. Physical recovery and resource measurements depend on the actual host and network.

### Startup, outage and recovery

Before the window, record the three physical hosts, assigned lab interfaces and P2P IPs, package checksums, pinned source commit and effective profile outputs. Confirm the host clocks agree before comparing logs. Keep RPC local to each host. Use the profile's P2P bind address and target interval in the report. Record `target_time_per_block_ms` on every host and check it matches the selected archive before joining the test segment. Use the 200 ms archive for the physical 5 BPS experiment and record measured acceptance over a defined workload window.

The packaged followers use `--connect`, which disables their inbound P2P listeners. Confirm the seed is listening on its lab interface before starting either follower. In the seed's local `ss -lnt` output, look for its configured P2P address and port. The followers are leaves and both dial the seed. Keep the seed's peer set limited to the two approved hosts through the lab network policy. Avoid reusing a database concurrently when moving the seed between the loopback bootstrap and its private interface.

Capture raw local gRPC `GetConnectedPeerInfo` responses. The seed must see exactly two inbound connections from follower B and follower C. Each follower must see one outbound connection to the configured seed endpoint. Identify inbound peers by their lab source address and node ID because their TCP source ports can be ephemeral. Wait for peer admission and matching DAG snapshots before starting native mining. If the seed tip becomes stale, stop the private seed and miner before repeating the loopback-only bootstrap. Resume the rehearsal with a fresh anchor and normal template checks.

For each drill, use a stable starting anchor captured on all three hosts with the miner paused. Reconfirm peers and chain agreement before the next drill.

1. **Clean follower restart.** Stop B gracefully and retain its data. Confirm B has exited and A and C remain connected. Mine a bounded batch on A while B is down and verify C tracks A. Pause the miner before collecting A's selected-chain reference for the batch. Reopen B using its original database and identical command. Record its process restart, local RPC readiness and exact chain convergence as separate timestamps.
2. **Temporary P2P outage with B running.** Apply an approved, reversible isolation rule on the lab interface for only the A–B P2P flow in both directions. Preserve B's local RPC and the A–C link. Record rule application, its counters or equivalent isolation evidence, and the time it is removed. Mine another bounded batch while isolated. Record that B's DAG snapshot remains on the anchor and C continues tracking A. TCP peer status may lag a packet drop, so use the isolation counters and stalled tip to establish the outage. Restore the A–B path and record B's first exact convergence while leaving its daemon and database in place.

Freeze the reference tip for each drill by pausing the miner. Query `GetVirtualChainFromBlock` on each host with `startHash` set to that drill's recorded anchor and `includeAcceptedTransactionIds` false. Require an empty `removedChainBlockHashes` list and byte-for-byte agreement of `addedChainBlockHashes` in low-to-high order with the seed's accepted selected-chain reference. Require exact agreement on the final selected tip, DAA score and pruning-point hash. Record the restored topology and one subsequent block relayed to both followers.

### Operator captures

On each host, set `LAB_IFACE` to the approved interface, `NODE_PID` to that host's daemon PID, and `DATA_DIR` to its active database directory. Capture the stage label, UTC timestamp and command output before mining, immediately before and after each outage or restart, and at final convergence. Use the same host and interface for counter deltas. Record PIDs before and after a restart separately.

```sh
date -u +%FT%T.%NZ
ip -br address show dev "$LAB_IFACE"
ip -s link show dev "$LAB_IFACE"
ss -lnt
ss -nt
ps -p "$NODE_PID" -o pid,etimes,%cpu,rss,nlwp
df -Pk "$DATA_DIR"
```

The process CPU value is lifetime-averaged. Keep per-stage daemon performance logs for interval-level measurements. Interface counters include other traffic on that interface, so attribute test traffic only on a dedicated link or from separately scoped P2P counters. Record storage usage at stable boundaries, and keep loss-rule counters in addition to interface totals.

Keep the raw peer and selected-chain RPC captures, DAG snapshots, node and miner logs, outage timestamps and rule counters alongside the profiles, host mapping and archive checksums. The DAG snapshot command covers the tip and DAA evidence. Arrange a local gRPC observer for the peer and ordered-chain RPCs before starting the window. Record convergence timing on the affected host or from synchronized operator timestamps. Archive failed stages and stop qualification on unexplained divergence.
