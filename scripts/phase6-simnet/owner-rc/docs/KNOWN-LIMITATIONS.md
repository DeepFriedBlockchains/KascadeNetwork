# Known limitations of this developer test package

> TEST ONLY. This is a private developer Simnet, not a KASCADE testnet or release.

**Not KASCADE monetary policy.** The node runs the inherited Simnet coinbase rules (perpetual
tail and developer fee inherited from the code lineage). The approved KASCADE policy (29B KCADE cap
= 21B main + 8B tail, 90/10 then 90/8/2 miner/KRN/developer split, KRN lottery) is **not active**.
Balances and rewards here say nothing about KASCADE economics.

**Not the KASCADE network identity.** Network id is the inherited `simnet` with the inherited
Simnet genesis (`f2957153...`). The `kcade-<net>` identity and a dedicated KASCADE Simnet genesis
are under separate isolated qualification and are not in this package. Only the address prefix
`kcadesim:` is KASCADE-native. Keep this network on 127.0.0.1.

**Experimental rules not included.** H-2 issuance commitments, finite emission, M-7 reward slots,
KRN, and Phase 7 post-quantum authorization are not enabled.

**Slow first start.** Difficulty starts at the genesis minimum, so the first `warmup` takes roughly
30-60 minutes depending on CPU. A calibrated-difficulty Simnet genesis is being qualified separately.

**Measured block rate is near, not exactly, 5 BPS.** The target is 200 ms per block. Measured windows
on the engineering acceptance runs were about 4.0-6.5 blocks per second (one local run averaged 5.58)
because difficulty keeps tracking a single CPU miner's noisy hash rate. Earlier, longer runs on a
different build reported ~4.97 BPS; this package has not had a multi-hour rate measurement yet.

**Test wallet only.** `kcade-simnet-testwallet.exe` is a command-line, disposable-key tool: keys
are unencrypted JSON files, there is no seed phrase or backup, it does not track its own unconfirmed
spends (send again only after the previous payment confirms), and it refuses every network except
this Simnet. The graphical desktop wallet is not in this zip.

**Single-machine lab.** All three nodes and the miner share one PC, so this demonstrates
consensus, relay, settlement and restart behaviour, not real network latency or capacity. Followers
connect only to the seed (a star). A multi-host setup on a private LAN is described in
`README-MVP.md` but has not been qualified with these scripts.

**Qualification evidence.** The node/miner/test wallet were qualified by the 13-step engineering
acceptance on GitHub's `windows-latest` runner (Windows Server), Linux and Linux with packet
loss/delay. These scripts were exercised end to end on Linux with PowerShell 7 and by the
`selftest` CI job; they have not yet been run on a physical Windows 10/11 desktop. Your first run
is that qualification: please keep `data\logs` and `data\selftest.json` if you run `selftest`.

**Unsigned binaries.** No code signing; expect SmartScreen prompts. Verify SHA-256 first.

**No updates or migration.** A later package may use a different genesis or network id; its data is
not compatible. Use `reset -Yes` or a new folder for each package.
