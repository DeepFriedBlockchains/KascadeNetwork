//! Reproducibly derives the experimental KASCADE Simnet genesis (`kcade-simnet-v1`).
//!
//! TEST ONLY. Prints the header fields, merkle root and hash, and the compact difficulty
//! bits for a chosen starting difficulty. `config::genesis::KASCADE_SIMNET_GENESIS` must
//! equal this output; the unit test `kascade_simnet_genesis_is_reproducible` checks it.
//!
//! Usage: cargo run -p kaspa-consensus-core --example kascade_simnet_genesis [-- STARTING_DIFFICULTY_LOG2]

use kaspa_consensus_core::{
    block::Block,
    config::genesis::{GenesisBlock, KASCADE_SIMNET_GENESIS_PAYLOAD},
    merkle::calc_hash_merkle_root,
};
use kaspa_hashes::ZERO_HASH;
use kaspa_math::Uint256;
use kaspa_muhash::EMPTY_MUHASH;

/// 2026-12-11T00:00:00Z in milliseconds.
const TIMESTAMP_MS: u64 = 1_796_947_200_000;

fn main() {
    let difficulty_log2: u32 =
        std::env::args().nth(1).map(|v| v.parse().expect("STARTING_DIFFICULTY_LOG2 must be an integer")).unwrap_or(14);
    assert!((1..=40).contains(&difficulty_log2), "starting difficulty must be 2^1..2^40");
    // Simnet max target is 2^255 - 1 (difficulty 1). Starting difficulty 2^k means target 2^(255-k).
    let target = Uint256::from_u64(1) << (255 - difficulty_log2);
    let bits = target.compact_target_bits();
    assert_eq!(Uint256::from_compact_target_bits(bits), target, "target must be exactly representable");

    let mut genesis = GenesisBlock {
        hash: ZERO_HASH,
        version: 0,
        hash_merkle_root: ZERO_HASH,
        utxo_commitment: EMPTY_MUHASH,
        timestamp: TIMESTAMP_MS,
        bits,
        nonce: 0,
        daa_score: 0,
        coinbase_payload: KASCADE_SIMNET_GENESIS_PAYLOAD,
    };
    genesis.hash_merkle_root = calc_hash_merkle_root(genesis.build_genesis_transactions().iter());
    let block: Block = (&genesis).into();
    println!(
        "{}",
        serde_json::json!({
            "name": "kcade-simnet-v1",
            "starting_difficulty": 1u64 << difficulty_log2,
            "bits": format!("{bits:#010x}"),
            "timestamp_ms": TIMESTAMP_MS,
            "nonce": 0,
            "hash_merkle_root": genesis.hash_merkle_root.to_string(),
            "hash": block.hash().to_string(),
        })
    );
}
