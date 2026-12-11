# RPC and node troubleshooting

> TEST ONLY. Private developer Simnet.

## Quick checks

```bat
kascade.cmd status                  :: every node: process, RPC, DAA score, tip, peers, difficulty
kascade.cmd logs -Name seed         :: last 40 lines of a node's console output (also node-b, node-c, miner)
kascade.cmd logs -Name miner -Tail 100
```

Each node also writes rotating log files to `data\<node>\kcade-simnet\logs\`.

## Ports (all bound to 127.0.0.1 only)

| | seed | node-b | node-c |
| --- | --- | --- | --- |
| gRPC (test wallet, miner) | 19110 | 19210 | 19310 |
| P2P | 19111 | 19211 | 19311 |
| JSON wRPC (desktop wallet) | 18850 | 19212 | 19312 |

See who holds a port: `Get-NetTCPConnection -LocalPort 19110 -State Listen | Select OwningProcess`
then `Get-Process -Id <pid>`.

## Problems and fixes

**`status` shows `rpc unreachable` for a node that should be running.**
The process exited. Run `kascade.cmd logs -Name <node>`. Common causes: a port is in use (another
copy of this package, or an old node still running: `kascade.cmd stop`, or end `kaspad.exe` in
Task Manager), or the data folder belongs to a different package/profile (see "Start fresh").

**`timed out ... waiting for the seed P2P listener` or `both followers to connect`.**
The seed did not come up. Check `kascade.cmd logs -Name seed`. Followers use `--connect`, which
only dials the seed; start order matters, and `start` handles it.

**Followers have different DAA scores.**
Normal while mining: blocks arrive every ~200 ms and spread across nodes within a second.
`status` prints the spread. A spread that keeps growing for minutes means a follower lost the seed;
use `kascade.cmd restart`.

**Miner log says the node is not synced / no templates.**
Only the seed is a mining target and it is started with unsynced mining allowed. If you started the
seed by hand without `--enable-unsynced-mining`, stop and use `kascade.cmd start`.

**Desktop wallet cannot connect.** It only uses `ws://127.0.0.1:18850` (the seed). Check `status`
shows the seed running, and that no other program (e.g. another kaspad) holds port 18850.

**Rate is far from 5 blocks per second.**
Before warm-up, or right after changing miner threads, this is expected (see MINING-AND-WALLET.md).
Check the trend with `status` a few minutes apart (DAA score grows ~300 per minute at 5 BPS).

**`send` says not enough mature funds but `balance` shows plenty.**
Only `mature` counts. Coinbase needs 500 DAA score (~100 s). The error lists both amounts.

**`stop` warns that a node did not stop cleanly and was killed.**
The node replays its database on next start; balances are not affected (hard-kill recovery is part
of the acceptance tests). If it happens every time, collect `data\logs` and report it.

**`verify` fails.**
The package was modified or damaged. Do not run it; download it again and check the zip's SHA-256.

## Start fresh

```bat
kascade.cmd reset -Yes
```

stops everything and deletes `data\` (chain, test keys, logs). You will need `wallets` and `warmup`
again. Never point these nodes at data folders made by another package or network profile.

## What to send when reporting a problem

The output of `kascade.cmd status`, the folder `data\logs`, `BUILD-PROVENANCE.txt`, and the
exact command that failed. **Do not** send `data\keys` if you ever used those keys for anything
beyond this test network (you should not have).
