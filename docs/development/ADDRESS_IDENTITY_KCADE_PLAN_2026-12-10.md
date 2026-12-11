# KASCADE-native address identity: compatibility audit and migration plan

Date: 2026-12-10. Owner decision: N-4 in `docs/OWNER_DECISIONS.md` (approved for
**isolated implementation and testing only**).

| Network | Inherited HRP (today) | KASCADE-native HRP (approved design) |
|---|---|---|
| Mainnet | `zkas` (legacy alias `firecash`) | `kcade` |
| Testnet | `zkastest` (`firecashtest`) | `kcadetest` |
| Simnet | `zkassim` (`firecashsim`) | `kcadesim` |
| Devnet | `zkasdev` (`firecashdev`) | `kcadedev` |
| Upstream Kaspa (merged-mining parent payouts) | `kaspa` | `kaspa` (unchanged) |

**Status:** implemented behind the opt-in Cargo feature
`kaspa-addresses/kascade-address-identity`. The feature is **off by default**, so
default builds, CI and every existing Simnet datadir behave exactly as before.
Nothing here activates the new identity on any shared network. A separate
final network-identity approval is required before that.

## 1. What the prefix is, and is not

* The HRP is **presentation only**. Consensus, the UTXO set, scripts and RPC
  storage hold raw `(version, payload)` and script bytes. The HRP is used only when an
  address is rendered as, or parsed from, a string. The same key gives the same
  `scriptPublicKey` under `zkassim:` and `kcadesim:`.
* `Prefix` is borsh-encoded by **discriminant** (`Mainnet=0, Testnet=1,
  Simnet=2, Devnet=3, KaspaMainnet=4`). Those discriminants are unchanged, so
  borsh-stored addresses keep naming the same network under either build. A test
  pins this: `borsh_discriminants_unchanged`.
* The CashAddr checksum covers the HRP. So a `zkassim:` string and a
  `kcadesim:` string for the same key have **different checksums**. Swapping only
  the HRP fails with `BadChecksum`. Nothing can be turned into the other identity
  by editing text.

## 2. Behaviour with the feature enabled

* `Prefix::as_str` and serde names emit `kcade`, `kcadetest`, `kcadesim` and `kcadedev`. `kaspa` is
  unchanged.
* Parsing (`TryFrom<&str>`, serde) accepts only `kcade*` and `kaspa`. Every
  inherited HRP (`zkas*` and `firecash*`) is **refused** with the distinct error
  `AddressError::LegacyPrefix(hrp)`. It is not aliased, so a ZKAS address is
  never silently accepted as a KASCADE address. Serde no longer carries the
  `firecash*` aliases in this mode.
* `kaspa_addresses::convert_inherited_address(&str)` is the **only** conversion
  path:
  * It is explicit and opt-in.
  * It verifies the inherited checksum over the HRP literally present in the string.
  * It re-labels the payload under the matching `kcade*` HRP.
  * It refuses native `kcade*` strings and `kaspa:` strings, so it can't be used as a lenient parser.
  * A corrupted legacy string is rejected, never repaired.
* Every consumer that parses addresses through `kaspa-addresses` inherits this
  behaviour with no code change:
  * kaspad RPC (`getBlockTemplate.payAddress`, `getBalanceByAddress`, `getUtxosByAddresses`, …)
  * `zkas-miner --mining-address`
  * kaspad `--prealloc-address`
  * bridge and gateway
  * wallet core

The live check in §5 shows the node accepting a `kcadesim` payout and refusing a `zkassim` one.

## 3. Audit (core at 428286c)

| Area | Finding | Action |
|---|---|---|
| Address codec (`crypto/addresses`) | Only place HRPs are defined. Legacy `firecash*` alias was silently accepted. | Feature-gated (this branch). Strict parsing, explicit converter, independent vectors. |
| Network constants (`consensus/core/src/network.rs`) | `NetworkType <-> Prefix` mapping by enum, not by string, so it needs no change. | None. |
| Network **id** string (`NetworkId::to_prefixed` = `zkas-<net>`; `from_prefixed` also accepts `firecash-` and `kaspa-`) | Used for datadir/logdir names, **P2P handshake `network` field** (`flow_context.rs`) and gRPC `network_name`. Changing it breaks peering with existing nodes and moves datadirs. | **Out of scope.** It is a network-identity change, not an address change. It needs the separate final approval (open question Q1). |
| Genesis payloads (`config/genesis.rs`) | ASCII `zkas-mainnet btc#…`, `zkas-testnet`, `zkas-simnet`, `zkas-devnet` are inside genesis coinbase payloads, so they are consensus-hashed. | **Must not change.** Changing them changes the genesis hash. |
| Crypto domain separation (`shielded-core`: `zkas_msg_sig_v01`, `zkas_state_root0`, `zkas_cb_rho_0000`, …) | BLAKE2 personalizations and signing contexts, consensus/crypto-bound. | **Must not change** as part of the address work. |
| Dev-fee recipient (`params.rs:851`, `ZKAS_DEV_FEE_RECIPIENT`) | Stored as raw payload bytes. The `zkas:` string appears only in a doc comment. | None for consensus. Add the `kcade:` rendering to the doc comment when the identity is finalised. |
| Miner payout config (`miner --mining-address`, kaspad `--prealloc-address`, scripts) | Parsed through `kaspa-addresses`. Inherited strings are refused under the feature with a clear error. | Operators must convert configs explicitly (§4). `scripts/phase6-simnet/smoke-miner-reopen.py` hard-codes a `zkassim:` payout and stays on the default build. |
| Merge-mining (`consensus/pow/auxpow.rs`, `zkas-relayer`, `zkas-api` merged payouts) | Parent-chain coinbase must pay a real Kaspa `kaspa:` address. | `kaspa` kept in both modes. A test asserts it still parses and encodes. |
| RPC | No HRP literals. Addresses are (de)serialised via the codec. | Inherits the feature. |
| Wallet core / keys (`wallet/core`, `wallet/keys`, `sdk`) | Test vectors are `zkastest:`, `kaspa:`, `kaspatest:` literals (~40 `zkastest` in `account/mod.rs`, HD-derivation vectors). Default storage names still say `kaspa`. | Vectors stay valid on the default build. Under the feature those crates' tests would need regenerated `kcade*` vectors. This is **not done** in this change and is tracked as follow-up F-3. |
| Shielded addresses (`Version::ShieldedOrchard`) | Use the same HRP set (e.g. `shielded-core/src/account.rs` asserts `zkas:`). | Follow the feature automatically. Their tests are default-build only. |
| Docs (`docs/CLI-WALLET.md`, `docs/TRUSTLESS-BURN.md`, `docs/WALLETD.md`, gateway/sdk docs) | Show `zkas:` examples. | Update when the identity is finalised, not before. |
| Seed services (`dns_seeders: ["seed.kascade.example"]`) | Placeholders only. No HRP dependency. | None. Real seeds are a separate launch item. |
| CI (`.github/workflows/*`) | No address literals. Runs the default build. | None. The feature is not exercised in CI yet, to avoid extra CI. |

## 4. Migration plan (isolated, reproducible)

1. **Keep existing Simnet data.** Do not enable the feature on any existing
   datadir or shared node. The default build continues to read and write the
   inherited identity. Because the prefix is presentation-only and borsh discriminants are
   unchanged, a feature-built node *should* open an existing datadir unchanged.
   That has **not been tested**. All qualification so far uses throwaway
   appdirs, and an opened-copy test is follow-up F-4.
2. **Isolated qualification.** Build kaspad with
   `cargo build --release -p kaspad --features kaspa-addresses/kascade-address-identity`
   and run it with a fresh `--appdir`. Mine to a `kcadesim:` address. Verify
   balances through RPC and the desktop wallet built with its matching
   `kascade-address-identity` feature. Verify that `zkassim:` input is refused end to end.
3. **Explicit conversion.** Convert operator-held strings (miner payout configs,
   saved watch addresses, test fixtures) one by one with
   `convert_inherited_address`. Record the before and after pair. Never convert by
   editing the HRP text, which fails the checksum by design.
4. **Vectors.** Regenerate the wallet core, keys and sdk test vectors under the feature from
   an independent encoder, as done for `crypto/addresses` here. Keep the
   inherited vectors for the default build.
5. **Final approval gate (owner).** Before any shared network:
   * Make the feature the default, or replace it.
   * Decide the network-id string (Q1).
   * Update the docs.
   * Publish a conversion notice so that holders of `zkas:` strings know these are different strings for the same keys.
6. **Rollback.** Disable the feature. Inherited behaviour returns unchanged
   because no stored data depends on the HRP.

## 5. Evidence

* `cargo test -p kaspa-addresses --lib`: 5/5 pass (default, inherited behaviour unchanged).
* `cargo test -p kaspa-addresses --lib --features kascade-address-identity`: 8/8 pass. That covers:
  * `kcade*` vectors, generated by an independent Python CashAddr encoder that first reproduced the existing `zkas*` vectors
  * serde names
  * borsh discriminants
  * legacy refusal
  * explicit conversion
  * checksum-swap rejection
  * `kaspa:` preserved
* `cargo clippy -p kaspa-addresses --all-targets -D warnings`: clean in both modes.
* **Live Simnet check, 2026-12-10, 11/11 pass.** Setup:
  * kaspad: this branch built with `--release -p kaspad --features kaspa-addresses/kascade-address-identity`, plain `--simnet --utxoindex --enable-unsynced-mining`, fresh throwaway appdir.
  * Desktop wallet: built with its matching `kascade-address-identity` feature and driven through tauri-driver under Xvfb.

  Results:
  * The node mines to a `kcadesim:` payout through `getBlockTemplate`/`submitBlock`.
  * The node **refuses** a `zkassim:` payout and a `zkassim:` balance query (`request deserialization error`).
  * The wallet's generated test key is `kcadesim:…`. After mining to it, the UI balance and UTXO count equal an independent RPC observer (25,000,000,000 across 5 UTXOs).
  * A `kcadesim` watch address equals the observer.
  * The same key written as `zkassim:` is refused with "inherited ZKAS address … not interchangeable", and the previous balance is cleared.
  * A KASCADE body under the `zkassim` HRP is refused, and a ZKAS body under `kcadesim` fails the checksum.
  * The card still offers no sign, send, spend or export action.
* **Control (default build, no feature):** kaspad at `9584e1c` refuses a `kcadesim:` payout (`request deserialization error`) and still mines to `zkassim:`. So inherited nodes and data are unaffected, and the two identities are mutually exclusive.
* **Not yet done:** feature-mode tests of the wallet core, keys, sdk and shielded crates (vectors, F-3), opening a copy of an existing Simnet datadir with the feature build (F-4), and multi-node mixed-identity P2P. P2P should be unaffected because addresses are not on the wire, but this is not tested.

## 6. Open questions for the owner

* **Q1 network-id string.** Provisionally approved for isolated testing on 2026-12-10. It is implemented and tested in `NETWORK_IDENTITY_KCADE_PROPOSAL_2026-12-11.md`, with the final decision still open.
  become `kcade-<net>`? This breaks peering with existing inherited nodes, so it
  belongs to the final network-identity approval, not this change.
* **Q2 legacy acceptance window.** The current design refuses `zkas*` strings outright. The other option
  is to keep refusing them in parsers but offer conversion in user-facing tools (wallet "convert old
  address" flow). This change implements refusal plus a library converter only.
* **Q3 `firecash*`.** It is treated exactly like `zkas*`: refused, convertible.
