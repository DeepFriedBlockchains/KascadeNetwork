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

## Loopback and physical rehearsal

Run each node in a dedicated foreground service on a sandbox host. Retain each data directory through clean shutdowns. Start a seed and follower on the same host:

```sh
python3 lab.py profile --data ./seed
python3 lab.py start --data ./seed
python3 lab.py start --data ./follower --p2p 127.0.0.1:19211 --rpc-port 19210 --peer 127.0.0.1:19111
```

For an approved two-host lab, replace the P2P endpoints with the two real RFC1918 addresses. For example, bind the seed on `10.23.0.11:19111`. Bind the follower on `10.23.0.12:19111` and set its explicit peer to `10.23.0.11:19111`. Allow the selected P2P ports only across the approved test segment. Each gRPC listener always binds to local loopback. Save each host's `profile` output and verify the expected genesis and configuration before mining.

```sh
python3 lab.py health --rpc-port 19110
python3 lab.py mine --rpc-port 19110 --mining-address "$SIMNET_PAYOUT"
```

Use a disposable Simnet payout address. The bundled miner uses one worker and the native solver. The health command reports TCP listener reachability. Confirm peer identity, selected tip, DAA and pruning commitments through the local gRPC observer before starting timing or treating a node as synchronized. Record actual host boundaries, interfaces, impairment settings and source and archive digests.

An isolated loopback seed with no configured peer can explicitly start with `--bootstrap-mining` to mine from the stale Simnet genesis. The option is rejected for RFC1918 listeners or a configured peer. Start without this option after a successful bootstrap to restore the daemon's normal synchronized-template check.

The package CI smoke uses a disposable loopback directory and the bundled miner. It captures a native submission from the miner log, queries the selected DAG through gRPC, stops the daemon cleanly, and compares the selected tip, pruning point and DAA score after reopening the same database. Replay the smoke from a checkout with Python 3, Protoc, and an HTTP/2-enabled curl:

```sh
python3 scripts/phase6-simnet/smoke-miner-reopen.py \
  /path/to/extracted/kascade-simnet rpc/grpc/core/proto /path/to/new/evidence
```

Retain per-node logs and block IDs. For a recovery drill, stop the follower cleanly, record its exact prior tip and the leader's accepted offline blocks, then reopen the follower with the same data and configuration. Compare every recovered block in order, the new selected tip and state commitments. Record RPC readiness and exact convergence separately. Poll process and disk stats using the packaged performance logs and the host supervisor. Unexplained divergence blocks qualification.
