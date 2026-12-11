# KASCADE experimental Simnet genesis: results (2026-12-11)

Branch `duet/kcade-experimental-genesis-20261211`. Feature `kaspad/kascade-experimental-genesis`
(off by default; implies `kascade-network-identity`). Isolated private test networks only:
no activation, no migration, historical `zkas-simnet` genesis and its evidence unchanged.

## What the feature does
- Simnet genesis becomes `KCADE_SIMNET_EXPERIMENTAL_GENESIS`
  (hash `fe32186657bf3947de86e8f65e87f256122f86f01cd4870c354c3c824f8e4dfc`,
  difficulty 16,384 = bits `0x1f01ffff`, timestamp 2026-12-11T00:00:00Z).
  Reproduce: `cargo run -p kaspa-consensus-core --example kcade_experimental_genesis` (prints `CHECK ok`).
- P2P handshake tag and datadir marker become `kcade-simnet/genesis-fe32186657bf3947`.
- Pinned profile: `docs/network-profiles/kcade-simnet-experimental-2026-12-11.json`.
- Desktop wallet: branch `duet/wallet-kcade-genesis-pin-20261211` accepts this genesis as a
  second pin beside the historical one.

## Why 16,384
One `zkas-miner` thread on the 4 vCPU cloud host settles at difficulty ~24.6k-30k at 5 BPS.
The DAA model (`scripts/identity/daa_warmup_sim.py`) shows a start that is too hard costs far
more than one too easy (r = equilibrium/genesis: r 0.5 -> 47 min, r 1-2 -> 0-8 min, r 4+ -> ~30 min),
so the genesis sits below the single-thread reference: a slower single-thread machine starts
near equilibrium, faster rigs start too easy (bounded by the old behaviour, never worse).

## Live results (cloud host, 4 vCPU, one host, loopback)
| Check | Result |
|---|---|
| Acceptance harness (`mvp_acceptance.py`) on the experimental build | all steps passed, 872 s total |
| Step 03 warm-up, 1 miner thread | 601 s (baseline zkas genesis, same harness and host type: 1,982 s) |
| Step 06, three nodes | 5.216 BPS at difficulty ~30.2k |
| Old-genesis `kcade-simnet` peer | refused at handshake (`Network mismatch`) |
| `zkas-simnet` peer | refused at handshake |
| Old `kcade-simnet` datadir opened by experimental build, and the reverse | refused (marker mismatch) |
| Experimental database copied into an empty appdir without marker | refused |
| Hashrate x3 (1 -> 3 threads) | 15.9 BPS, back in 5-6 BPS band after ~21-23 min (difficulty 28k -> 88k) |
| Hashrate /3 (3 -> 1 thread) | drops to ~1.9 BPS, recovering slowly (2.2 BPS at 7 min); run cut short by a host restart |

The step responses come from the unchanged KIP-0004 DAA (44 min window); the genesis only
changes the start.

## Latency-bound warm-up (package lane's netem failure)
Under `netem delay 25ms 10ms loss 2%` on loopback the historical genesis stayed near 8 BPS at
minimum difficulty for 90 min. Cause: at difficulty 1 the miner is bound by template round
trips (~8 BPS), not hashing, so each 44 min window can only raise difficulty ~1.6x and the
average-of-targets window stays dominated by easy blocks; reaching ~25k takes hours.
Model with a 125 ms per-block round trip (`LAT_MS`), 4 h:
| Miner capability | Genesis difficulty 1 | Genesis 16,384 |
|---|---|---|
| 0.5x reference | never settles (7.8 BPS) | settles in ~21 min |
| 1x | never settles (7.8 BPS) | ~10-12 min |
| 3x | never settles (7.8 BPS) | ~7-8 min |
Not yet confirmed live: this host has no netem module. Next step is one impaired CI run of
the experimental package (small, Linux only).

## Owner decisions open
- Shorter Simnet DAA window (existing params overrides, not a default change): model worst case
  ~17 min (330 samples) or ~9 min (165) instead of ~34 min, faster hashrate-drop recovery.
- Any RPC client must be built with `kascade-network-identity` to parse `kcade-simnet`
  (the test wallet failed until rebuilt). JSON wRPC clients reading `network: simnet` are unaffected.
