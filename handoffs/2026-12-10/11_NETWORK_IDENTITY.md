# 11 Network identity: KASCADE-native address prefixes (owner decision N-4)

Public repository `DeepFriedBlockchains/KascadeNetwork`. This package is public-safe.

## Objective
Qualify the KASCADE-native address identity (`kcade:`, `kcadetest:`, `kcadesim:`, `kcadedev:`) in **isolated** environments, then prepare the evidence for the owner's separate final network-identity approval. Keep `kaspa:` for real Kaspa merge-mining payouts. Never accept inherited `zkas*` addresses as interchangeable.

## State
- Draft PR **#181**: branch `claude/address-identity-kcade-20261210`, head `75716fa`. It is stacked on #165 (`validation/phase6-unified-five-bps-hard-exit-20261205` @ `428286c`).
- The work is behind the **non-default** feature `kaspa-addresses/kascade-address-identity`:
  - `kcade*` is canonical.
  - `zkas*`/`firecash*` give `AddressError::LegacyPrefix`.
  - `convert_inherited_address()` is the only explicit conversion. It verifies the legacy checksum first.
  - `kaspa` is unchanged.
  - Borsh `Prefix` discriminants are unchanged.
- The default build is unchanged.
- Plan and audit: `docs/development/ADDRESS_IDENTITY_KCADE_PLAN_2026-12-10.md` (on #181).
- Verified locally:
  - `cargo test -p kaspa-addresses --lib`: 5/5 default, and 8/8 with `--features kascade-address-identity`. Vectors come from an independent Python encoder.
  - clippy clean in both modes.
  - Live Simnet run, 11/11. A feature-built release kaspad mines to `kcadesim:` and refuses `zkassim:` payout and balance queries. The default kaspad refuses `kcadesim:`.
- CI on `75716fa`: run **48532060790** (pull_request): **all 8 jobs passed**, including Test Suite, on 2026-12-10 ~12:06 UTC.
  - The earlier Lints failure on `462ffd8` was rustfmt only, and `75716fa` fixed it.

## Unresolved owner decisions (do not infer approval)
- **Q1:** Should the network-ID string `zkas-<net>` become `kcade-<net>`? It is used in the P2P handshake (`protocol/flows/src/flow_context.rs` via `Params::network_name`), gRPC `network_name`, and datadir/logdir names. Changing it breaks peering with existing nodes and moves data directories.
- **Q2:** The legacy acceptance window. The current design is refusal plus a library converter. A user-facing "convert old address" tool is possible.
- **Q3:** `firecash*` is handled like `zkas*` (refused, convertible). This needs confirmation.
- **Final network-identity approval** is required before the feature becomes the default or touches any shared network.

## Must not change in this assignment
- The genesis coinbase payload ASCII (`zkas-mainnet btc#…`, `zkas-testnet`, `zkas-simnet`, `zkas-devnet`). These are consensus-hashed.
- Shielded BLAKE2 personalizations and signing contexts (`zkas_msg_sig_v01`, `zkas_state_root0`, …).
- Monetary rules, consensus activation, and any shared network.

## Next tasks (priority)
1. Read CI run 48532060790. If Test Suite fails, find the root cause. The default build behaviour is unchanged, so check the base branch first.
2. F-3: regenerate feature-mode vectors for the `wallet/core`, `wallet/keys`, `sdk` and `shielded-core` tests from an independent encoder. Keep the inherited vectors for the default build.
3. F-4: open a **copy** of an existing Simnet datadir with the feature build and confirm the UTXO index and balances read unchanged.
4. A multi-node isolated Simnet with one default node and one feature node, to confirm peering is unaffected. Addresses are not on the wire.
5. Prepare the Q1 evidence pack for the owner. Do not implement Q1.

## Reproduce
```
apt-get install -y protobuf-compiler
cargo test -p kaspa-addresses --lib [--features kascade-address-identity]
cargo build --release -p kaspad --features kaspa-addresses/kascade-address-identity
kaspad --simnet --appdir=$(mktemp -d) --utxoindex --enable-unsynced-mining --rpclisten-json=127.0.0.1:18850
```
Mine with wRPC `getBlockTemplate {payAddress: "kcadesim:…"}` then `submitBlock`. The private wallet repo has a matching desktop harness, which is out of scope for this public package.

## Acceptance
- Default build is unchanged.
- The feature build refuses every inherited string, converts only explicitly, keeps `kaspa:`, and has independent vectors and live evidence.
- No shared-network change.

## Prohibited
- Do not merge #181.
- Do not enable the feature by default.
- Do not change the network-ID string, genesis, or domain separators.
- No force-push.

## Continuation prompt
> You are continuing KASCADE network-identity assignment 11 in the public repo DeepFriedBlockchains/KascadeNetwork. Read `handoffs/2026-12-10/11_NETWORK_IDENTITY.md` on branch `docs/owner-decision-register-20261210` and `docs/development/ADDRESS_IDENTITY_KCADE_PLAN_2026-12-10.md` on draft PR #181 (`claude/address-identity-kcade-20261210`, head 75716fa).
> 1. Check CI run 48532060790.
> 2. Do F-3 (feature-mode vectors in wallet/core, wallet/keys, sdk and shielded-core, from an independent encoder).
> 3. Do F-4 (existing-datadir copy test) and a mixed default/feature multi-node Simnet peering test, all in throwaway appdirs.
>
> Do not change the `zkas-<net>` network-ID string, genesis payloads or domain separators. Never merge or enable the feature by default. Record evidence in the plan doc and report commits and test counts.

## Update 2026-12-11: provisional `kcade-<net>` network identity implemented (draft #181 @ `6fff0ee`)
- The owner gave provisional naming approval on 2026-12-10, for isolated fresh profiles only. Q1 is therefore implemented for testing, but the **final** network-identity decision is still open.
- Feature `kaspad/kascade-network-identity`:
  - The handshake name and the datadir become `kcade-<net>`.
  - Inherited names are refused.
  - A fail-closed `NETWORK_IDENTITY` marker guard is added.
- The live check `scripts/identity/kcade_network_identity_check.mjs` passed 11/11 against two ZKAS builds.
- Proposal and residual risks: `docs/development/NETWORK_IDENTITY_KCADE_PROPOSAL_2026-12-11.md`. The main residual risk is the shared genesis, and the doc recommends a new genesis before any value-bearing network.
- CI for `6fff0ee`: run **48681478056** passed **8/8**, including Test Suite. Run 48681469592 shows as cancelled only because of the concurrency group.
- Next steps:
  - F-3 and F-4 above.
  - Run the 5-BPS profile under `kcade-simnet`.
  - A multi-host run.
  - An owner decision on genesis separation.
