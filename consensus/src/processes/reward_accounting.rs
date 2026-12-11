//! Reward accounting under the mergeset-blue ordinal slot rule (owner decision M-7).
//!
//! ISOLATED AND NOT ACTIVATED. This module is consulted only when
//! `Params::finite_emission.activation_daa_score` is `Some` **and**
//! `finite_emission.slot_rule` is [`RewardSlotRule::MergesetBlueOrdinal`]. Every network sets
//! `activation_daa_score = None`, so nothing here changes live consensus. The slot rule is
//! PENDING OWNER APPROVAL; the emission curve (M-5) is not chosen here and is taken unchanged
//! from `emission_candidate::subsidy_kazmi`.
//!
//! # Rule
//!
//! GHOSTDAG computes `blue_score(C) = blue_score(selected_parent(C)) + |mergeset_blues(C)|`,
//! and `mergeset_blues(C)` lists the selected parent first. The `i`-th mergeset blue of a block
//! `C` therefore has the ordinal `blue_score(C) - |mergeset_blues(C)| + i`. Along any selected
//! chain the mergesets partition the chain's past, so the ordinals of the blues paid along that
//! chain are exactly `0..blue_score(tip)`, each owned once. This holds for any DAG shape,
//! duplicate DAA scores, and after any reorganization, because the paid set is a function of
//! the selected chain alone.
//!
//! * reward unit = `ordinal - base_blue_score`; units `<= 0` (the base block and anything before
//!   it) are unpaid;
//! * schedule slot = `unit - 1`, so unit 1 takes slot 0 and the full schedule is reachable;
//! * reward mode (90/10 or 90/8/2) is chosen by the **source blue's own unit**;
//! * red blocks own no slot: their fees still go to the merging block's miner, they mint nothing;
//! * a non-DAA blue (combinatorially near-impossible) consumes its ordinal but is paid nothing,
//!   matching the legacy builder which skips it. This can only under-issue.
//!
//! Consequence: cumulative issuance on any chain is at most `cumulative_kazmi(blue_score(tip) -
//! base - 1)`, which is at most 29,000,000,000 KCADE.

use kaspa_consensus_core::{
    BlockHashMap, BlockHashSet,
    coinbase::BlockRewardData,
    errors::coinbase::{CoinbaseError, CoinbaseResult},
};
use kaspa_hashes::Hash;

use super::emission_candidate::subsidy_kazmi;
use crate::model::stores::ghostdag::GhostdagData;

/// Slot ownership of one mergeset blue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlueRewardSlot {
    pub source: Hash,
    /// Position of this blue in the selected chain's blue order (genesis = 0).
    pub ordinal: u64,
    /// One-based reward unit, or 0 when the blue is at or before the activation base.
    pub unit: u64,
    /// Whether the blue is inside the merging block's DAA window.
    pub in_daa_window: bool,
    /// Kazmi minted for this blue (0 for unit 0 and for non-DAA blues).
    pub subsidy: u64,
}

impl BlueRewardSlot {
    /// Zero-based schedule slot, or `None` for an unpaid unit 0.
    pub fn slot(&self) -> Option<u64> {
        self.unit.checked_sub(1)
    }
}

/// One-based reward unit of an ordinal relative to the activation base (0 = unpaid).
pub fn ordinal_unit(base_blue_score: u64, ordinal: u64) -> u64 {
    ordinal.saturating_sub(base_blue_score)
}

/// Subsidy owned by a reward unit. Unit 0 is unpaid; after the final slot the subsidy is 0.
pub fn unit_subsidy(unit: u64) -> u64 {
    match unit.checked_sub(1) {
        Some(slot) => subsidy_kazmi(slot),
        None => 0,
    }
}

/// Subsidy a block declares in its own coinbase payload: what it is paid if it becomes the
/// selected parent of the next chain block, i.e. the subsidy of ordinal `blue_score(block)`.
/// Informational only: the merging block always recomputes the subsidy from the ordinal.
pub fn payload_subsidy(base_blue_score: u64, blue_score: u64) -> u64 {
    unit_subsidy(ordinal_unit(base_blue_score, blue_score))
}

/// Assign every mergeset blue of a block its ordinal, unit and subsidy. Fails closed if the
/// GHOSTDAG data is internally inconsistent.
pub fn mergeset_blue_slots(
    base_blue_score: u64,
    ghostdag_data: &GhostdagData,
    mergeset_non_daa: &BlockHashSet,
) -> CoinbaseResult<Vec<BlueRewardSlot>> {
    let blues = ghostdag_data.mergeset_blues.as_slice();
    let first = ghostdag_data
        .blue_score
        .checked_sub(blues.len() as u64)
        .ok_or(CoinbaseError::RewardOrdinalUnderflow(blues.len(), ghostdag_data.blue_score))?;
    Ok(blues
        .iter()
        .enumerate()
        .map(|(i, &source)| {
            let ordinal = first + i as u64;
            let unit = ordinal_unit(base_blue_score, ordinal);
            let in_daa_window = !mergeset_non_daa.contains(&source);
            let subsidy = if in_daa_window { unit_subsidy(unit) } else { 0 };
            BlueRewardSlot { source, ordinal, unit, in_daa_window, subsidy }
        })
        .collect())
}

/// The mergeset rewards with every subsidy replaced by what the ordinal rule actually mints:
/// the ordinal subsidy for blues and zero for reds. Fees and scripts are kept. Feeding this map
/// to `CoinbaseManager::reconcile_settlement` makes settlement conservation check the ordinal
/// amounts instead of the (informational) payload subsidies.
pub fn effective_mergeset_rewards(
    base_blue_score: u64,
    ghostdag_data: &GhostdagData,
    mergeset_rewards: &BlockHashMap<BlockRewardData>,
    mergeset_non_daa: &BlockHashSet,
) -> CoinbaseResult<BlockHashMap<BlockRewardData>> {
    let mut effective = BlockHashMap::with_capacity_and_hasher(
        ghostdag_data.mergeset_blues.len() + ghostdag_data.mergeset_reds.len(),
        Default::default(),
    );
    for slot in mergeset_blue_slots(base_blue_score, ghostdag_data, mergeset_non_daa)? {
        let reward = mergeset_rewards.get(&slot.source).ok_or(CoinbaseError::RewardDataMissing(slot.source))?;
        effective.insert(slot.source, BlockRewardData::new(slot.subsidy, reward.total_fees, reward.script_public_key.clone()));
    }
    for red in ghostdag_data.mergeset_reds.iter() {
        let reward = mergeset_rewards.get(red).ok_or(CoinbaseError::RewardDataMissing(*red))?;
        effective.insert(*red, BlockRewardData::new(0, reward.total_fees, reward.script_public_key.clone()));
    }
    Ok(effective)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::emission_candidate::{PRIMARY_SLOTS, TOTAL_SLOTS, cumulative_kazmi};
    use kaspa_consensus_core::constants::SOMPI_PER_KASPA;
    use std::sync::Arc;

    fn h(n: u64) -> Hash {
        Hash::from_u64_word(n)
    }

    #[test]
    fn reward_accounting_units_slots_and_payload_subsidy() {
        assert_eq!(ordinal_unit(0, 0), 0, "the base block is unpaid");
        assert_eq!(ordinal_unit(10, 3), 0, "pre-base ordinals are unpaid");
        assert_eq!(ordinal_unit(10, 11), 1);
        assert_eq!(unit_subsidy(0), 0);
        assert_eq!(unit_subsidy(1), subsidy_kazmi(0));
        assert_eq!(unit_subsidy(PRIMARY_SLOTS + 1), subsidy_kazmi(PRIMARY_SLOTS));
        assert_eq!(unit_subsidy(TOTAL_SLOTS), subsidy_kazmi(TOTAL_SLOTS - 1));
        assert!(unit_subsidy(TOTAL_SLOTS) > 0);
        assert_eq!(unit_subsidy(TOTAL_SLOTS + 1), 0, "zero after the final slot");
        assert_eq!(unit_subsidy(u64::MAX), 0);
        assert_eq!(payload_subsidy(0, 1), subsidy_kazmi(0));
        // Sum of every paid unit is exactly the 29B cap (21B + 8B).
        assert_eq!(cumulative_kazmi(TOTAL_SLOTS) as u128, 29_000_000_000u128 * SOMPI_PER_KASPA as u128);
        assert_eq!(cumulative_kazmi(PRIMARY_SLOTS) as u128, 21_000_000_000u128 * SOMPI_PER_KASPA as u128);
    }

    #[test]
    fn reward_accounting_mergeset_ordinals_are_contiguous_and_skip_non_daa_subsidy() {
        let gd = GhostdagData {
            mergeset_blues: Arc::new(vec![h(1), h(2), h(3)]),
            mergeset_reds: Arc::new(vec![h(4)]),
            blue_score: 12,
            ..Default::default()
        };
        let mut non_daa = BlockHashSet::default();
        non_daa.insert(h(3));
        let slots = mergeset_blue_slots(5, &gd, &non_daa).unwrap();
        assert_eq!(slots.iter().map(|s| s.ordinal).collect::<Vec<_>>(), vec![9, 10, 11]);
        assert_eq!(slots.iter().map(|s| s.unit).collect::<Vec<_>>(), vec![4, 5, 6]);
        assert_eq!(slots[0].subsidy, subsidy_kazmi(3));
        assert_eq!(slots[2].subsidy, 0, "non-DAA blue consumes its ordinal but mints nothing");

        let mut rewards = BlockHashMap::default();
        for n in 1..=4 {
            rewards.insert(h(n), BlockRewardData::new(777_777, n, Default::default()));
        }
        let effective = effective_mergeset_rewards(5, &gd, &rewards, &non_daa).unwrap();
        assert_eq!(effective[&h(2)].subsidy, subsidy_kazmi(4));
        assert_eq!(effective[&h(4)].subsidy, 0, "reds own no slot");
        assert_eq!(effective[&h(4)].total_fees, 4, "red fees are preserved");

        rewards.remove(&h(4));
        assert!(matches!(effective_mergeset_rewards(5, &gd, &rewards, &non_daa), Err(CoinbaseError::RewardDataMissing(_))));
        let bad = GhostdagData { blue_score: 2, ..gd };
        assert!(matches!(mergeset_blue_slots(0, &bad, &non_daa), Err(CoinbaseError::RewardOrdinalUnderflow(3, 2))));
    }
}
