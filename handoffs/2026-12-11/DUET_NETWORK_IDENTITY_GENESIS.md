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
- [ ] Feature `kascade-experimental-genesis` (off by default): distinct simnet genesis,
      calibrated bits, reproducible generator, hash test.
- [ ] Genesis bound into the datadir identity marker and the P2P handshake tag.
- [ ] Shared pinned network profile + wallet genesis pin (separate Duet wallet branch).
- [ ] Live multi-node isolation and warm-up tests.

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
