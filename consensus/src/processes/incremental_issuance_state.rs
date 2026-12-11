//! Incremental authenticated issuance state (owner decision H-2 V2, 2026-12-10).
//!
//! Wired only behind the isolated Simnet V2 rule (`Config::simnet_issuance_v2_mandatory`
//! AND Simnet). Never active on any other network.
//!
//! The H-2 Simnet rule re-derives the v1 `IssuanceCheckpoint` from every claim on
//! the selected chain, which costs O(chain length) per field-carrying block and
//! needs the full history. This model shows the alternative investigated on
//! 2026-12-10: a fixed-size state per chain block, derived only from the selected
//! parent's state and the block's own locally attributed settlement, the same way
//! the UTXO multiset and shielded state already chain along selected parents.
//!
//! - Per-block cost is O(mergeset), independent of chain length.
//! - Reorg safety follows from keying states by block: a block's state depends
//!   only on its own selected chain.
//! - Old states are prunable; a node needs the state at its pruning point and above.
//! - The digest is a v2 commitment. It is NOT the v1 checkpoint digest, and
//!   adopting it is a format decision for the owner.
//!
//! Cross-block duplicate reward sources are not tracked here. Along one selected
//! chain, GHOSTDAG mergesets are disjoint, so local attribution can never settle
//! a source twice. The model therefore must only ever be fed claims produced by
//! local consensus attribution, never claims taken from a peer.

use kaspa_consensus_core::issuance_checkpoint::{DeveloperPayoutRelease, IssuanceClaim, VerificationError};
use kaspa_hashes::{Hash, HasherBase, TransactionHash};
use kaspa_utils::mem_size::MemSizeEstimator;
use serde::{Deserialize, Serialize};

/// Size of the mandatory V2 coinbase field: u16 LE version 2 + 32-byte digest.
pub const ISSUANCE_STATE_FIELD_SIZE: usize = 34;
pub const ISSUANCE_STATE_FIELD_VERSION: u16 = 2;

/// Why a coinbase does not carry a usable V2 field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateFieldError {
    /// Fewer than two bytes: no version tag at all.
    Missing,
    /// Any version other than 2, including the v1 checkpoint field.
    Unsupported(u16),
    /// Version 2 but not followed by a full digest.
    Malformed,
}

/// Encode the field for a selected child of the block whose state is `state`.
pub fn encode_state_field(state: &IncrementalIssuanceState) -> [u8; ISSUANCE_STATE_FIELD_SIZE] {
    let mut field = [0; ISSUANCE_STATE_FIELD_SIZE];
    field[..2].copy_from_slice(&ISSUANCE_STATE_FIELD_VERSION.to_le_bytes());
    field[2..].copy_from_slice(&state.commitment().as_bytes());
    field
}

/// Parse the mandatory field from the start of the miner extra data. Every
/// deviation is an error: with the V2 rule enabled the field is required.
pub fn parse_state_field(extra_data: &[u8]) -> Result<Hash, StateFieldError> {
    let tag = extra_data.get(..2).ok_or(StateFieldError::Missing)?;
    let version = u16::from_le_bytes([tag[0], tag[1]]);
    if version != ISSUANCE_STATE_FIELD_VERSION {
        return Err(StateFieldError::Unsupported(version));
    }
    let digest: [u8; 32] = extra_data.get(2..ISSUANCE_STATE_FIELD_SIZE).ok_or(StateFieldError::Malformed)?.try_into().unwrap();
    Ok(Hash::from_bytes(digest))
}

const STATE_DOMAIN: &[u8] = b"KASCADE/issuance-state/v2";
const STEP_DOMAIN: &[u8] = b"KASCADE/issuance-state-step/v2";
const CLAIM_DOMAIN: &[u8] = b"KASCADE/issuance-state-claim/v2";
const RELEASE_DOMAIN: &[u8] = b"KASCADE/issuance-state-release/v2";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncrementalIssuanceState {
    pub network_id: Hash,
    pub tip: Hash,
    pub selected_index: u64,
    /// Hash chain over every settlement step from genesis to `tip`.
    pub history_root: Hash,
    pub claim_count: u64,
    pub minted: u64,
    pub paid: u64,
    pub deferred: u64,
}

impl MemSizeEstimator for IncrementalIssuanceState {}

impl IncrementalIssuanceState {
    pub fn genesis(network_id: Hash) -> Self {
        let mut hasher = TransactionHash::new();
        hasher.update(STEP_DOMAIN);
        hasher.update(network_id.as_bytes());
        Self {
            network_id,
            tip: network_id,
            selected_index: 0,
            history_root: hasher.finalize(),
            claim_count: 0,
            minted: 0,
            paid: 0,
            deferred: 0,
        }
    }

    /// Apply one selected child's own settlement. Claims must belong to `block`
    /// at index + 1, be strictly sorted by reward source, and keep exact
    /// conservation under the cap.
    pub fn apply(
        &self,
        block: Hash,
        claims: &[IssuanceClaim],
        release: Option<&DeveloperPayoutRelease>,
        supply_cap: u64,
    ) -> Result<Self, VerificationError> {
        let index = self.selected_index.checked_add(1).ok_or(VerificationError::OffSelectedPath)?;
        let owned = |settled: Hash, at: u64| settled == block && at == index;
        if !claims.iter().all(|claim| owned(claim.settlement_block, claim.selected_index)) {
            return Err(VerificationError::OffSelectedPath);
        }
        if claims.windows(2).any(|pair| pair[0].reward_source >= pair[1].reward_source) {
            return Err(VerificationError::DuplicateRewardSource);
        }
        let mut next = *self;
        next.tip = block;
        next.selected_index = index;
        let mut step = TransactionHash::new();
        step.update(STEP_DOMAIN);
        step.update(self.history_root.as_bytes());
        step.update(block.as_bytes());
        step.update(index.to_le_bytes());
        step.update((claims.len() as u64).to_le_bytes());
        for claim in claims {
            if claim.paid > claim.minted {
                return Err(VerificationError::UnbalancedSettlement);
            }
            next.minted = next.minted.checked_add(claim.minted).ok_or(VerificationError::AboveSupplyCap)?;
            next.paid = next.paid.checked_add(claim.paid).ok_or(VerificationError::UnbalancedSettlement)?;
            next.claim_count = next.claim_count.checked_add(1).ok_or(VerificationError::UnbalancedSettlement)?;
            step.update(Self::claim_hash(claim).as_bytes());
        }
        if next.minted > supply_cap {
            return Err(VerificationError::AboveSupplyCap);
        }
        match release {
            Some(release) => {
                if !owned(release.settlement_block, release.selected_index) || release.amount == 0 {
                    return Err(VerificationError::OffSelectedPath);
                }
                let balance = next.minted.checked_sub(next.paid).ok_or(VerificationError::UnbalancedSettlement)?;
                if release.amount > balance {
                    return Err(VerificationError::UnbalancedSettlement);
                }
                next.paid += release.amount;
                step.update([1]);
                step.update(Self::release_hash(release).as_bytes());
            }
            None => {
                step.update([0]);
            }
        }
        next.deferred = next.minted.checked_sub(next.paid).ok_or(VerificationError::UnbalancedSettlement)?;
        next.history_root = step.finalize();
        Ok(next)
    }

    pub fn commitment(&self) -> Hash {
        let mut hasher = TransactionHash::new();
        hasher.update(STATE_DOMAIN);
        hasher.update(self.network_id.as_bytes());
        hasher.update(self.tip.as_bytes());
        hasher.update(self.selected_index.to_le_bytes());
        hasher.update(self.history_root.as_bytes());
        hasher.update(self.claim_count.to_le_bytes());
        hasher.update(self.minted.to_le_bytes());
        hasher.update(self.paid.to_le_bytes());
        hasher.update(self.deferred.to_le_bytes());
        hasher.finalize()
    }

    fn claim_hash(claim: &IssuanceClaim) -> Hash {
        let mut hasher = TransactionHash::new();
        hasher.update(CLAIM_DOMAIN);
        hasher.update(claim.reward_source.as_bytes());
        hasher.update(claim.minted.to_le_bytes());
        hasher.update(claim.paid.to_le_bytes());
        hasher.finalize()
    }

    fn release_hash(release: &DeveloperPayoutRelease) -> Hash {
        let mut hasher = TransactionHash::new();
        hasher.update(RELEASE_DOMAIN);
        hasher.update(release.amount.to_le_bytes());
        hasher.finalize()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaspa_consensus_core::issuance_checkpoint::IssuanceCheckpoint;

    const CAP: u64 = 2_900_000_000_000_000_000;

    fn h(word: u64) -> Hash {
        Hash::from_u64_word(word)
    }

    /// Deterministic pseudo-random settlements along a selected chain.
    fn chain(seed: u64, length: u64) -> (Vec<Hash>, Vec<Vec<IssuanceClaim>>, Vec<Option<DeveloperPayoutRelease>>) {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            state >> 33
        };
        let mut path = vec![h(0)];
        let mut claims = Vec::new();
        let mut releases = Vec::new();
        let mut source = 1_000u64;
        let mut deferred = 0u64;
        for index in 1..=length {
            let block = h(seed * 1_000_000 + index);
            path.push(block);
            let mut batch = Vec::new();
            for _ in 0..(next() % 4) {
                source += 1 + next() % 3;
                let minted = 1 + next() % 1_000;
                let paid = minted - next() % (minted / 10 + 1);
                deferred += minted - paid;
                batch.push(IssuanceClaim { reward_source: h(source), settlement_block: block, selected_index: index, minted, paid });
            }
            batch.sort_by_key(|claim| claim.reward_source);
            claims.push(batch);
            let release = (deferred > 0 && next() % 5 == 0).then(|| {
                let amount = 1 + next() % deferred;
                deferred -= amount;
                DeveloperPayoutRelease { settlement_block: block, selected_index: index, amount }
            });
            releases.push(release);
        }
        (path, claims, releases)
    }

    fn replay(path: &[Hash], claims: &[Vec<IssuanceClaim>], releases: &[Option<DeveloperPayoutRelease>]) -> IncrementalIssuanceState {
        let mut state = IncrementalIssuanceState::genesis(path[0]);
        for (position, block) in path[1..].iter().enumerate() {
            state = state.apply(*block, &claims[position], releases[position].as_ref(), CAP).unwrap();
        }
        state
    }

    #[test]
    fn state_field_codec_rejects_every_non_v2_shape() {
        let state = IncrementalIssuanceState::genesis(h(0));
        let wire = encode_state_field(&state);
        assert_eq!(parse_state_field(&wire), Ok(state.commitment()));
        let mut suffixed = wire.to_vec();
        suffixed.extend_from_slice(b"miner");
        assert_eq!(parse_state_field(&suffixed), Ok(state.commitment()));
        assert_eq!(parse_state_field(&[]), Err(StateFieldError::Missing));
        assert_eq!(parse_state_field(&[2]), Err(StateFieldError::Missing));
        assert_eq!(parse_state_field(&wire[..33]), Err(StateFieldError::Malformed));
        assert_eq!(parse_state_field(&wire[..2]), Err(StateFieldError::Malformed));
        let mut v1 = wire;
        v1[0] = 1;
        assert_eq!(parse_state_field(&v1), Err(StateFieldError::Unsupported(1)));
        assert_eq!(parse_state_field(b"kaspad/1.0"), Err(StateFieldError::Unsupported(u16::from_le_bytes(*b"ka"))));
    }

    #[test]
    fn totals_match_whole_history_v1_derivation() {
        for seed in 1..40 {
            let (path, claims, releases) = chain(seed, 50);
            let state = replay(&path, &claims, &releases);
            let flat: Vec<_> = claims.iter().flatten().copied().collect();
            let flat_releases: Vec<_> = releases.iter().flatten().copied().collect();
            let v1 = IssuanceCheckpoint::derive_from_settlements(path[0], *path.last().unwrap(), CAP, &path, &flat, &flat_releases)
                .unwrap();
            assert_eq!(
                (state.claim_count, state.minted, state.paid, state.deferred),
                (v1.claim_count, v1.minted, v1.paid, v1.deferred)
            );
            assert_eq!(state.tip, *path.last().unwrap());
            assert_eq!(state.selected_index, path.len() as u64 - 1);
        }
    }

    /// A pruned receiver holding only an authenticated state at P plus the suffix
    /// reaches the same state as a full replay from genesis.
    #[test]
    fn continuing_from_an_intermediate_state_equals_full_replay() {
        let (path, claims, releases) = chain(7, 80);
        let full = replay(&path, &claims, &releases);
        for cut in [1usize, 17, 40, 79] {
            let mut state = replay(&path[..=cut], &claims[..cut], &releases[..cut]);
            for position in cut..claims.len() {
                state = state.apply(path[position + 1], &claims[position], releases[position].as_ref(), CAP).unwrap();
            }
            assert_eq!(state, full);
            assert_eq!(state.commitment(), full.commitment());
        }
    }

    #[test]
    fn every_alteration_changes_or_breaks_the_state() {
        let (path, claims, releases) = chain(11, 30);
        let honest = replay(&path, &claims, &releases).commitment();
        let target = claims.iter().position(|batch| batch.len() >= 2).unwrap();

        let mut inflated = claims.clone();
        inflated[target][0].minted += 1;
        inflated[target][0].paid += 1;
        assert_ne!(replay(&path, &inflated, &releases).commitment(), honest, "balanced inflation");

        let mut dropped = claims.clone();
        dropped[target].remove(0);
        assert_ne!(replay(&path, &dropped, &releases).commitment(), honest, "omitted claim");

        let mut other_branch = path.clone();
        other_branch[target + 1] = h(999_999);
        let mut relabelled = claims.clone();
        for claim in &mut relabelled[target] {
            claim.settlement_block = other_branch[target + 1];
        }
        let mut relabelled_releases = releases.clone();
        if let Some(release) = relabelled_releases[target].as_mut() {
            release.settlement_block = other_branch[target + 1];
        }
        assert_ne!(replay(&other_branch, &relabelled, &relabelled_releases).commitment(), honest, "different branch");

        let base = IncrementalIssuanceState::genesis(path[0]);
        let block = path[1];
        let claim = |source, minted, paid| IssuanceClaim {
            reward_source: h(source),
            settlement_block: block,
            selected_index: 1,
            minted,
            paid,
        };
        assert_eq!(base.apply(block, &[claim(2, 5, 5), claim(2, 5, 5)], None, CAP), Err(VerificationError::DuplicateRewardSource));
        assert_eq!(base.apply(block, &[claim(3, 5, 5), claim(2, 5, 5)], None, CAP), Err(VerificationError::DuplicateRewardSource));
        assert_eq!(base.apply(block, &[claim(2, 5, 6)], None, CAP), Err(VerificationError::UnbalancedSettlement));
        assert_eq!(base.apply(block, &[claim(2, CAP, CAP), claim(3, 1, 1)], None, CAP), Err(VerificationError::AboveSupplyCap));
        assert_eq!(base.apply(h(5), &[claim(2, 5, 5)], None, CAP), Err(VerificationError::OffSelectedPath));
        let release = |amount| DeveloperPayoutRelease { settlement_block: block, selected_index: 1, amount };
        assert_eq!(base.apply(block, &[claim(2, 5, 4)], Some(&release(2)), CAP), Err(VerificationError::UnbalancedSettlement));
        assert_eq!(base.apply(block, &[claim(2, 5, 4)], Some(&release(0)), CAP), Err(VerificationError::OffSelectedPath));
        let paid_out = base.apply(block, &[claim(2, 5, 4)], Some(&release(1)), CAP).unwrap();
        assert_eq!((paid_out.paid, paid_out.deferred), (5, 0));
    }
}
