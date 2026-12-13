//! Genesis integrity regression tests (Duet remediation, 2026-12-13).
//!
//! Approved development Simnet genesis: #184 `kcade-simnet-v1`
//!   03d59853a822dfc64309e0a46a569936a972dc366ff38c57d3f5aa97515b9091
//! Rejected Duet genesis (negative fixture only):
//!   fe32186657bf3947de86e8f65e87f256122f86f01cd4870c354c3c824f8e4dfc
//!
//! These tests recompute hashes from the full header and payload instead of trusting the
//! pinned `hash` field, so a silent edit to any genesis field is caught.

#[path = "fixtures/negative-genesis/rejected_duet_genesis.rs"]
mod rejected_duet_genesis;

use kaspa_consensus_core::block::Block;
use kaspa_consensus_core::config::genesis::{
    DEVNET_GENESIS, GENESIS, GenesisBlock, KASCADE_SIMNET_GENESIS, SIMNET_GENESIS, TESTNET_GENESIS,
};
use kaspa_consensus_core::config::params::{Params, SIMNET_PARAMS};
use kaspa_consensus_core::merkle::calc_hash_merkle_root;
use kaspa_consensus_core::network::{NetworkId, NetworkType};
use kaspa_hashes::Hash;
use rejected_duet_genesis::{REJECTED_DUET_GENESIS, REJECTED_DUET_GENESIS_HASH_HEX};

const APPROVED_KASCADE_SIMNET_GENESIS_HEX: &str = "03d59853a822dfc64309e0a46a569936a972dc366ff38c57d3f5aa97515b9091";

fn hex(h: Hash) -> String {
    h.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// Hash recomputed from the header fields and coinbase payload, ignoring the pinned `hash` field.
fn recomputed(g: &GenesisBlock) -> (Hash, Hash) {
    let block: Block = g.into();
    (block.hash(), calc_hash_merkle_root(block.transactions.iter()))
}

/// The only genesis an operational Simnet build may select in this build configuration.
fn approved_simnet_genesis_hex() -> String {
    if cfg!(feature = "kascade-simnet-genesis") { APPROVED_KASCADE_SIMNET_GENESIS_HEX.to_string() } else { hex(SIMNET_GENESIS.hash) }
}

/// Fails closed: a genesis is accepted only if its pinned hash, its recomputed hash and the
/// approved hash for this build all agree.
fn check_simnet_genesis(g: &GenesisBlock) -> Result<(), String> {
    let (block_hash, merkle) = recomputed(g);
    if merkle != g.hash_merkle_root {
        return Err(format!("merkle root mismatch: pinned {} recomputed {}", hex(g.hash_merkle_root), hex(merkle)));
    }
    if block_hash != g.hash {
        return Err(format!("genesis hash mismatch: pinned {} recomputed {}", hex(g.hash), hex(block_hash)));
    }
    let approved = approved_simnet_genesis_hex();
    if hex(block_hash) != approved {
        return Err(format!("genesis {} is not the approved Simnet genesis {}", hex(block_hash), approved));
    }
    Ok(())
}

#[test]
fn approved_kascade_simnet_genesis_is_byte_exact() {
    let (block_hash, merkle) = recomputed(&KASCADE_SIMNET_GENESIS);
    assert_eq!(hex(block_hash), APPROVED_KASCADE_SIMNET_GENESIS_HEX);
    assert_eq!(hex(KASCADE_SIMNET_GENESIS.hash), APPROVED_KASCADE_SIMNET_GENESIS_HEX);
    assert_eq!(merkle, KASCADE_SIMNET_GENESIS.hash_merkle_root);
    assert_eq!(KASCADE_SIMNET_GENESIS.bits, 0x1f020000);
    assert_eq!(KASCADE_SIMNET_GENESIS.timestamp, 1_796_947_200_000);
    assert!(KASCADE_SIMNET_GENESIS.coinbase_payload.ends_with(b"kcade-simnet-v1"));
}

#[test]
fn simnet_params_select_only_the_approved_genesis() {
    let from_network: Params = NetworkId::new(NetworkType::Simnet).into();
    for (label, selected) in [("SIMNET_PARAMS", SIMNET_PARAMS.genesis), ("Params::from(simnet)", from_network.genesis)] {
        check_simnet_genesis(&selected).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_ne!(hex(selected.hash), REJECTED_DUET_GENESIS_HASH_HEX, "{label} selected the rejected Duet genesis");
    }
    if cfg!(feature = "kascade-simnet-genesis") {
        assert_eq!(hex(SIMNET_PARAMS.genesis.hash), APPROVED_KASCADE_SIMNET_GENESIS_HEX);
    }
}

#[test]
fn negative_fixture_is_a_faithful_copy_of_the_rejected_duet_genesis() {
    // Proves the fixture really is the rejected genesis, so the negative tests below test something real.
    let (block_hash, merkle) = recomputed(&REJECTED_DUET_GENESIS);
    assert_eq!(hex(block_hash), REJECTED_DUET_GENESIS_HASH_HEX);
    assert_eq!(block_hash, REJECTED_DUET_GENESIS.hash);
    assert_eq!(merkle, REJECTED_DUET_GENESIS.hash_merkle_root);
}

#[test]
fn rejected_duet_genesis_is_refused() {
    let err = check_simnet_genesis(&REJECTED_DUET_GENESIS).expect_err("the rejected Duet genesis must never be accepted");
    assert!(err.contains("not the approved Simnet genesis"), "{err}");
}

#[test]
fn rejected_duet_genesis_matches_no_defined_network_genesis() {
    for g in [GENESIS, TESTNET_GENESIS, SIMNET_GENESIS, DEVNET_GENESIS, KASCADE_SIMNET_GENESIS, SIMNET_PARAMS.genesis] {
        assert_ne!(g.hash, REJECTED_DUET_GENESIS.hash);
        assert_ne!(g.hash_merkle_root, REJECTED_DUET_GENESIS.hash_merkle_root);
    }
}

#[test]
fn silent_edits_to_the_approved_genesis_are_detected() {
    // Each mutation keeps the pinned hash but changes a header field; the recomputation must catch it.
    let mut edits = vec![];
    let mut g = KASCADE_SIMNET_GENESIS;
    g.bits = 0x1f01ffff; // the rejected Duet difficulty
    edits.push(("bits", g));
    let mut g = KASCADE_SIMNET_GENESIS;
    g.timestamp += 1;
    edits.push(("timestamp", g));
    let mut g = KASCADE_SIMNET_GENESIS;
    g.nonce = 1;
    edits.push(("nonce", g));
    let mut g = KASCADE_SIMNET_GENESIS;
    g.coinbase_payload = REJECTED_DUET_GENESIS.coinbase_payload;
    edits.push(("coinbase_payload", g));
    for (field, edited) in edits {
        let (block_hash, merkle) = recomputed(&edited);
        assert!(
            block_hash != KASCADE_SIMNET_GENESIS.hash || merkle != KASCADE_SIMNET_GENESIS.hash_merkle_root,
            "editing {field} went undetected"
        );
        assert!(check_simnet_genesis(&edited).is_err(), "editing {field} was accepted");
    }
}
