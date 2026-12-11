# Private Simnet MVP — acceptance results, 2026-12-11

TEST ONLY. Isolated loopback Simnet, inherited economics (not KASCADE-approved), disposable keys.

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
   Operators should keep the warmed seed's data directory. A KASCADE-specific genesis with a realistic
   starting difficulty would remove this; that is a genesis decision for the owner, not made here.
2. **Followers cannot accept inbound peers.** `lab.py --peer` maps to `--connect`, which sets the inbound
   limit to 0. The lab is therefore a star around the seed. A mesh needs `--addpeer` support (not changed).
3. **`zkas-miner` sometimes ignores SIGINT.** The driver kills it outright.
4. **Windows MSVC link failure (fixed in `a3d63e5`).** `kaspad` and `kaspa-wrpc-server` declared an unused
   `cdylib` crate type; linking the DLL pulled `risc0-zkvm-platform`'s guest-only `sys_alloc_aligned` and
   failed with LNK2019. Both are now `lib` only.

## Not yet qualified

* Windows execution and Linux netem impairment: CI workflow `phase6-private-simnet-mvp.yaml` (pending).
* Physical Windows 10/11 desktop and physical multi-host runs.
* `kcade-<net>` network id (separate identity workstream); this package still uses `zkas-simnet`.
* Approved KASCADE economics (29B cap, 90/10 → 90/8/2) are not active.
