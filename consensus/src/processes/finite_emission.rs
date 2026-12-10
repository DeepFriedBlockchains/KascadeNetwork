//! Disabled-by-default finite-emission correction (Phase 6, 2026-12-10).
//!
//! Pure, integer-only helpers that `CoinbaseManager` consults only when
//! `Params::finite_emission.activation_daa_score` is `Some`. Every network sets it to `None`,
//! so nothing here changes live consensus. Design, slot mapping and open decisions:
//! `docs/development/PHASE6_FINITE_EMISSION_CORRECTION_2026-12-10.md`.

use kaspa_consensus_core::{
    config::params::FiniteEmissionParams,
    errors::coinbase::{CoinbaseError, CoinbaseResult},
    tx::ScriptPublicKey,
};

use super::emission_candidate::subsidy_kazmi;

/// Reward units `1..=BOOTSTRAP_UNITS` always pay 90% miner / 10% development
/// (KASCADE-SPEC.md section 5).
pub const BOOTSTRAP_UNITS: u64 = 1_500;

const BOOTSTRAP_DEVELOPER_PERCENT: u64 = 10;
const STANDARD_DEVELOPER_PERCENT: u64 = 2;
const STANDARD_KRN_OR_COMMUNITY_PERCENT: u64 = 8;

/// Zero-based schedule slot of a block, or `None` when the correction is disabled or the
/// block precedes activation.
///
/// PENDING OWNER APPROVAL: the slot is `daa_score - activation_daa_score`. DAA scores are
/// not unique reward ordinals (parallel blocks can share a score and merges can skip
/// scores), so this mapping does not by itself bound issuance to the schedule total.
pub fn reward_slot(params: &FiniteEmissionParams, daa_score: u64) -> Option<u64> {
    daa_score.checked_sub(params.activation_daa_score?)
}

/// One-based reward unit for a zero-based slot (the "units 1-1500" of the spec).
pub fn reward_unit(slot: u64) -> u64 {
    slot.saturating_add(1)
}

/// Scheduled subsidy in Kazmi for a zero-based slot. Zero after the final slot.
pub fn scheduled_subsidy(slot: u64) -> u64 {
    subsidy_kazmi(slot)
}

/// KRN state supplied to the reward split. The KRN lifecycle and selection are a later
/// assignment; until then [`krn_reward_state_stub`] supplies the state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KrnRewardState {
    /// Standard Reward Mode has not been entered: no KRN has been eligible yet.
    NoneRegistered,
    /// Standard Reward Mode is active and zero KRNs are currently eligible.
    AllOffline,
    /// The KRN selected for this reward event, as its registered reward script.
    Eligible(ScriptPublicKey),
}

/// Placeholder KRN state until KRN registration and selection exist. It always reports
/// `NoneRegistered`, so the gated path pays 90% miner / 10% development.
pub fn krn_reward_state_stub(_reward_unit: u64) -> KrnRewardState {
    KrnRewardState::NoneRegistered
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewardMode {
    /// 90% miner / 10% development.
    Bootstrap,
    /// 90% miner / 8% selected KRN / 2% development.
    StandardKrn,
    /// 90% miner / 8% KASCADE Community Fund / 2% development.
    StandardCommunity,
}

/// Reward mode for a reward unit. Units `1..=BOOTSTRAP_UNITS` are always Bootstrap.
pub fn reward_mode(reward_unit: u64, krn: &KrnRewardState) -> RewardMode {
    if reward_unit <= BOOTSTRAP_UNITS {
        return RewardMode::Bootstrap;
    }
    match krn {
        KrnRewardState::NoneRegistered => RewardMode::Bootstrap,
        KrnRewardState::AllOffline => RewardMode::StandardCommunity,
        KrnRewardState::Eligible(_) => RewardMode::StandardKrn,
    }
}

/// Integer shares of one subsidy. The fields always sum to the subsidy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RewardSplit {
    pub miner: u64,
    pub developer: u64,
    pub krn: u64,
    pub community: u64,
}

fn percent_floor(amount: u64, percent: u64) -> u64 {
    (amount as u128 * percent as u128 / 100) as u64
}

/// Split one subsidy (KASCADE-SPEC.md section 5): every non-miner share is
/// `floor(subsidy * percent / 100)` and the miner receives the remainder.
pub fn split_subsidy(subsidy: u64, mode: RewardMode) -> RewardSplit {
    match mode {
        RewardMode::Bootstrap => {
            let developer = percent_floor(subsidy, BOOTSTRAP_DEVELOPER_PERCENT);
            RewardSplit { miner: subsidy - developer, developer, krn: 0, community: 0 }
        }
        RewardMode::StandardKrn => {
            let developer = percent_floor(subsidy, STANDARD_DEVELOPER_PERCENT);
            let krn = percent_floor(subsidy, STANDARD_KRN_OR_COMMUNITY_PERCENT);
            RewardSplit { miner: subsidy - developer - krn, developer, krn, community: 0 }
        }
        RewardMode::StandardCommunity => {
            let developer = percent_floor(subsidy, STANDARD_DEVELOPER_PERCENT);
            let community = percent_floor(subsidy, STANDARD_KRN_OR_COMMUNITY_PERCENT);
            RewardSplit { miner: subsidy - developer - community, developer, krn: 0, community }
        }
    }
}

/// Output scripts needed by one reward mode. Fields a mode does not use are `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardDestinations {
    pub developer: ScriptPublicKey,
    pub krn: Option<ScriptPublicKey>,
    pub community: Option<ScriptPublicKey>,
}

/// Resolve the destinations a mode needs. Fails closed when one is not configured;
/// no destination is ever invented.
pub fn resolve_destinations(
    params: &FiniteEmissionParams,
    mode: RewardMode,
    krn: &KrnRewardState,
) -> CoinbaseResult<RewardDestinations> {
    let developer = params.developer_destination.clone().ok_or(CoinbaseError::FiniteEmissionDestinationMissing("developer"))?;
    let (krn, community) = match mode {
        RewardMode::Bootstrap => (None, None),
        RewardMode::StandardKrn => match krn {
            KrnRewardState::Eligible(recipient) => (Some(recipient.clone()), None),
            _ => return Err(CoinbaseError::FiniteEmissionDestinationMissing("KRN")),
        },
        RewardMode::StandardCommunity => {
            let community =
                params.community_destination.clone().ok_or(CoinbaseError::FiniteEmissionDestinationMissing("community"))?;
            (None, Some(community))
        }
    };
    Ok(RewardDestinations { developer, krn, community })
}

/// Reject an active configuration that lacks a fixed destination. An inactive
/// configuration is always accepted and ignored.
pub fn validate_config(params: &FiniteEmissionParams) -> CoinbaseResult<()> {
    if params.activation_daa_score.is_none() {
        return Ok(());
    }
    if params.developer_destination.is_none() {
        return Err(CoinbaseError::FiniteEmissionDestinationMissing("developer"));
    }
    if params.community_destination.is_none() {
        return Err(CoinbaseError::FiniteEmissionDestinationMissing("community"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::emission_candidate::{PRIMARY_SLOTS, TOTAL_SLOTS};
    use kaspa_consensus_core::tx::ScriptVec;

    const MODES: [RewardMode; 3] = [RewardMode::Bootstrap, RewardMode::StandardKrn, RewardMode::StandardCommunity];

    fn script(byte: u8) -> ScriptPublicKey {
        ScriptPublicKey::new(0, ScriptVec::from_slice(&[byte; 34]))
    }

    fn active(developer: Option<ScriptPublicKey>, community: Option<ScriptPublicKey>) -> FiniteEmissionParams {
        FiniteEmissionParams {
            activation_daa_score: Some(1_000),
            developer_destination: developer,
            community_destination: community,
            slot_rule: kaspa_consensus_core::config::params::RewardSlotRule::DaaScore,
        }
    }

    fn assert_split(subsidy: u64, mode: RewardMode) {
        let split = split_subsidy(subsidy, mode);
        let sum = split.miner as u128 + split.developer as u128 + split.krn as u128 + split.community as u128;
        assert_eq!(sum, subsidy as u128, "{mode:?} does not conserve {subsidy}");
        let floor = |percent: u128| (subsidy as u128 * percent / 100) as u64;
        match mode {
            RewardMode::Bootstrap => {
                assert_eq!((split.developer, split.krn, split.community), (floor(10), 0, 0));
            }
            RewardMode::StandardKrn => {
                assert_eq!((split.developer, split.krn, split.community), (floor(2), floor(8), 0));
            }
            RewardMode::StandardCommunity => {
                assert_eq!((split.developer, split.krn, split.community), (floor(2), 0, floor(8)));
            }
        }
        // The miner receives every indivisible remainder and never less than 90%.
        assert!(split.miner as u128 * 10 >= subsidy as u128 * 9, "{mode:?} underpays the miner of {subsidy}");
    }

    #[test]
    fn finite_emission_split_conserves_odd_and_extreme_amounts_in_every_mode() {
        let amounts = (0..=1_001u64).chain([
            9_999,
            12_345_679,
            105_607_524,
            300_000_000,
            300_000_001,
            2_361_799_375,
            2_361_799_376,
            u64::MAX / 100,
            u64::MAX / 10,
            u64::MAX - 1,
            u64::MAX,
        ]);
        for amount in amounts {
            for mode in MODES {
                assert_split(amount, mode);
            }
        }
        assert_eq!(split_subsidy(99, RewardMode::Bootstrap), RewardSplit { miner: 90, developer: 9, krn: 0, community: 0 });
        assert_eq!(split_subsidy(99, RewardMode::StandardKrn), RewardSplit { miner: 91, developer: 1, krn: 7, community: 0 });
        assert_eq!(split_subsidy(99, RewardMode::StandardCommunity), RewardSplit { miner: 91, developer: 1, krn: 0, community: 7 });
    }

    #[test]
    fn finite_emission_split_conserves_scheduled_subsidies_across_the_schedule() {
        let samples = (0..TOTAL_SLOTS).step_by(10_000_019).chain([
            0,
            BOOTSTRAP_UNITS - 2,
            BOOTSTRAP_UNITS - 1,
            BOOTSTRAP_UNITS,
            PRIMARY_SLOTS - 1,
            PRIMARY_SLOTS,
            TOTAL_SLOTS - 1,
            TOTAL_SLOTS,
            u64::MAX,
        ]);
        for slot in samples {
            for mode in MODES {
                assert_split(scheduled_subsidy(slot), mode);
            }
        }
        assert_eq!(scheduled_subsidy(TOTAL_SLOTS), 0);
        assert_eq!(split_subsidy(0, RewardMode::StandardKrn), RewardSplit::default());
    }

    #[test]
    fn finite_emission_mode_switches_only_after_unit_1500() {
        let eligible = KrnRewardState::Eligible(script(7));
        for state in [KrnRewardState::NoneRegistered, KrnRewardState::AllOffline, eligible.clone()] {
            for unit in [0, 1, 2, BOOTSTRAP_UNITS - 1, BOOTSTRAP_UNITS] {
                assert_eq!(reward_mode(unit, &state), RewardMode::Bootstrap, "unit {unit} {state:?}");
            }
        }
        for unit in [BOOTSTRAP_UNITS + 1, BOOTSTRAP_UNITS + 2, u64::MAX] {
            assert_eq!(reward_mode(unit, &KrnRewardState::NoneRegistered), RewardMode::Bootstrap);
            assert_eq!(reward_mode(unit, &KrnRewardState::AllOffline), RewardMode::StandardCommunity);
            assert_eq!(reward_mode(unit, &eligible), RewardMode::StandardKrn);
        }

        // Activation at DAA 1_000: DAA 2_499 is unit 1_500 and DAA 2_500 is unit 1_501.
        let params = active(Some(script(1)), Some(script(2)));
        assert!(reward_slot(&params, 999).is_none());
        assert_eq!(reward_slot(&params, 1_000), Some(0));
        assert_eq!(reward_unit(reward_slot(&params, 1_000).unwrap()), 1);
        let last_bootstrap = reward_unit(reward_slot(&params, 2_499).unwrap());
        let first_standard = reward_unit(reward_slot(&params, 2_500).unwrap());
        assert_eq!((last_bootstrap, first_standard), (BOOTSTRAP_UNITS, BOOTSTRAP_UNITS + 1));
        assert_eq!(reward_mode(last_bootstrap, &eligible), RewardMode::Bootstrap);
        assert_eq!(reward_mode(first_standard, &eligible), RewardMode::StandardKrn);
        for unit in [last_bootstrap, first_standard] {
            let subsidy = scheduled_subsidy(unit - 1);
            for state in [KrnRewardState::NoneRegistered, KrnRewardState::AllOffline, eligible.clone()] {
                assert_split(subsidy, reward_mode(unit, &state));
            }
        }
        assert_eq!(reward_unit(u64::MAX), u64::MAX);
    }

    #[test]
    fn finite_emission_stub_keeps_the_live_gated_path_at_90_10() {
        for unit in [1, BOOTSTRAP_UNITS, BOOTSTRAP_UNITS + 1, 1 << 40, u64::MAX] {
            let state = krn_reward_state_stub(unit);
            assert_eq!(state, KrnRewardState::NoneRegistered);
            assert_eq!(reward_mode(unit, &state), RewardMode::Bootstrap);
        }
    }

    #[test]
    fn finite_emission_is_inert_when_disabled() {
        let disabled = FiniteEmissionParams::DISABLED;
        for daa_score in [0, 1, 1_000, 1 << 40, u64::MAX] {
            assert!(reward_slot(&disabled, daa_score).is_none());
            assert!(!disabled.is_active(daa_score));
        }
        assert!(validate_config(&disabled).is_ok());
        // Destinations without an activation are still ignored.
        let ignored = FiniteEmissionParams { activation_daa_score: None, ..active(Some(script(1)), None) };
        assert!(validate_config(&ignored).is_ok());
        assert!(reward_slot(&ignored, u64::MAX).is_none());
    }

    #[test]
    fn finite_emission_fails_closed_without_a_needed_destination() {
        let missing = |result: CoinbaseResult<RewardDestinations>| match result {
            Err(CoinbaseError::FiniteEmissionDestinationMissing(which)) => which,
            other => panic!("expected a missing destination, got {other:?}"),
        };
        let eligible = KrnRewardState::Eligible(script(7));

        // Configuration check: an active schedule needs both fixed destinations.
        for (params, which) in [
            (active(None, None), "developer"),
            (active(None, Some(script(2))), "developer"),
            (active(Some(script(1)), None), "community"),
        ] {
            match validate_config(&params) {
                Err(CoinbaseError::FiniteEmissionDestinationMissing(found)) => assert_eq!(found, which),
                other => panic!("expected {which} to be required, got {other:?}"),
            }
        }
        assert!(validate_config(&active(Some(script(1)), Some(script(2)))).is_ok());

        // Per-block resolution: each mode fails on exactly the destination it needs.
        for mode in MODES {
            assert_eq!(missing(resolve_destinations(&active(None, Some(script(2))), mode, &eligible)), "developer");
        }
        let no_community = active(Some(script(1)), None);
        assert_eq!(
            missing(resolve_destinations(&no_community, RewardMode::StandardCommunity, &KrnRewardState::AllOffline)),
            "community"
        );
        for state in [KrnRewardState::NoneRegistered, KrnRewardState::AllOffline] {
            assert_eq!(missing(resolve_destinations(&no_community, RewardMode::StandardKrn, &state)), "KRN");
        }

        // Modes that do not need a destination do not require it.
        let bootstrap = resolve_destinations(&no_community, RewardMode::Bootstrap, &KrnRewardState::NoneRegistered).unwrap();
        assert_eq!(bootstrap, RewardDestinations { developer: script(1), krn: None, community: None });
        let krn = resolve_destinations(&no_community, RewardMode::StandardKrn, &eligible).unwrap();
        assert_eq!(krn, RewardDestinations { developer: script(1), krn: Some(script(7)), community: None });
        let full = active(Some(script(1)), Some(script(2)));
        let community = resolve_destinations(&full, RewardMode::StandardCommunity, &KrnRewardState::AllOffline).unwrap();
        assert_eq!(community, RewardDestinations { developer: script(1), krn: None, community: Some(script(2)) });
    }
}
