# Duet: KASCADE network identity and experimental genesis (handoff)

Branch: `duet/kcade-experimental-genesis-20261211`
Base: `claude/kcade-netid-into-184` @ 8dc1131 (#184 35fbd41 + #181 6fff0ee trial merge)
Owner of this lane: the Duet network-identity/genesis task. Other agents: please do not
create a second experimental KASCADE genesis; coordinate here so core, miner, wallet and
the acceptance harness share one pinned profile.

## Status
- [x] Recovered #181 (address identity) and the kcade-<net> network identity on top of #184.
- [x] Deterministic DAA warm-up model: `scripts/identity/daa_warmup_sim.py`
      (reproduces the ~33 min warm-up from difficulty 1 at 5 BPS).
- [x] Feature `kascade-experimental-genesis` (off by default): genesis fe321866..., difficulty
      16,384, generator `kcade_experimental_genesis`, hash test (1bf4438).
- [x] Genesis bound into the datadir marker and the P2P handshake tag (`kcade-simnet/genesis-fe32186657bf3947`).
- [x] Pinned profile `docs/network-profiles/kcade-simnet-experimental-2026-12-11.json`; wallet
      branch `duet/wallet-kcade-genesis-pin-20261211` @ 46412c7 accepts both pins (6/6).
- [x] Live: acceptance harness all steps passed, warm-up 601 s vs 1,982 s; isolation refusals;
      hashrate step up/down. See docs/development/KCADE_EXPERIMENTAL_GENESIS_RESULTS_2026-12-11.md.
- [ ] One impaired (netem) Linux CI run of the experimental package to confirm the latency-bound fix.

## Using the profile (other lanes)
Build: `cargo build --release -p kaspad -p kaspa-miner --bin kaspad --bin zkas-miner --features
kaspad/kascade-experimental-genesis,kaspa-addresses/kascade-address-identity`; test wallet:
`-p rothschild --bin kcade-simnet-testwallet --features kaspa-addresses/kascade-address-identity,kaspa-consensus-core/kascade-experimental-genesis`.
Use the 5 BPS override from `phase6_native_five_bps_profile` and a fresh appdir.
- Workflows: all upload/download-artifact steps removed on this branch (same policy as 27fbe5c); impaired job builds its own package.
Note: the acceptance harness left one `zkas-miner` running after cleanup (port base 19400).

## Constraints kept
Off by default; no public activation; no automatic database migration; existing
`zkas-simnet` genesis, profiles and qualification evidence untouched; no merges.

## DAA model findings (sampled DAA, 5 BPS, window 661 samples, min 150)
Settle time to a stable 4-6 BPS band vs ratio r = miner equilibrium difficulty / genesis difficulty
(median of 3 seeds): r=0.5 47 min, 0.8 11, 1.0 0, 1.25 8, 2 5, 4 31, 8 28, 64 39, 27000 34.
A calibrated genesis removes the warm-up only near the calibration point; too hard is worse
than too easy. The structural cause is the ~44 min averaging window. Shorter windows
(existing params overrides, not a default change) cut the worst case to ~17 min (330) or
~9 min (165) - an owner decision, not implemented here.
