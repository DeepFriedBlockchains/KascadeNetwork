# Genesis integrity guard

Added during the Claude Duet remediation on 2026-12-13. It keeps the rejected Duet
Simnet genesis from coming back and checks that the approved #184 genesis is the one
the `kascade-simnet-genesis` feature selects.

| | Hash |
|---|---|
| Approved development Simnet genesis (#184 `kcade-simnet-v1`) | `03d59853a822dfc64309e0a46a569936a972dc366ff38c57d3f5aa97515b9091` |
| Rejected Duet genesis (negative fixture only) | `fe32186657bf3947de86e8f65e87f256122f86f01cd4870c354c3c824f8e4dfc` |

Run it from the repository root:

```
python3 scripts/genesis-guard/check_genesis_integrity.py            # scan the tree, exit 1 on any finding
python3 scripts/genesis-guard/check_genesis_integrity.py --self-test
cargo test -p kaspa-consensus-core --features kascade-simnet-genesis --test genesis_integrity
cargo test -p kaspa-consensus-core --test genesis_integrity          # inherited-genesis build
```

The script parses the genesis byte arrays and the `SELECTED_SIMNET_GENESIS` selection,
checks the packaging pins and workflow features, and scans every tracked file for the
rejected genesis as hex (both byte orders), byte arrays (hex or decimal), raw bytes,
base64, the P2P tag prefix, its merkle root and the Duet feature and constant names.
The Rust test recomputes the hashes from the full header and payload and deliberately
supplies the rejected genesis, which must be refused.

Negative fixtures live only in `consensus/core/tests/fixtures/negative-genesis/`.
The exact `consensus/core/tests/genesis_integrity.rs` test file also embeds the rejected
hash to prove rejection. Those paths and this guard directory are the only scan
exemptions; similarly named files remain subject to the guard. The rejected Duet
branch remains remote and quarantined pending owner-approved cleanup.

Not covered: the P2P handshake still compares only the network name, so a node built with
`kascade-network-identity` but without `kascade-simnet-genesis` presents the same
`kcade-simnet` name on the inherited genesis. That needs a protocol change and is left to
Work Mode and the owner.
