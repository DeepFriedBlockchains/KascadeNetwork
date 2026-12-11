# KASCADE private Simnet MVP — operator and tester guide

> **TEST ONLY. NOT A PUBLIC TESTNET. NO REAL VALUE.**
> This package runs an isolated, developer-operated Simnet. Coins mined here are worthless test units.
> Keys made by the bundled test wallet are written **in plain text** and must never hold value.
> Do not expose node ports to the internet. Do not reuse any key, seed or address on another network.
>
> **Economics are inherited, not KASCADE-approved.** The node still uses the inherited Simnet
> coinbase rules (perpetual tail and 5% developer fee). The approved 29B cap (21B main + 8B tail)
> and the 90/10 → 90/8/2 reward split are **not active** in this build. This network is not
> economically representative and must not be described as such.

## What is in the package

| File | Purpose |
| --- | --- |
| `bin/kaspad` (`.exe`) | KASCADE node, built with the opt-in `kcade*` address identity |
| `bin/zkas-miner` (`.exe`) | Native proof-of-work CPU miner (single thread by default) |
| `bin/kcade-simnet-testwallet` (`.exe`) | Disposable-key transparent test wallet (Simnet only) |
| `native-pow.json` | Native 5 BPS Simnet profile (200 ms target, PoW on, transparent coinbase) |
| `EFFECTIVE-PROFILE.json` | Profile the packaged node reported at build time, incl. genesis hash and coinbase maturity |
| `lab.py` | Launcher: `profile`, `start`, `health`, `mine` |
| `mvp_acceptance.py` | Automated three-node end-to-end acceptance run |
| `SHA256SUMS`, `BUILD-PROVENANCE.txt` | Per-file digests, source commit, Cargo.lock digest, toolchain |

## Network profile (experimental, isolated)

* Network: inherited Simnet identity (`zkas-simnet` network id, inherited Simnet genesis). The
  `kcade-<net>` network id is being tested separately and is **not** in this package. Keep this
  network on loopback or an approved private segment so it cannot meet any other Simnet node.
* Block rate: 5 BPS target (`target_time_per_block_ms = 200`), native proof of work.
* Coinbase maturity: 500 DAA score (about 100 seconds at 5 BPS). See `EFFECTIVE-PROFILE.json`.
* Addresses: `kcadesim:` only. Inherited `zkassim:` strings are refused, and are a different string for the same key.
* DNS seeding and UPnP: disabled. gRPC binds to `127.0.0.1` only. Unsafe RPC: disabled.
* Experimental rules **not** enabled: H-2 issuance commitments, finite emission (#173), M-7, KRN, Phase 7.

## Requirements

* Linux x86_64, or Windows 10/11 x64 (see "Windows" below).
* Python 3.9 or newer on `PATH` (launcher and acceptance driver use only the standard library).
* Free local ports. Defaults: gRPC 19110, P2P 19111.

## Verify the download

```sh
sha256sum -c kascade-private-simnet-mvp-linux-x64.tar.gz.sha256
tar -xf kascade-private-simnet-mvp-linux-x64.tar.gz
cd kascade-private-simnet-mvp
sha256sum -c SHA256SUMS
```

Windows (PowerShell): `Get-FileHash .\kascade-private-simnet-mvp-windows-x64.zip -Algorithm SHA256` and compare with the `.sha256` file. After extracting, compare `Get-FileHash bin\kaspad.exe` with the line in `SHA256SUMS`.

## Quick check: run the automated acceptance

This starts three nodes on loopback, mines, spends, restarts nodes and checks every result.
Most of the time is the one-time difficulty warm-up (step 2 below); the rest takes about 10 minutes. It writes JSON evidence to the directory you give it.

```sh
python3 mvp_acceptance.py . ./evidence-run1
# optional: also drive the desktop wallet's headless CLI (wallet PR #37) over JSON wRPC
python3 mvp_acceptance.py . ./evidence-run2 --desktop-wallet-cli /path/to/kcadesim-wallet
```

Nodes started by the driver also serve JSON wRPC on `127.0.0.1:<rpc port + 2>` for the desktop wallet
(`lab.py start --json-rpc-port N`).

On Windows: `py mvp_acceptance.py . .\evidence-run1`. A passing run ends with `ALL STEPS PASSED`
and writes `evidence-run1/summary.json`. Every step is in `evidence-run1/steps.jsonl`.

## Owner console: one-click start on Windows

No Rust and no compiling. You need Python 3.9+ (from python.org, "Add to PATH" or the `py` launcher).
Double-click these files in the extracted folder (each one runs `owner.py`; on Linux run
`python3 owner.py <command>` instead):

| File | What it does |
| --- | --- |
| `1-make-test-keys.cmd` | Makes disposable keys A and B in `owner-data\keys\` (never overwrites) and prints their `kcadesim:` addresses. |
| `2-start-network.cmd` | Starts the seed, node B and node C on 127.0.0.1, then the CPU miner paying key A. Prints a status line per node every 30 s. **Ctrl+C (or Ctrl+Break) in that window stops the miner and all nodes cleanly.** Double-click it again to restart from the same data. |
| `start-single-node.cmd` | Same with only the seed node. |
| `status.cmd` | DAA score, blocks, rate, difficulty, peers and sink for each running node. |
| `balances.cmd` | Total, mature and immature balance of keys A and B. |
| `send-test-payment.cmd` | Pays 10 test KCADE from A to B through node C (not the mining node) and waits for 10 confirmations. Add `--amount 25` or `--direction b-to-a` from a terminal. |
| `open-desktop-wallet.cmd` | Opens the desktop wallet from `desktop-wallet\` (when bundled) pointed at the seed's JSON wRPC port 18850 with coinbase maturity 500. |
| `stop-network-hard.cmd` | Only if the network window was closed with its X button: force-stops what it left running. Nodes check and resync their databases on the next start. |
| `qualify-5bps-two-hours.cmd` | Stop the network first. Starts the three nodes, waits for the warm-up gate, then measures blocks per second for 120 minutes in 10-minute windows (about three hours in all). Passes only if the overall rate is 4.5 to 5.5 blocks/s, every window is 4.0 to 6.0, DAA score tracks block count within 5 % and the three nodes agree. Writes `qualification-evidence\sustained-summary.json`. This is single-computer evidence, not multi-host qualification. |

Ports: seed gRPC 19110, P2P 19111, JSON wRPC 18850; node B 19210/19211/19212; node C 19310/19311/19312.
All loopback. Data: `owner-data\seed`, `owner-data\node-b`, `owner-data\node-c`; logs in `owner-data\logs\`.
To start completely fresh, stop everything and delete the `owner-data` folder (this also deletes the test keys).

First run: difficulty starts at the minimum, so blocks come far faster than 5 per second until the
difficulty adjustment catches up (about 20 to 40 minutes on one CPU thread; see "Measured behaviour").
Sending and receiving work during that time. Coinbase rewards become spendable after 500 DAA score.

## Desktop wallet

The desktop wallet (wallet repository, Duet branch `duet/wallet-pending-spends-20261211` on top of
draft PR #37) talks to the node over JSON wRPC on loopback. It reads two settings at startup:
`KASCADE_SIMNET_WRPC_PORT` (default 18850, the seed here) and `KASCADE_SIMNET_COINBASE_MATURITY`
(default 1000; this package uses 500). `open-desktop-wallet.cmd` sets both. Its keys stay in the
native process and are discarded when it exits; nothing is imported from or exported to the webview.
The package built from this repository does not include the wallet. The owner's private Windows
package is assembled in the private wallet repository (workflow `simnet-owner-package.yml`): it adds
`desktop-wallet\kascade-wallet-simnet-TEST-ONLY.exe` with its own `SHA256SUMS` and
`BUILD-PROVENANCE.txt`, and `OWNER-PACKAGE.txt` at the top. Windows 10/11 needs the Microsoft Edge
WebView2 runtime, which current Windows includes. The wallet's send screen has not yet been driven end
to end in a real WebView by automation; that is part of the owner's Windows checklist below.

## Manual operation

Use one terminal per process. Commands are shown for Linux; on Windows use `py` instead of `python3`
and `bin\kcade-simnet-testwallet.exe` instead of `./bin/kcade-simnet-testwallet`.

### 1. Make disposable test keys

```sh
./bin/kcade-simnet-testwallet keygen --out key-a.json
./bin/kcade-simnet-testwallet keygen --out key-b.json
```

Each prints a `kcadesim:` address. The tool refuses to overwrite an existing key file.

### 2. Bootstrap the seed node and warm up difficulty (first run only)

The inherited Simnet genesis is old and starts at the minimum difficulty, so a fresh seed needs a
peerless bootstrap. At first the CPU miner produces hundreds of blocks per second; the difficulty
adjustment (a 13,220-DAA sampled window at 5 BPS) then raises difficulty until the rate settles near
5 blocks per second. On a 4-core cloud VM this took well over 20 minutes (see "Measured behaviour").
The automated acceptance waits until three consecutive 60-second windows are between 4.0 and 6.5 DAA/s with difficulty not falling.

```sh
python3 lab.py start --data ./seed --utxoindex --bootstrap-mining
python3 lab.py mine --rpc-port 19110 --mining-address <address A>      # second terminal
./bin/kcade-simnet-testwallet info --rpc 127.0.0.1:19110                # repeat; watch virtual_daa_score
```

When the DAA score grows by about 300 per minute, stop the miner and the seed with Ctrl+C. Keep the
seed's `--data` directory: later runs start from it and need no warm-up. The block rate always follows
the total hash rate, so adding miners or faster hosts changes it until difficulty adapts again.

### 3. Start three nodes

```sh
python3 lab.py start --data ./seed --utxoindex
python3 lab.py start --data ./node-b --utxoindex --rpc-port 19210 --p2p 127.0.0.1:19211 --peer 127.0.0.1:19111
python3 lab.py start --data ./node-c --utxoindex --rpc-port 19310 --p2p 127.0.0.1:19311 --peer 127.0.0.1:19111
```

`--peer` uses `--connect`, which turns off inbound peers on that node, so every follower connects to the seed (a star).
For three hosts on an approved private segment, use each host's RFC1918 address in `--p2p` and `--peer`.
The launcher refuses public addresses.

### 4. Mine

```sh
python3 lab.py mine --rpc-port 19110 --mining-address <address A>
./bin/kcade-simnet-testwallet info --rpc 127.0.0.1:19110      # sink, DAA score, peers, difficulty
```

### 5. Balance, send, confirm

```sh
./bin/kcade-simnet-testwallet balance --address <A> --profile native-pow.json
./bin/kcade-simnet-testwallet send --rpc 127.0.0.1:19310 --key key-a.json --to <B> --amount 100 --profile native-pow.json
./bin/kcade-simnet-testwallet wait --rpc 127.0.0.1:19210 --txid <txid> --address <B> --confirmations 10
./bin/kcade-simnet-testwallet balance --rpc 127.0.0.1:19210 --address <B>
```

`send` selects mature outputs, computes the relay fee from the transaction mass, signs with Schnorr,
verifies the signature locally, and submits. `--dry-run` signs without submitting.
Coinbase outputs become spendable after 500 DAA score.

### 6. Stop and restart

Ctrl+C stops a node cleanly. Restart it with the same command and the same `--data`. It reloads its
database, reconnects and catches up. Balances do not change on restart.

## Error messages

The test wallet prints one JSON object on stderr and exits with a code:

| Exit | Meaning | Typical cause |
| --- | --- | --- |
| 2 | `usage` | Invalid or non-Simnet address, inherited `zkassim:` prefix, bad amount, key file problem |
| 3 | `rpc_unavailable` | Node not running, wrong `--rpc` port, node started without `--utxoindex` |
| 4 | `insufficient_mature_funds` | Not enough mature coins; output lists mature and immature amounts |
| 5 | `rejected` | Node refused the transaction (e.g. double spend) |
| 6 | `timeout` | Not settled within `--timeout-secs` |

## Troubleshooting

* **Miner reports the node is not synced**: the tip is stale. Repeat the peerless bootstrap (step 2) on the seed.
* **Node exits at start with a profile mismatch**: you are running `lab.py` from a different package; use the files from one verified package only.
* **`rpc_unavailable` with a running node**: start every node with `--utxoindex`; check `--rpc` matches `--rpc-port`.
* **Nodes do not connect**: start followers only after the seed's P2P listener is up; check the `--peer` address and port.
* **Start fresh**: stop everything and delete the `--data` directories. Never reuse these directories with another package or profile.

## Windows

The Windows x64 package is built and exercised on GitHub-hosted `windows-latest` runners by
`.github/workflows/phase6-private-simnet-mvp.yaml`. That is CI evidence on a Windows Server VM, not
qualification on a physical Windows 10/11 desktop. To qualify a desktop, run on it:

```powershell
Expand-Archive kascade-private-simnet-mvp-windows-x64.zip -DestinationPath .
cd kascade-private-simnet-mvp
py mvp_acceptance.py . .\evidence-desktop
```

and keep `evidence-desktop\` as the result. Windows Defender may ask to allow `kaspad.exe` on private networks; allow only private networks.

## Acceptance checklist

| # | Check | Automated step |
| --- | --- | --- |
| 1 | Package digests verify | manual (`sha256sum -c`) |
| 2 | Node reports 200 ms native PoW Simnet profile, DNS seeding off | `01_profile` |
| 3 | Disposable `kcadesim:` keys generated | `02_disposable_keys` |
| 4 | Seed bootstraps, difficulty warms up to ~5 BPS, seed reopens with its tip | `03`, `04` |
| 5 | Three node processes connect and agree on sink and DAA score | `05_three_nodes_connected` |
| 6 | Native mining on the 3-node network at 3.5–7.0 DAA/s over 120 s | `06_native_mining_near_5_bps` |
| 7 | Signed A→B spend submitted via a non-mining node | `07_signed_spend_submitted` |
| 8 | Spend settles on all three nodes with 10 DAA confirmations | `08_settled_on_all_nodes` |
| 9 | Balances, UTXOs and tips agree on all nodes | `09_balances_and_tips_agree` |
| 9b | Desktop wallet CLI (JSON wRPC) receives from and pays the package wallet; balances agree | `09b_desktop_wallet_interop` (with `--desktop-wallet-cli`) |
| 10 | Wallet refuses insufficient, immature, invalid, wrong-prefix, bad amount, no RPC | `10_wallet_error_handling` |
| 10b | The refused immature coinbase becomes spendable after 500 DAA and settles | `10b_coinbase_spendable_after_maturity` |
| 11 | Clean stop and hard kill; nodes resync; funds intact | `11_restart_and_resync` |
| 12 | Same run under packet loss and delay | CI job `acceptance-impaired` (Linux netem) |

## Owner checklist on a physical Windows computer

Hosted CI runs on Windows Server virtual machines, so none of this is qualified on a physical
Windows desktop until the owner runs it. Record the result of each line.

| # | Do | Pass when |
| --- | --- | --- |
| W1 | Unzip the owner package; check `kascade-private-simnet-owner-package-windows-x64.zip.sha256`, then `SHA256SUMS` and `desktop-wallet\SHA256SUMS` (`certutil -hashfile FILE SHA256`) | every digest matches |
| W2 | `1-make-test-keys.cmd` | two `kcadesim:` addresses print; keys are in `owner-data\keys` |
| W3 | `2-start-network.cmd` (leave the window open) | a status line every 30 s shows seed, node-b and node-c on the same DAA score |
| W4 | `balances.cmd` after a few minutes | key A shows mined coins, some mature |
| W5 | `send-test-payment.cmd` | a txid prints and it settles with 10 confirmations; key B shows 10 KCADE |
| W6 | `open-desktop-wallet.cmd` | the wallet opens on Simnet, shows the seed node on 127.0.0.1:18850 and coinbase maturity 500 |
| W7 | In the wallet: create a disposable address, send to it from `owner.py send --to ADDRESS` in a terminal | the wallet shows the incoming coins after settlement |
| W8 | In the wallet: send part of it back to key B's address; press Send twice quickly | one payment goes out; the second is refused or uses other coins; "Pending outgoing" shows until settled |
| W9 | Press Ctrl+C in the network window; run `2-start-network.cmd` again | all four processes report "stopped"; the restart resumes at the same DAA score; balances unchanged |
| W10 | Optional: `qualify-5bps-two-hours.cmd` (network stopped first) | `qualification-evidence\sustained-summary.json` shows `"passed": true` |
