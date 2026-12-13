# Private Simnet MVP — acceptance results, 2026-12-11

TEST ONLY. Isolated loopback Simnet, inherited economics (not KASCADE-approved), disposable keys.

## Calibrated genesis `kcade-simnet-v1` (local run 4, all 13 steps passed)

Same build and package as run 3 (`28efa4c`, sha256 `c32260b9…bb67`), fresh data directories.

* Warm-up **721 s**. Per 60 s: 8.95, 8.73, 9.83, 8.77, 8.15 DAA/s at 16,384, then 6.73, 4.90, 4.60,
  4.53, 5.28, 5.32 DAA/s at ~26,000–28,000 (gate: three in-band windows, difficulty not falling).
* 06 rate on the three-node network: **5.30 blocks/s** over 120 s (636 blocks, DAA delta = block
  delta), difficulty 25,935.
* 07 spend, 08 settlement, 09 agreement, 10 errors, 10b maturity transition and 11 clean stop plus
  SIGKILL with resync all passed. Total 1,113.8 s (run 2 on the inherited genesis: 2,281 s).
* Not in this run: 09b desktop wallet interop (needed the updated wallet CLI) and the soak.
* Evidence: project files `results/private-simnet-mvp-20261211/run4-kcade-simnet-v1/`.

## Calibrated genesis `kcade-simnet-v1` (local run 3, partial)

Build `28efa4c` with `kaspa-addresses/kascade-address-identity`, `kaspa-consensus-core/kascade-simnet-genesis`,
`kaspad/kascade-network-identity`. Package sha256 `c32260b9…bb67`. Node reports genesis
`03d59853a822dfc64309e0a46a569936a972dc366ff38c57d3f5aa97515b9091`; every datadir is `kcade-simnet` only.

* Warm-up **601 s** (inherited genesis: 1,982 s). Per 60 s: 9.97, 8.97, 9.55, 9.20, 10.30 DAA/s at the
  genesis difficulty 16,384 (difficulty is held for the first 150 samples × 20 = 3,000 DAA), then
  5.93, 4.62, 5.78, 6.15, 5.87 DAA/s at ~29,500.
* 06 rate on the three-node network: **5.325 blocks/s** over 120 s (639 blocks), difficulty 29,171.
* Steps 01–10 passed; the container was suspended during step 10b, so 10b, 09b and 11 did not run
  in this run. The desktop wallet CLI still pins the inherited genesis and must allow `03d59853…`
  before 09b can pass on this genesis.
* Single 4-vCPU cloud host, one miner thread; cross-hashrate cold start and surges are measured by
  the CI `genesis-calibration` matrix (1→3→1, 3→1→3 and 2 threads).

## Why 5.58 / 5.33 rather than exactly 5.00 blocks/s

The sampled DAA sets the target from the *average target* over a 661-sample window (13,220 DAA at
5 BPS, about 44 minutes) times the measured/expected timespan. While difficulty is still rising, the
window contains easier blocks than the current ones, so the rate stays above 5 until the window has
rolled over completely. Both measurements were taken 2–4 minutes after warm-up, with difficulty still
rising (23,892 → 24,581 in run 2). A 120 s window also has Poisson noise of about ±4% (√670 / 670).
The longer run below is what checks steady state.

## Local run 2 (all steps passed)

* Package: `kascade-private-simnet-mvp-linux-x64.tar.gz`, built from `2bb59fc` (`a3d63e5` changes only crate types, rustfmt and the warm-up timeout), release, `--features kaspa-addresses/kascade-address-identity`, sha256 `a5689c2eb226c4bcca51009218d696a27e6d5f4ea4aafd90f8c9b1bfc9e3a162`.
* Host: Claude cloud container, 4 vCPU, 15 GB RAM, Linux x86_64, single host, loopback. Miner: bundled `zkas-miner`, 1 thread.
* Desktop wallet: headless CLI from wallet draft PR #37 (`kcadesim-wallet-linux-x64`, sha256 `a4e25766…3606`).
* Total 2,281 s. Results:

| Step | Result |
| --- | --- |
| 01 profile | simnet, 200 ms target, PoW on, DNS seeding off, genesis `f2957153…` |
| 02 keys | three `kcadesim:` disposable keys |
| 03 warm-up | 1,982 s. Rate per 60 s: 284 → 27 → 10.6 → ~7 (stalls for ~15 min while the 13,220-DAA window still holds ramp blocks) → 5.9, 6.2 DAA/s. Difficulty 1 → 23,892 |
| 04 reopen | seed reopens with its warm-up tip |
| 05 network | star: node-b and node-c connected to the seed; sink and DAA agree |
| 06 rate | **5.583 blocks/s** over 120 s on the three-node network (670 blocks, DAA delta = block delta), difficulty 24,581 |
| 07 spend | A→B 100 KCADE signed, locally verified, submitted via node-c (not the miner's node) |
| 08 settlement | 10+ DAA confirmations on all three nodes (within 2.2 s of submission on the seed) |
| 09 agreement | identical sink and DAA 38,831 on all nodes; B = 100 KCADE everywhere |
| 09b desktop wallet | package wallet → desktop key 50 KCADE (gRPC); desktop CLI → B 20 KCADE (JSON wRPC); B = 121 KCADE in both wallets on all 3 nodes |
| 10 errors | insufficient funds (4), invalid address (2), inherited `zkassim:` (2), no RPC (3), sub-kazmi amount (2), immature coinbase (4); no balance change |
| 10b maturity | the coinbase refused as immature at DAA 38,833 was spent at virtual DAA 39,335 (≥ 500) and settled |
| 11 restart | node-c clean stop, node-b SIGKILL (rc −9) during mining; both restart, all nodes agree at DAA 39,958; B unchanged |

Evidence: `steps.jsonl` per step with full JSON (project files `results/private-simnet-mvp-20261211/`; also uploaded by CI).

## CI run 48687662019 at `a3d63e5` (GitHub-hosted)

* **windows (windows-latest, MSVC release build): all 13 steps passed** in 2,289 s, including 06 rate,
  signed spend and settlement, errors, maturity transition, Ctrl+Break stop and `taskkill /F` hard kill
  with resync. This is a Windows Server VM, not a physical Windows 10/11 desktop. The desktop wallet
  interop step (09b) was not run in CI.
* **linux: failed at 06** (7.158 DAA/s over 120 s). The warm-up gate passed on two transient in-band
  windows (6.05, 5.98 DAA/s) while difficulty was already falling (34,058 → 32,941) because the DAA
  window still averaged ramp blocks; the rate then rebounded. Fixed in the next commit: three
  consecutive in-band windows with difficulty not falling by more than 1.5%.
* linux-impaired: skipped (depends on linux).
* Tests workflow: 7/8; Lints failed on `clippy::cloned_ref_to_slice_refs` in the test wallet's unit test
  (fixed in the next commit). Test Suite passed.

## Local run 1 (before the warm-up gate)

All 11 steps passed, but mining ran at ~284 blocks/s at difficulty 1. That run proves the functional path,
not the 5 BPS rate. It led to the warm-up gate.

## Findings

1. **Cold-start warm-up is long.** A fresh chain from the inherited Simnet genesis starts at minimum
   difficulty. The sampled DAA (661 samples × 20 DAA) averages targets over the window, so the rate stays
   near 7 blocks/s for ~15 minutes after difficulty catches up, and reaches ~5–6 after ~33 minutes.
   Operators should keep the warmed seed's data directory. Addressed by the owner-authorized
   `kcade-simnet-v1` genesis (difficulty 2^14): warm-up 601–721 s instead of 1,982 s.
2. **Followers cannot accept inbound peers.** `lab.py --peer` maps to `--connect`, which sets the inbound
   limit to 0. The lab is therefore a star around the seed. A mesh needs `--addpeer` support (not changed).
3. **`zkas-miner` sometimes ignores SIGINT.** The driver kills it outright.
4. **Windows MSVC link failure (fixed in `a3d63e5`).** `kaspad` and `kaspa-wrpc-server` declared an unused
   `cdylib` crate type; linking the DLL pulled `risc0-zkvm-platform`'s guest-only `sys_alloc_aligned` and
   failed with LNK2019. Both are now `lib` only.

## Not yet qualified

* Windows execution and Linux netem impairment: CI workflow `phase6-private-simnet-mvp.yaml` (pending).
* Physical Windows 10/11 desktop and physical multi-host runs.
* `kcade-simnet` network identity is integrated (#181) and verified in runs 3–4 (datadirs are `kcade-simnet` only).
* Approved KASCADE economics (29B cap, 90/10 → 90/8/2) are not active.
