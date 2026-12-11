//! Reproducible generator for the KASCADE experimental Simnet genesis
//! (`KCADE_SIMNET_EXPERIMENTAL_GENESIS`, feature `kascade-experimental-genesis`).
//!
//! Every input is fixed in this file, so anyone can re-derive the constant:
//!
//!   cargo run -p kaspa-consensus-core --example kcade_experimental_genesis
//!
//! Output: the payload, merkle root, bits and block hash, followed by a
//! `CHECK ok` / `CHECK MISMATCH` line comparing against the compiled constant.
//! Optional env overrides (for exploring other calibrations, never for the
//! pinned profile): KCADE_GENESIS_TAG, KCADE_GENESIS_TS, KCADE_GENESIS_DIFFICULTY.
//!
//! The 52-byte coinbase prefix (blue score, subsidy, empty shielded-state root,
//! script version, varint, OP-FALSE) is copied from the existing Simnet genesis;
//! only the trailing ASCII tag, the timestamp and the difficulty bits differ.
//! Genesis proof of work is never validated, so the nonce carries no meaning and
//! is fixed at 0.

use kaspa_consensus_core::block::Block;
use kaspa_consensus_core::config::constants::consensus::MAX_DIFFICULTY_TARGET;
use kaspa_consensus_core::config::genesis::{KCADE_SIMNET_EXPERIMENTAL_GENESIS, SIMNET_GENESIS};
use kaspa_consensus_core::merkle::calc_hash_merkle_root;

const PREFIX_LEN: usize = 52;
/// Pinned inputs. Changing any of these makes a different network.
const TAG: &str = "kcade-simnet experimental genesis 2026-12-11";
const TIMESTAMP_MS: u64 = 1_796_947_200_000; // 2026-12-11T00:00:00Z
const DIFFICULTY: u64 = 16_384;

fn main() {
    let tag = std::env::var("KCADE_GENESIS_TAG").unwrap_or_else(|_| TAG.to_string());
    let ts: u64 = std::env::var("KCADE_GENESIS_TS").map(|s| s.trim().parse().expect("ts ms")).unwrap_or(TIMESTAMP_MS);
    let difficulty: u64 =
        std::env::var("KCADE_GENESIS_DIFFICULTY").map(|s| s.trim().parse().expect("difficulty")).unwrap_or(DIFFICULTY);
    assert!(difficulty >= 1, "difficulty must be >= 1");

    let bits = (MAX_DIFFICULTY_TARGET / difficulty).compact_target_bits();

    let mut payload = SIMNET_GENESIS.coinbase_payload[..PREFIX_LEN].to_vec();
    payload.extend_from_slice(tag.as_bytes());
    let payload: &'static [u8] = Box::leak(payload.into_boxed_slice());

    let mut g = SIMNET_GENESIS.clone();
    g.timestamp = ts;
    g.bits = bits;
    g.nonce = 0;
    g.coinbase_payload = payload;
    g.hash_merkle_root = calc_hash_merkle_root(g.build_genesis_transactions().iter());
    let block: Block = (&g).into();
    g.hash = block.hash();

    let hx = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    println!("TAG {tag}");
    println!("TIMESTAMP_MS {ts}");
    println!("DIFFICULTY {difficulty}");
    println!("BITS {bits:#010x}");
    println!("PAYLOAD {}", hx(payload));
    println!("MERKLE {}", hx(&g.hash_merkle_root.as_bytes()));
    println!("HASH {}", hx(&g.hash.as_bytes()));

    let k = &KCADE_SIMNET_EXPERIMENTAL_GENESIS;
    let same = k.hash == g.hash
        && k.hash_merkle_root == g.hash_merkle_root
        && k.bits == g.bits
        && k.timestamp == g.timestamp
        && k.nonce == g.nonce
        && k.coinbase_payload == g.coinbase_payload;
    println!("CHECK {}", if same { "ok" } else { "MISMATCH" });
    if !same {
        std::process::exit(1);
    }
}
