//! Owner decision H-2: isolated Simnet-only issuance commitment rule.
//!
//! A chain block may carry an `IssuanceCommitmentField` as the first
//! `ISSUANCE_COMMITMENT_FIELD_SIZE` bytes of its coinbase miner extra data. With
//! the rule enabled, a node accepts such a block on the selected chain only if
//! the field equals the issuance checkpoint the node itself derives by replaying
//! the settlement claims of every block on that block's selected chain, from
//! genesis through the selected parent. No developer key, checkpoint, sender or
//! other authority is trusted: each node replays from its own validated blocks.
//!
//! Scope, deliberately narrow:
//! - Active only when explicitly enabled and the network is Simnet. Every other
//!   network ignores the setting, so mainnet, testnet and devnet are unchanged.
//! - The field is optional. A block without it is not checked; a block with it
//!   must be exactly right. Mandatory carriage is a separate decision.
//! - A node that cannot replay the full selected chain (for example after
//!   pruning or a pruned import) rejects every field-carrying block it cannot
//!   verify. That fails closed but can diverge from archival nodes; this is the
//!   open pruned-receiver problem recorded in the Phase 6 design note.

use kaspa_consensus_core::{
    issuance_checkpoint::{
        DeveloperPayoutRelease, ISSUANCE_COMMITMENT_FIELD_SIZE, IssuanceCheckpoint, IssuanceClaim, IssuanceCommitmentField,
        VerificationError,
    },
    network::NetworkType,
};
use kaspa_hashes::Hash;
use std::fmt;

/// The rule applies only on Simnet and only when explicitly enabled. This is the
/// single gate; callers must not enable it any other way.
pub fn rule_active(enabled: bool, network: NetworkType) -> bool {
    enabled && network == NetworkType::Simnet
}

/// Read the optional field from the start of the miner extra data. Data that is
/// too short or does not start with the v1 version tag carries no field.
pub fn extract_field(extra_data: &[u8]) -> Option<IssuanceCommitmentField> {
    IssuanceCommitmentField::decode(extra_data.get(..ISSUANCE_COMMITMENT_FIELD_SIZE)?).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssuanceRuleError {
    /// The node holds no complete local replay of the selected chain.
    MissingReplay(String),
    /// The local replay itself is inconsistent or the field does not match it.
    Verification(VerificationError),
}

impl fmt::Display for IssuanceRuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingReplay(reason) => write!(f, "no complete local issuance replay: {reason}"),
            Self::Verification(VerificationError::CommitmentMismatch) => {
                write!(f, "issuance commitment differs from local replay of the selected chain")
            }
            Self::Verification(error) => write!(f, "local issuance replay rejected the commitment: {error:?}"),
        }
    }
}

/// Compare a carried field with the checkpoint derived from a local replay. The
/// selected path runs from `network_genesis` through `selected_parent`, and the
/// claims and releases must come from this node's own attribution.
pub fn verify_against_replay(
    field: IssuanceCommitmentField,
    network_genesis: Hash,
    selected_parent: Hash,
    supply_cap: u64,
    selected_path: &[Hash],
    claims: &[IssuanceClaim],
    releases: &[DeveloperPayoutRelease],
) -> Result<IssuanceCheckpoint, IssuanceRuleError> {
    field
        .verify_local_settlement(network_genesis, selected_parent, supply_cap, selected_path, claims, releases)
        .map_err(IssuanceRuleError::Verification)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: u64 = 2_900_000_000_000_000_000;

    fn h(word: u64) -> Hash {
        Hash::from_u64_word(word)
    }

    fn claim(source: u64, block: Hash, index: u64, minted: u64, paid: u64) -> IssuanceClaim {
        IssuanceClaim { reward_source: h(source), settlement_block: block, selected_index: index, minted, paid }
    }

    #[test]
    fn active_only_on_enabled_simnet() {
        assert!(rule_active(true, NetworkType::Simnet));
        for network in [NetworkType::Mainnet, NetworkType::Testnet, NetworkType::Devnet] {
            assert!(!rule_active(true, network));
            assert!(!rule_active(false, network));
        }
        assert!(!rule_active(false, NetworkType::Simnet));
    }

    #[test]
    fn field_is_read_only_from_a_complete_v1_prefix() {
        let checkpoint = IssuanceCheckpoint::derive_from_claims(h(0), h(0), CAP, &[h(0)], &[]).unwrap();
        let field = IssuanceCommitmentField::from_checkpoint(&checkpoint);
        let wire = field.encode();
        assert_eq!(extract_field(&wire), Some(field));
        let mut with_suffix = wire.to_vec();
        with_suffix.extend_from_slice(b"miner/1.0");
        assert_eq!(extract_field(&with_suffix), Some(field));
        assert_eq!(extract_field(&wire[..ISSUANCE_COMMITMENT_FIELD_SIZE - 1]), None);
        assert_eq!(extract_field(b""), None);
        assert_eq!(extract_field(b"kaspad user agent text, long enough to cover the field"), None);
        let mut wrong_version = wire;
        wrong_version[0] = 2;
        assert_eq!(extract_field(&wrong_version), None);
    }

    #[test]
    fn replay_accepts_exact_commitment_and_rejects_every_alteration() {
        let (genesis, a, b) = (h(0), h(1), h(2));
        let path = [genesis, a, b];
        let claims = [claim(10, a, 1, 100, 90), claim(11, b, 2, 100, 90)];
        let release = DeveloperPayoutRelease { settlement_block: b, selected_index: 2, amount: 5 };
        let honest = IssuanceCheckpoint::derive_from_settlements(genesis, b, CAP, &path, &claims, &[release]).unwrap();
        let field = IssuanceCommitmentField::from_checkpoint(&honest);
        assert_eq!(verify_against_replay(field, genesis, b, CAP, &path, &claims, &[release]), Ok(honest));

        let mismatch = Err(IssuanceRuleError::Verification(VerificationError::CommitmentMismatch));
        // Balanced inflation keeps paid + deferred == minted but changes the digest.
        let mut inflated = honest;
        inflated.minted += 1;
        inflated.deferred += 1;
        let forged = IssuanceCommitmentField::from_checkpoint(&inflated);
        assert_eq!(verify_against_replay(forged, genesis, b, CAP, &path, &claims, &[release]), mismatch);
        // Omitted release, omitted claim, and a different selected parent.
        assert_eq!(verify_against_replay(field, genesis, b, CAP, &path, &claims, &[]), mismatch);
        assert_eq!(verify_against_replay(field, genesis, b, CAP, &path, &claims[..1], &[release]), mismatch);
        let wrong_parent = Err(IssuanceRuleError::Verification(VerificationError::WrongContext));
        assert_eq!(verify_against_replay(field, genesis, a, CAP, &path, &claims, &[release]), wrong_parent);
        // A field for an earlier prefix of the same chain is not valid for a later child.
        let earlier = IssuanceCheckpoint::derive_from_claims(genesis, a, CAP, &path[..2], &claims[..1]).unwrap();
        let stale = IssuanceCommitmentField::from_checkpoint(&earlier);
        assert_eq!(verify_against_replay(stale, genesis, b, CAP, &path, &claims, &[release]), mismatch);
        // Another network's genesis cannot be substituted.
        let other_network = Err(IssuanceRuleError::Verification(VerificationError::WrongContext));
        assert_eq!(verify_against_replay(field, h(99), b, CAP, &path, &claims, &[release]), other_network);
        // A replay above the supply cap is rejected even for a self-consistent field.
        let rich = [claim(10, a, 1, CAP, CAP), claim(11, b, 2, 1, 1)];
        assert!(IssuanceCheckpoint::derive_from_claims(genesis, b, CAP, &path, &rich).is_err());
        assert_eq!(
            verify_against_replay(field, genesis, b, CAP, &path, &rich, &[]),
            Err(IssuanceRuleError::Verification(VerificationError::AboveSupplyCap))
        );
    }
}
