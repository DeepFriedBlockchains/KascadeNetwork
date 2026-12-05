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

## Opt-in native 5 BPS archive

The standard archive keeps the inherited native 10 BPS Simnet profile. To prepare a distinct 5 BPS fixture from the same pinned checkout and binaries, run:

```sh
bash scripts/phase6-simnet/package.sh target/release ./dist/kascade-simnet-five-bps.tar.gz --five-bps
```

The Rust example serializes the entire `BlockrateParams::new::<5>()` value with native proof of work enabled and transparent coinbase. Packaging checks that the archived daemon reports `target_time_per_block_ms` as 200. Archive and per-file digests cover the generated profile.

Extract this archive into its own directory and use fresh data directories on all hosts. Verify and record the same archive checksum and 200 ms effective profile on each node before starting. Keep the two Simnet profiles on separate lab segments or rehearsal windows because they inherit the same network identity and genesis. Report observed accepted native block rates separately from the configured interval. This variant is a fixture for qualification and does not establish physical 5 BPS performance on its own.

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

Record actual host boundaries, interfaces, impairment settings, source commit and archive digests. Measure convergence through each host's local gRPC observer. Physical multi-host qualification requires results from the actual hosts.

The package CI smoke uses a disposable loopback directory and the bundled miner. It captures a native submission from the miner log, queries the selected DAG through gRPC, stops the daemon cleanly, and compares the selected tip, pruning point and DAA score after reopening the same database. Replay the smoke from a checkout with Python 3, Protoc, and an HTTP/2-enabled curl:

```sh
python3 scripts/phase6-simnet/smoke-miner-reopen.py \
  /path/to/extracted/kascade-simnet rpc/grpc/core/proto /path/to/new/evidence
```

Retain per-node logs and block IDs. For a recovery drill, stop the follower cleanly, record its exact prior tip and the leader's accepted offline blocks, then reopen the follower with the same data and configuration. Compare every recovered block in order, the new selected tip and state commitments. Record RPC readiness and exact convergence separately. Poll process and disk stats using the packaged performance logs and the host supervisor. Unexplained divergence blocks qualification.
