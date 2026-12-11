# Mining and the test wallet

> TEST ONLY. Coins are worthless test units. Wallet keys are plain-text files in `data\keys`.

## The three-node network

`kascade.cmd start` runs, all on 127.0.0.1:

| Node | gRPC (test wallet, miner) | P2P | JSON wRPC (desktop wallet) | Connects to |
| --- | --- | --- | --- | --- |
| `seed` | 19110 | 19111 | 19112 | nobody (the others connect to it) |
| `node-b` | 19210 | 19211 | 19212 | seed |
| `node-c` | 19310 | 19311 | 19312 | seed |

The miner (`zkas-miner.exe`, 1 CPU thread by default, `-Threads N` to change) mines against the seed
and pays wallet A. Every node keeps a UTXO index so balances can be queried from any of them.
Chain data lives in `data\seed`, `data\node-b`, `data\node-c`.

## First run: difficulty warm-up

This build uses the experimental calibrated genesis `kcade-simnet-v1`, which starts at difficulty
16,384 instead of the inherited minimum of 1. A single CPU thread first produces roughly 9-10 blocks
per second; the difficulty adjustment then raises difficulty until the rate settles near the 5 blocks
per second target. A much faster or slower PC starts further from 5 and takes longer.
`kascade.cmd warmup` runs the seed and miner alone and samples the rate every 60 seconds. It
finishes after three consecutive 60-second windows between 4.0 and 6.5 blocks (DAA score) per
second with difficulty no longer falling. Measured on a 4-core cloud VM with one miner thread: about
10 minutes (the inherited genesis needed about 33). It gives up after 120 minutes (`-MaxWarmupMinutes`).

You only do this once: the warmed-up chain is kept in `data\seed`. `kascade.cmd start` refuses to
run before warm-up unless you pass `-Force` (then blocks arrive far faster than 5 per second).

The block rate always follows total hash rate. Running more miner threads, or a faster PC, raises
the rate until difficulty adapts again over the following minutes. After the network has been
stopped for hours, the first minutes after a restart can also run fast or slow while difficulty
re-adapts; the seed is allowed to mine on its old tip so the network can restart on its own.

## Balances

```bat
kascade.cmd balance -Wallet a            :: on the seed
kascade.cmd balance -Wallet b -Node c    :: same question asked of node-c
kascade.cmd balance -Wallet kcadesim:qq...   :: any kcadesim: address
```

Output fields: `mature` (spendable), `immature` (coinbase not yet spendable), `total`, all in KCADE
test units, plus the same values in kazmi (1 KCADE = 100,000,000 kazmi).

Coinbase (mining) rewards become spendable after **500 DAA score, about 100 seconds** at 5 BPS.
The block reward and its split come from the inherited Simnet rules, not the approved KASCADE
monetary policy (see KNOWN-LIMITATIONS.md).

## Sending

```bat
kascade.cmd send -Amount 100 -From a -To b
kascade.cmd send -Amount 2.5 -From b -To kcadesim:qq... -Node b
```

`send` selects mature coins of the sending wallet, computes the fee from the transaction's mass
(shown as `fee` in the output), signs with Schnorr, verifies the signature locally, submits to the
chosen node (`-Node seed|b|c`, default seed), then waits until the payment has 10 confirmations on
every running node. Amounts are decimal KCADE with up to 8 decimals.

Refusals, with nothing sent:

| Message | Meaning |
| --- | --- |
| `only kcadesim: addresses belong to this network` | Wrong network: `kaspa:`, `zkas:`, `zkassim:`, `kcade:` and `kcadetest:` addresses are refused |
| `not enough mature funds` | Includes the mature and immature amounts; wait ~100 s after mining for maturity |
| `invalid input` | Malformed amount (negative, more than 8 decimals, not a number) or bad key file |
| `node rejected the transaction` | e.g. spending coins already spent by a pending transaction |
| `node RPC unavailable` | That node is not running; see RPC-TROUBLESHOOTING.md |

## Desktop wallet

The KASCADE desktop wallet is developed in the private wallet repository and is **not inside this
zip**. Its Simnet build talks JSON wRPC; point it at `ws://127.0.0.1:19112` (seed), `19212`
(node-b) or `19312` (node-c). It must use `kcadesim:` addresses, coinbase maturity 500 and accept the `kcade-simnet-v1`
genesis (`03d59853...`); wallet builds that pin the inherited genesis will refuse this network.

## Engineering acceptance (optional, needs Python 3.9+)

`py mvp_acceptance.py . .\evidence` runs the 13-step engineering acceptance on its own ports and
data folders (it does not touch `data\`). It takes as long as a warm-up plus ~10 minutes.
`kascade.cmd selftest` runs a shorter script-level check of this package with no Python.
