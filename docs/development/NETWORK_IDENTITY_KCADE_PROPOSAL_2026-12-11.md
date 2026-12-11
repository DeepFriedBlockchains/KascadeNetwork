# KASCADE-native network identity `kcade-<net>`: audit, isolated evidence and final proposal

Date: 2026-12-11.

**Authority.** On 2026-12-10 the owner gave provisional naming approval to implement and test `kcade-<net>` in a completely isolated, freshly initialised experimental profile. That is **not** final shared-network identity approval.

**Status.** Implemented behind the non-default feature `kaspad/kascade-network-identity`, which enables `kaspa-consensus-core/kascade-network-identity`. Default builds keep `zkas-<net>`. Nothing is active on any shared network, and no existing data was migrated.

## 1. What the network identity is (audit, core at 428286c + #181)

| Surface | Finding |
|---|---|
| P2P handshake | The version message carries `network = Params::network_name() = NetworkId::to_prefixed()`. `protocol/flows/src/flow_context.rs` compares it **byte for byte** and rejects any mismatch with `ProtocolError::WrongNetwork` ("Network mismatch - local: …, remote: …"). There is **no separate network magic** in the gRPC-based P2P protocol, so this string is the only P2P network separator. |
| Data directories | `<appdir>/<to_prefixed()>/datadir` (consensus, meta, utxoindex), plus `logs`, `consensus-diag`, `wallet-api` and `wallets` under the same folder. A different identity therefore means a different folder. |
| gRPC | Server info and current network carry `network_name = to_prefixed()`. Clients parse it with `from_prefixed`. |
| wRPC JSON | `getServerInfo.networkId` is the un-prefixed id (`simnet`), so it is **not** identity-bearing. |
| Genesis | The genesis payload ASCII (`zkas-simnet`, …) is consensus-hashed, and is **unchanged**. A `kcade-simnet` profile therefore has the **same genesis hash** as `zkas-simnet`. Isolation rests on the handshake name and on separate datadirs, not on genesis. |
| Params / ports / seeds | Ports are unchanged. `dns_seeders` are placeholders (`seed.kascade.example`), and every test uses `--nodnsseed`. The address manager persists inside the datadir, so it is per identity. |
| Merge mining | It uses the upstream Kaspa network and `kaspa:` addresses, which this change does not touch. |
| Address prefix | Address prefixes are a **separate** feature, `kaspa-addresses/kascade-address-identity` (#181 part 1). In live run A a `zkas-simnet` node pays to a `kcadesim:` address, which shows the two are independent. |

## 2. What the feature changes
1. `to_prefixed()` gives `kcade-mainnet`, `kcade-testnet-10`, `kcade-simnet` and `kcade-devnet` through the constant `NETWORK_ID_FAMILY`.
2. `from_prefixed()` is strict. It accepts `kcade-` only. Inherited `zkas-`, `firecash-` and `kaspa-` names return `NetworkIdError::ForeignIdentity`.
3. A fail-closed datadir guard, `kaspad::daemon::enforce_network_identity`:
   * A fresh `kcade-<net>` profile writes `<appdir>/kcade-<net>/NETWORK_IDENTITY`.
   * A **non-empty** datadir with no marker, or with a marker naming another network, makes the node **refuse to start** (exit 1). This catches inherited chain data copied or renamed into the folder.
   * An inherited `zkas-<net>` folder beside it is logged as "NOT used or migrated" and left untouched.
   * Nothing is ever deleted or converted.
   * Default (`zkas`) builds skip the guard, so their behaviour is unchanged.

## 3. Evidence
* Unit tests:
  * `kaspa-consensus-core` lib: 86/86 in both modes. The new network-id tests check round-trips, foreign-identity refusal, and that the default refuses `kcade-`.
  * `kaspad` guard tests: 3/3 with the feature (fresh plus restart, copied DB refused, wrong-network marker refused).
* Live, isolated: `scripts/identity/kcade_network_identity_check.mjs`. It uses fresh temporary appdirs, `--nodnsseed`, and 127.0.0.1 only. Both runs on 2026-12-11 passed **11/11**:
  * Run A: ZKAS peer = #181 build at `462ffd8`, address feature only. Results: `evidence/kcade-network-identity-2026-12-11-vs-feature-zkas.json`.
  * Run B: ZKAS peer = default build at `9584e1c`. Results: `evidence/kcade-network-identity-2026-12-11-vs-default-zkas.json`.
* What the live runs show:
  * Three `kcade-simnet` nodes connect and converge on the same sink and DAA score after 20 mined blocks.
  * A ZKAS node dialling KASCADE gets 0 peers, and so does KASCADE dialling ZKAS. The logs show `handshake failed for inbound peer …: Network mismatch - local: kcade-simnet, remote: zkas-simnet`.
  * ZKAS blocks never reach KASCADE nodes, and the sinks differ.
  * A restarted KASCADE node reopens its own datadir and resyncs from 20 to 25 blocks.
  * A copied ZKAS datadir is refused at startup, with no marker written.
  * An inherited folder beside the profile is ignored.
* Not tested:
  * Real impaired multi-host networks (this container has no netem).
  * The 5-BPS profile under the new name. The name is orthogonal to consensus, but this is not measured.
  * Pruning-era IBD between kcade nodes.
  * Windows or macOS datadir paths.
* Local lint note: clippy in this container (rustc 1.97) reports pre-existing errors in `kaspa-txscript` and the `zkas-db-usage` bin, which are not in this diff. The files in this diff are clean.

## 4. Residual risks
* **Same genesis.** A modified node that lies about its network name could peer across identities, and the chains are compatible. The handshake name prevents accidents, not adversaries. Real separation of a shared network needs a distinct genesis (or a chain-id commitment), and that is a consensus/genesis decision for the owner.
* The marker only guards copies **into** a kcade profile.
* wRPC `networkId` does not distinguish identities. Wallets should pin genesis (the desktop wallet already does) and, where it matters, check a full identity string.

## 5. Final proposal (for owner decision; not adopted)
1. Adopt `kcade-<net>` as the network identity of **new** KASCADE networks, together with the `kcade*` address prefixes. Make both the default **only** in a release that starts from fresh datadirs, with no in-place migration of `zkas-<net>` data.
2. Keep the inherited `zkas-<net>` build unchanged for existing Simnet data until it is retired. Never cross-connect the two.
3. Before any shared testnet:
   * Decide between (a) a new KASCADE genesis, or (b) the same genesis with handshake-only separation. **Recommendation: (a)** for any network that holds value or long-lived state, because of §4.
   * Decide whether gRPC/wRPC should expose the full identity string.
4. Keep `kaspa:` and the upstream Kaspa network untouched for merge mining.

## 6. Reproduce
```
apt-get install -y protobuf-compiler
cargo build --release -p kaspad --features kascade-network-identity,kaspa-addresses/kascade-address-identity   # kcade
cargo build --release -p kaspad                                                                           # zkas (default)
node scripts/identity/kcade_network_identity_check.mjs <kcade-kaspad> <zkas-kaspad> /tmp/out              # Node >= 22
cargo test -p kaspa-consensus-core --lib [--features kascade-network-identity]
cargo test -p kaspad --lib --features kascade-network-identity network_identity
```

## 7. Integration into the private Simnet MVP (#184), 2026-12-11
Owner decision, 2026-12-11: adopt `kcade-<net>` for newly initialised networks, isolated only, with no automatic migration. Final public activation is still separately gated.

**Integration branch:** `claude/kcade-netid-into-184`. It is #184 head `35fbd41` with #181 (`6fff0ee`) merged in, and the merge had no conflicts. #184 already contained the address-prefix commits.
* The MVP workflow `FEATURES` and the package provenance now use `kaspa-addresses/kascade-address-identity,kaspa-consensus-core/kascade-network-identity`.
* Spell the feature through `kaspa-consensus-core`, not `kaspad/`, because `cargo test -p rothschild` cannot resolve `kaspad/…`.

**Results on the combined build:**
* `kaspad`, `zkas-miner` and `kcade-simnet-testwallet` build with `--locked --release`.
* The test wallet's unit tests pass 3/3.
* `kcade_network_identity_check.mjs` passes 11/11 against the default `9584e1c` ZKAS build. Results: `evidence/kcade-network-identity-2026-12-11-mvp184-integration.json`.

**RPC identity:**
* gRPC `network_name` reports `kcade-simnet`.
* wRPC `getServerInfo.networkId` stays `simnet`, so it does not distinguish the two identities. The test wallet only checks the network *type*, which is still correct, but it cannot tell a ZKAS node from a KASCADE node over wRPC. Genesis pinning or a full identity field is needed for that (open item).

**Not run here:** the full 13-step `mvp_acceptance.py`, which takes about 45 minutes because of the difficulty warm-up. The MVP thread should run it on this branch.

**Unique genesis** is a separate owner decision (dedicated Simnet genesis). Until it lands, P2P separation relies on the handshake name only (§4).
